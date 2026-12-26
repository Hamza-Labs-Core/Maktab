//! Desktop RFC 8252 loopback receiver.
//!
//! Binds an ephemeral port on `127.0.0.1` or `[::1]` only (never `localhost` or a wildcard
//! address), accepts exactly `GET /oauth/callback` with the matching `Host`, and answers a
//! fixed bilingual page with no script, no external resources and no echoed input.
//! Anything else gets a plain refusal and the receiver keeps waiting until the attempt
//! succeeds, is cancelled or times out. Reading one request never outlives the attempt's
//! deadline and stops promptly on cancel. The listener is closed when this value drops.

use super::native::{CallbackError, NativeAttempt};
use maktab_crypto::SecretString;
use maktab_protocol::native::{Locale, NativeMessage, LOOPBACK_CALLBACK_PATH};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

const MAX_REQUEST_BYTES: usize = 8 * 1024;
/// Whole-connection budget for reading one request head (slow senders are dropped).
const CONNECTION_DEADLINE: Duration = Duration::from_secs(3);
/// Longest single blocking read, so cancellation is noticed between reads.
const READ_SLICE: Duration = Duration::from_millis(50);
const ACCEPT_PAUSE: Duration = Duration::from_millis(20);

#[derive(Debug)]
pub enum LoopbackError {
    Io(io::Error),
    TimedOut,
    Cancelled,
    Denied,
}

impl From<io::Error> for LoopbackError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// One bound loopback listener for one attempt.
#[derive(Debug)]
pub struct LoopbackReceiver {
    listener: TcpListener,
    address: SocketAddr,
}

impl LoopbackReceiver {
    pub fn bind_v4() -> io::Result<Self> {
        Self::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))
    }

    pub fn bind_v6() -> io::Result<Self> {
        Self::bind(SocketAddr::from((Ipv6Addr::LOCALHOST, 0)))
    }

    fn bind(address: SocketAddr) -> io::Result<Self> {
        let listener = listen(address)?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        Ok(Self { listener, address })
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }

    fn authority(&self) -> String {
        match self.address {
            SocketAddr::V4(_) => format!("127.0.0.1:{}", self.port()),
            SocketAddr::V6(_) => format!("[::1]:{}", self.port()),
        }
    }

    /// Exact redirect URI registered for this attempt.
    pub fn redirect_uri(&self) -> String {
        format!("http://{}{LOOPBACK_CALLBACK_PATH}", self.authority())
    }

    /// Wait for the one valid callback and return its code. Whether the callback must
    /// carry `iss` comes from the attempt's recorded start response
    /// ([`NativeAttempt::set_start`]).
    pub fn wait(
        self,
        attempt: &NativeAttempt,
        issuer: &str,
        timeout: Duration,
        cancel: &AtomicBool,
        locale: Locale,
    ) -> Result<SecretString, LoopbackError> {
        let deadline = Instant::now() + timeout;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(LoopbackError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(LoopbackError::TimedOut);
            }
            match self.listener.accept() {
                Ok((stream, peer)) => {
                    if !peer.ip().is_loopback() {
                        continue;
                    }
                    if let Some(result) =
                        self.handle(stream, attempt, issuer, deadline, cancel, locale)
                    {
                        return result;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                    std::thread::sleep(ACCEPT_PAUSE);
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(LoopbackError::Io(error)),
            }
        }
    }

    /// `None` means "not our callback, keep waiting".
    fn handle(
        &self,
        mut stream: TcpStream,
        attempt: &NativeAttempt,
        issuer: &str,
        deadline: Instant,
        cancel: &AtomicBool,
        locale: Locale,
    ) -> Option<Result<SecretString, LoopbackError>> {
        if stream.set_nonblocking(false).is_err() {
            return None;
        }
        let Some(request) = read_head(&mut stream, deadline, cancel) else {
            respond(&mut stream, 400, None, locale);
            return None;
        };
        let Some(query) = self.callback_query(&request) else {
            respond(&mut stream, 404, None, locale);
            return None;
        };
        match attempt.accept_callback(query, issuer) {
            Ok(code) => {
                respond(
                    &mut stream,
                    200,
                    Some(NativeMessage::CallbackComplete),
                    locale,
                );
                Some(Ok(code))
            }
            Err(CallbackError::Denied) => {
                respond(
                    &mut stream,
                    200,
                    Some(NativeMessage::CallbackRejected),
                    locale,
                );
                Some(Err(LoopbackError::Denied))
            }
            Err(CallbackError::Invalid) => {
                respond(
                    &mut stream,
                    400,
                    Some(NativeMessage::CallbackRejected),
                    locale,
                );
                None
            }
        }
    }

    /// Query of an exact `GET /oauth/callback?... HTTP/1.x` with one matching Host.
    fn callback_query<'a>(&self, request: &'a str) -> Option<&'a str> {
        let mut lines = request.split("\r\n");
        let mut parts = lines.next()?.split(' ');
        let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some()
            || method != "GET"
            || !(version == "HTTP/1.1" || version == "HTTP/1.0")
        {
            return None;
        }
        let (path, query) = target.split_once('?')?;
        if path != LOOPBACK_CALLBACK_PATH || query.contains('#') {
            return None;
        }
        let authority = self.authority();
        let mut hosts = lines.filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("host").then(|| value.trim())
        });
        let host = hosts.next()?;
        (host == authority && hosts.next().is_none()).then_some(query)
    }
}

