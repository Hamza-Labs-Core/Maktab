//! Transport-neutral request/response heads, strict query parsing and the back channel.

pub mod live;
pub mod origin;

use core::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Method {
    Get,
    Post,
    Put,
    Delete,
}

impl Method {
    /// Upper-case token as used in DPoP `htm`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Delete => "DELETE",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HttpError {
    DuplicateHeader,
    DuplicateParameter,
    MalformedQuery,
}

/// Request head as delivered by the trusted regional TLS ingress. Header names are
/// compared case-insensitively. Forwarding headers carry no authority here.
#[derive(Clone)]
pub struct RequestHead {
    pub method: Method,
    pub target: String,
    pub headers: Vec<(String, String)>,
}

impl RequestHead {
    pub fn new(method: Method, target: impl Into<String>) -> Self {
        Self {
            method,
            target: target.into(),
            headers: Vec::new(),
        }
    }

    /// Builder: append a header.
    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_ascii_lowercase(), value.into()));
        self
    }

    /// Exactly zero or one occurrence of `name`; duplicates are an error.
    pub fn single_header(&self, name: &str) -> Result<Option<&str>, HttpError> {
        let mut found = None;
        for (header, value) in &self.headers {
            if header.eq_ignore_ascii_case(name) {
                if found.is_some() {
                    return Err(HttpError::DuplicateHeader);
                }
                found = Some(value.as_str());
            }
        }
        Ok(found)
    }

    /// All values of `name`, in order.
    pub fn header_values<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers
            .iter()
            .filter(move |(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn path(&self) -> &str {
        self.target
            .split_once('?')
            .map_or(self.target.as_str(), |(path, _)| path)
    }

    pub fn query(&self) -> Option<&str> {
        self.target.split_once('?').map(|(_, query)| query)
    }
}

impl fmt::Debug for RequestHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestHead")
            .field("method", &self.method)
            .field("path", &self.path())
            .finish_non_exhaustive()
    }
}

/// Response head. Header values (cookies, locations) are never formatted by `Debug`.
#[derive(Clone, Eq, PartialEq)]
pub struct ResponseHead {
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

impl ResponseHead {
    pub fn new(status: u16) -> Self {
        Self {
            status,
            headers: Vec::new(),
        }
    }

    pub fn with_header(mut self, name: &str, value: impl Into<String>) -> Self {
        self.headers.push((name.to_ascii_lowercase(), value.into()));
        self
    }

    /// First value of `name`.
    pub fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// Every value of `name`, in order (for example several `Set-Cookie` headers).
    pub fn get_all<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers
            .iter()
            .filter(move |(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

impl fmt::Debug for ResponseHead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(name, _)| name.as_str()).collect();
        f.debug_struct("ResponseHead")
            .field("status", &self.status)
            .field("headers", &names)
            .finish()
    }
}

fn hex_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Strict `application/x-www-form-urlencoded` decoding: `+` is a space, `%XX` must be
/// complete hex, and the result must be UTF-8.
pub fn percent_decode(input: &str) -> Result<String, HttpError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            b'%' => {
                let high = bytes.get(index + 1).copied().and_then(hex_value);
                let low = bytes.get(index + 2).copied().and_then(hex_value);
                let (Some(high), Some(low)) = (high, low) else {
                    return Err(HttpError::MalformedQuery);
                };
                out.push((high << 4) | low);
                index += 3;
            }
            _ => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(out).map_err(|_| HttpError::MalformedQuery)
}

/// Percent-encode everything except RFC 3986 unreserved characters.
pub fn percent_encode(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push('%');
            out.push(char::from(HEX[usize::from(byte >> 4)]));
            out.push(char::from(HEX[usize::from(byte & 0x0f)]));
        }
    }
    out
}

/// Encode `name=value` pairs joined with `&`.
pub fn form_encode(pairs: &[(&str, &str)]) -> String {
    let mut out = String::new();
    for (index, (name, value)) in pairs.iter().enumerate() {
        if index > 0 {
            out.push('&');
        }
        out.push_str(&percent_encode(name));
        out.push('=');
        out.push_str(&percent_encode(value));
    }
    out
}