/// Read one request head within the earlier of the connection budget and the attempt's
/// own deadline, checking `cancel` between reads.
fn read_head(
    stream: &mut TcpStream,
    attempt_deadline: Instant,
    cancel: &AtomicBool,
) -> Option<zeroize::Zeroizing<String>> {
    let deadline = attempt_deadline.min(Instant::now() + CONNECTION_DEADLINE);
    let mut buffer = zeroize::Zeroizing::new(Vec::with_capacity(MAX_REQUEST_BYTES));
    let mut chunk = zeroize::Zeroizing::new([0u8; 1024]);
    while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let remaining = deadline.checked_duration_since(Instant::now())?;
        if remaining.is_zero()
            || stream
                .set_read_timeout(Some(remaining.min(READ_SLICE)))
                .is_err()
        {
            return None;
        }
        match stream.read(&mut chunk[..]) {
            Ok(0) => return None,
            Ok(read) => {
                if buffer.len() + read > MAX_REQUEST_BYTES {
                    return None;
                }
                buffer.extend_from_slice(&chunk[..read]);
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            Err(_) => return None,
        }
    }
    let head = std::str::from_utf8(&buffer).ok()?.split_once("\r\n\r\n")?.0;
    Some(zeroize::Zeroizing::new(head.to_owned()))
}

/// Bind the loopback socket. On Windows the socket takes `SO_EXCLUSIVEADDRUSE`, so no
/// other process can bind the same port and intercept the redirect.
#[cfg(windows)]
fn listen(address: SocketAddr) -> io::Result<TcpListener> {
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(
        Domain::for_address(address),
        Type::STREAM,
        Some(Protocol::TCP),
    )?;
    socket.set_exclusive_address(true)?;
    socket.bind(&address.into())?;
    socket.listen(16)?;
    Ok(socket.into())
}

#[cfg(not(windows))]
fn listen(address: SocketAddr) -> io::Result<TcpListener> {
    TcpListener::bind(address)
}

/// Fixed page: both languages, the preferred one first. No input is reflected.
pub fn completion_page(message: NativeMessage, locale: Locale) -> String {
    let other = match locale {
        Locale::En => Locale::Ar,
        Locale::Ar => Locale::En,
    };
    let paragraph = |locale: Locale| {
        format!(
            "<p lang=\"{}\" dir=\"{}\">{}</p>",
            locale.as_str(),
            if locale.is_rtl() { "rtl" } else { "ltr" },
            message.text(locale)
        )
    };
    format!(
        "<!DOCTYPE html><html lang=\"{}\" dir=\"{}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <meta name=\"color-scheme\" content=\"light dark\"><title>Maktab</title></head>\
         <body>{}{}</body></html>",
        locale.as_str(),
        if locale.is_rtl() { "rtl" } else { "ltr" },
        paragraph(locale),
        paragraph(other)
    )
}