/// Parse a query string. Duplicate names and malformed escapes are rejected outright.
pub fn parse_query(query: &str) -> Result<Vec<(String, String)>, HttpError> {
    let mut pairs: Vec<(String, String)> = Vec::new();
    if query.is_empty() {
        return Ok(pairs);
    }
    for part in query.split('&') {
        if part.is_empty() {
            return Err(HttpError::MalformedQuery);
        }
        let (name, value) = part.split_once('=').unwrap_or((part, ""));
        let name = percent_decode(name)?;
        let value = percent_decode(value)?;
        if name.is_empty() {
            return Err(HttpError::MalformedQuery);
        }
        if pairs.iter().any(|(existing, _)| *existing == name) {
            return Err(HttpError::DuplicateParameter);
        }
        pairs.push((name, value));
    }
    Ok(pairs)
}

/// Outbound back-channel request. Bodies and headers may hold client credentials, codes
/// and verifiers, so `Debug` prints the method and URL only.
#[derive(Clone)]
pub struct OutboundRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// Adapters must stop reading and fail once a response body exceeds this bound.
    pub max_response_bytes: usize,
}

impl OutboundRequest {
    pub fn get(url: impl Into<String>, max_response_bytes: usize) -> Self {
        Self {
            method: Method::Get,
            url: url.into(),
            headers: vec![(String::from("accept"), String::from("application/json"))],
            body: Vec::new(),
            max_response_bytes,
        }
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

impl fmt::Debug for OutboundRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboundRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .finish_non_exhaustive()
    }
}

#[derive(Clone)]
pub struct OutboundResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl OutboundResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    pub fn headers<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers
            .iter()
            .filter(move |(header, _)| header.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

impl fmt::Debug for OutboundResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutboundResponse")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransportError {
    Unreachable,
    Timeout,
    Tls,
    TooLarge,
}

/// Regional HTTPS back channel to the identity provider. Implementations must verify TLS
/// for the configured authority, never follow redirects, honor `max_response_bytes`, and
/// never take a destination from browser input.
pub trait BackChannel: Send + Sync {
    fn send(&self, request: &OutboundRequest) -> Result<OutboundResponse, TransportError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_parsing_rejects_duplicates_and_bad_escapes() {
        let pairs = parse_query("code=a%2Bb&state=x+y&iss=https%3A%2F%2Fauth").unwrap();
        assert_eq!(
            pairs,
            [
                (String::from("code"), String::from("a+b")),
                (String::from("state"), String::from("x y")),
                (String::from("iss"), String::from("https://auth")),
            ]
        );
        assert!(parse_query("").unwrap().is_empty());
        for bad in ["a=1&a=2", "a=%2", "a=%zz", "a=1&&b=2", "=x", "a=%FF"] {
            assert!(parse_query(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse_query("state=1&state=1"),
            Err(HttpError::DuplicateParameter)
        );
    }

    #[test]
    fn percent_encoding_round_trips() {
        let raw = "https://me.maktab.hamzalabs.dev/auth/callback?x=1 & ع";
        let encoded = percent_encode(raw);
        assert!(encoded
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric()
                || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'%')));
        assert_eq!(percent_decode(&encoded).unwrap(), raw);
        assert_eq!(form_encode(&[("a", "1 2"), ("b", "=")]), "a=1%202&b=%3D");
    }

    #[test]
    fn heads_never_debug_values() {
        let request = RequestHead::new(Method::Get, "/auth/callback?code=SECRET")
            .with_header("Cookie", "__Host-maktab_login=SECRET");
        assert_eq!(request.path(), "/auth/callback");
        assert_eq!(request.query(), Some("code=SECRET"));
        assert!(!format!("{request:?}").contains("SECRET"));
        assert_eq!(
            request.single_header("cookie").unwrap(),
            Some("__Host-maktab_login=SECRET")
        );
        let duplicated = request.clone().with_header("cookie", "x=1");
        assert_eq!(
            duplicated.single_header("COOKIE"),
            Err(HttpError::DuplicateHeader)
        );
        let response = ResponseHead::new(303).with_header("Set-Cookie", "SECRET");
        assert!(!format!("{response:?}").contains("SECRET"));
        let outbound = OutboundRequest {
            method: Method::Post,
            url: String::from("https://auth.qa.hamzalabs.dev/token"),
            headers: vec![(String::from("authorization"), String::from("SECRET"))],
            body: b"code=SECRET".to_vec(),
            max_response_bytes: 1,
        };
        assert!(!format!("{outbound:?}").contains("SECRET"));
    }
}