fn respond(stream: &mut TcpStream, status: u16, message: Option<NativeMessage>, locale: Locale) {
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let body = message.map_or_else(String::new, |message| completion_page(message, locale));
    let response = format!(
        "HTTP/1.1 {status} {reason}\r\n\
         Content-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'\r\n\
         Referrer-Policy: no-referrer\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\r\n{body}",
        body.len()
    );
    // The browser may already have gone; the result is decided either way.
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::*;
    use maktab_crypto::OsRandom;
    use maktab_protocol::native::NativeStartResponse;
    use std::sync::Arc;

    const ISSUER: &str = "https://auth.qa.hamzalabs.dev";
    const ISSUER_ENCODED: &str = "https%3A%2F%2Fauth.qa.hamzalabs.dev";

    fn started() -> NativeAttempt {
        let mut attempt = NativeAttempt::new(&OsRandom).unwrap();
        attempt.set_start(&NativeStartResponse {
            tx: uuid::Uuid::from_u128(1),
            authorization_url: String::from("https://auth.qa.hamzalabs.dev/authorize"),
            expires_at: maktab_protocol::auth::UnixTime(1_900_000_000),
            iss_required: true,
        });
        attempt
    }

    fn send(address: SocketAddr, request: &str) -> String {
        let mut stream = TcpStream::connect(address).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        let _ = stream.read_to_string(&mut response);
        response
    }

    fn callback(host: &str, state: &str) -> String {
        format!(
            "GET /oauth/callback?code=c0de&state={state}&iss={ISSUER_ENCODED} HTTP/1.1\r\nHost: {host}\r\n\r\n"
        )
    }

    fn run(receiver: LoopbackReceiver, requests: Vec<String>) -> Result<String, LoopbackError> {
        let attempt = started();
        let address = receiver.address;
        let state = attempt.state().expose().to_owned();
        let requests: Vec<String> = requests
            .into_iter()
            .map(|request| request.replace("{state}", &state))
            .collect();
        let client = std::thread::spawn(move || {
            requests
                .iter()
                .map(|request| send(address, request))
                .collect::<Vec<_>>()
        });
        let cancel = AtomicBool::new(false);
        let result = receiver.wait(
            &attempt,
            ISSUER,
            Duration::from_secs(10),
            &cancel,
            Locale::Ar,
        );
        let responses = client.join().unwrap();
        assert!(responses.iter().all(|response| !response.contains(&state)));
        result.map(|code| code.expose().to_owned())
    }

    #[test]
    fn accepts_only_the_exact_callback() {
        let receiver = LoopbackReceiver::bind_v4().unwrap();
        let host = receiver.authority();
        assert!(receiver.redirect_uri().starts_with("http://127.0.0.1:"));
        assert!(receiver.redirect_uri().ends_with("/oauth/callback"));
        let requests = vec![
            format!("GET /favicon.ico HTTP/1.1\r\nHost: {host}\r\n\r\n"),
            callback("localhost", "{state}"),
            callback(&host, "wrong-state"),
            callback(&host, "{state}").replacen("GET", "POST", 1),
            callback(&host, "{state}").replace("\r\n\r\n", "\r\nHost: evil\r\n\r\n"),
            callback(&host, "{state}"),
        ];
        assert_eq!(run(receiver, requests).unwrap(), "c0de");
    }

    #[test]
    fn slow_senders_are_dropped_after_the_connection_deadline() {
        let receiver = LoopbackReceiver::bind_v4().unwrap();
        let host = receiver.authority();
        let started = Instant::now();
        let requests = vec![
            format!("GET /oauth/callback?code=c0de HTTP/1.1\r\nHost: {host}\r\n"),
            callback(&host, "{state}"),
        ];
        assert_eq!(run(receiver, requests).unwrap(), "c0de");
        assert!(started.elapsed() < Duration::from_secs(9));
    }

    #[test]
    fn issuer_errors_end_the_attempt() {
        let receiver = LoopbackReceiver::bind_v4().unwrap();
        let host = receiver.authority();
        let request = format!(
            "GET /oauth/callback?error=access_denied&state={{state}}&iss={ISSUER_ENCODED} HTTP/1.1\r\nHost: {host}\r\n\r\n"
        );
        assert!(matches!(
            run(receiver, vec![request]),
            Err(LoopbackError::Denied)
        ));
    }

    #[test]
    fn ipv6_when_available() {
        let Ok(receiver) = LoopbackReceiver::bind_v6() else {
            return;
        };
        assert!(receiver.redirect_uri().starts_with("http://[::1]:"));
        let host = receiver.authority();
        if TcpStream::connect(receiver.address).is_err() {
            return;
        }
        assert_eq!(
            run(receiver, vec![callback(&host, "{state}")]).unwrap(),
            "c0de"
        );
    }

    /// A connection that never finishes its head, already queued when waiting starts.
    fn stalled(receiver: &LoopbackReceiver) -> TcpStream {
        let mut stream = TcpStream::connect(receiver.address).unwrap();
        let partial = format!(
            "GET /oauth/callback?code=c0de HTTP/1.1\r\nHost: {}\r\n",
            receiver.authority()
        );
        stream.write_all(partial.as_bytes()).unwrap();
        stream
    }

    #[test]
    fn a_stalled_connection_cannot_outlive_the_attempt() {
        let receiver = LoopbackReceiver::bind_v4().unwrap();
        let _held = stalled(&receiver);
        let cancel = AtomicBool::new(false);
        let started_at = Instant::now();
        assert!(matches!(
            receiver.wait(
                &started(),
                ISSUER,
                Duration::from_millis(300),
                &cancel,
                Locale::En
            ),
            Err(LoopbackError::TimedOut)
        ));
        // Well inside the 3 s connection budget.
        assert!(started_at.elapsed() < Duration::from_millis(2500));
    }

    #[test]
    fn cancel_interrupts_a_stalled_connection() {
        let receiver = LoopbackReceiver::bind_v4().unwrap();
        let _held = stalled(&receiver);
        let cancel = Arc::new(AtomicBool::new(false));
        let canceller = {
            let cancel = cancel.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(200));
                cancel.store(true, Ordering::Relaxed);
            })
        };
        let started_at = Instant::now();
        assert!(matches!(
            receiver.wait(
                &started(),
                ISSUER,
                Duration::from_secs(30),
                &cancel,
                Locale::En
            ),
            Err(LoopbackError::Cancelled)
        ));
        assert!(started_at.elapsed() < Duration::from_millis(2500));
        canceller.join().unwrap();
    }

    #[test]
    fn cancel_and_timeout() {
        let attempt = started();
        let cancel = AtomicBool::new(true);
        assert!(matches!(
            LoopbackReceiver::bind_v4().unwrap().wait(
                &attempt,
                ISSUER,
                Duration::from_secs(10),
                &cancel,
                Locale::En
            ),
            Err(LoopbackError::Cancelled)
        ));
        let cancel = AtomicBool::new(false);
        assert!(matches!(
            LoopbackReceiver::bind_v4().unwrap().wait(
                &attempt,
                ISSUER,
                Duration::from_millis(50),
                &cancel,
                Locale::En
            ),
            Err(LoopbackError::TimedOut)
        ));
    }

    #[test]
    fn page_is_bilingual_and_static() {
        let page = completion_page(NativeMessage::CallbackComplete, Locale::Ar);
        assert!(page.starts_with("<!DOCTYPE html><html lang=\"ar\" dir=\"rtl\">"));
        assert!(page.contains(NativeMessage::CallbackComplete.text(Locale::Ar)));
        assert!(page.contains(NativeMessage::CallbackComplete.text(Locale::En)));
        assert!(!page.contains("<script"));
        assert!(!page.contains("http"));
    }
}
