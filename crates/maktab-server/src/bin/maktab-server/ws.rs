#![forbid(unsafe_code)]
//! The sole HTTP/1.1 upgrade adapter. No extensions are negotiated.
use axum::{body::Body, extract::Request, response::Response};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::time::{timeout, Duration};

pub const LIVE: &str = "maktab.live.v1";
pub const COLLAB: &str = "maktab.collab.v1";
const MAX: usize = 1_048_576 + 36;

pub struct Handshake {
    accept: String,
    pub protocol: &'static str,
}

pub fn handshake(req: &Request) -> Option<Handshake> {
    if req.method() != "GET" || req.version() != hyper::Version::HTTP_11 {
        return None;
    }
    let one = |name: &'static str| {
        let mut values = req.headers().get_all(name).iter();
        let v = values.next()?.to_str().ok()?;
        values.next().is_none().then_some(v)
    };
    let key = one("sec-websocket-key")?;
    if !one("upgrade")?.eq_ignore_ascii_case("websocket")
        || !one("connection")?
            .split(',')
            .any(|v| v.trim().eq_ignore_ascii_case("upgrade"))
        || one("sec-websocket-version")? != "13"
        || key.len() != 24
        || STANDARD.decode(key).ok()?.len() != 16
    {
        return None;
    }
    let protocol = match one("sec-websocket-protocol")? {
        LIVE => LIVE,
        COLLAB => COLLAB,
        _ => return None,
    };
    Some(Handshake {
        protocol,
        accept: STANDARD.encode(accept_digest(key)),
    })
}

// RFC 3174, specialized to the fixed 24 + 36 byte WebSocket challenge.
// This digest is used only for the RFC 6455 handshake.
fn accept_digest(key: &str) -> [u8; 20] {
    let mut input = [0u8; 128];
    input[..24].copy_from_slice(key.as_bytes());
    input[24..60].copy_from_slice(b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11");
    input[60] = 128;
    input[120..].copy_from_slice(&480u64.to_be_bytes());
    let mut h = [
        0x67452301u32,
        0xefcdab89,
        0x98badcfe,
        0x10325476,
        0xc3d2e1f0,
    ];
    for block in input.as_chunks::<64>().0 {
        let mut words = [0u32; 80];
        for (slot, bytes) in words.iter_mut().zip(block.as_chunks::<4>().0) {
            *slot = u32::from_be_bytes(*bytes);
        }
        for i in 16..80 {
            words[i] = (words[i - 3] ^ words[i - 8] ^ words[i - 14] ^ words[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, w) in words.into_iter().enumerate() {
            let (f, k) = match i {
                0..20 => ((b & c) | (!b & d), 0x5a827999),
                20..40 => (b ^ c ^ d, 0x6ed9eba1),
                40..60 => ((b & c) | (b & d) | (c & d), 0x8f1bbcdc),
                _ => (b ^ c ^ d, 0xca62c1d6),
            };
            let next = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(w);
            [a, b, c, d, e] = [next, a, b.rotate_left(30), c, d];
        }
        for (value, delta) in h.iter_mut().zip([a, b, c, d, e]) {
            *value = value.wrapping_add(delta);
        }
    }
    let mut digest = [0; 20];
    for (chunk, word) in digest.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *chunk = word.to_be_bytes();
    }
    digest
}

#[derive(Debug, PartialEq, Eq)]
pub struct Frame(pub u8, pub Vec<u8>);
impl Frame {
    pub fn close(code: u16) -> Self {
        Self(8, code.to_be_bytes().to_vec())
    }
    async fn write(&self, w: &mut (impl AsyncWrite + Unpin)) -> std::io::Result<()> {
        let len = self.1.len();
        w.write_u8(128 | self.0).await?;
        match len {
            0..=125 => w.write_u8(len as u8).await?,
            126..=65535 => {
                w.write_u8(126).await?;
                w.write_u16(len as u16).await?;
            }
            _ => {
                w.write_u8(127).await?;
                w.write_u64(len as u64).await?;
            }
        }
        w.write_all(&self.1).await
    }
}

const MAX_FRAGMENTS: usize = 256;

#[derive(Default)]
struct Decoder {
    fragments: usize,
    partial: Option<Frame>,
}
impl Decoder {
    async fn read(&mut self, r: &mut (impl AsyncRead + Unpin)) -> Result<Frame, u16> {
        let lost = |_| 1006u16;
        loop {
            let first = r.read_u8().await.map_err(lost)?;
            let second = r.read_u8().await.map_err(lost)?;
            let fin = first & 128 != 0;
            let op = first & 15;
            let control = op >= 8;
            if first & 112 != 0
                || second & 128 == 0
                || !matches!(op,0..=2|8..=10)
                || (control && (!fin || second & 127 > 125))
                || (!control && (op == 0) != self.partial.is_some())
            {
                return Err(1002);
            }
            if !fin {
                self.fragments += 1;
                if self.fragments > MAX_FRAGMENTS {
                    return Err(1009);
                }
            } else if !control {
                self.fragments = 0;
            }
            let len = match second & 127 {
                126 => {
                    let n = r.read_u16().await.map_err(lost)?;
                    if n < 126 {
                        return Err(1002);
                    }
                    u64::from(n)
                }
                127 => {
                    let n = r.read_u64().await.map_err(lost)?;
                    if !(65536..=i64::MAX as u64).contains(&n) {
                        return Err(1002);
                    }
                    n
                }
                n => u64::from(n),
            };
            let prior = if control {
                0
            } else {
                self.partial.as_ref().map_or(0, |p| p.1.len())
            };
            if len > (MAX - prior) as u64 {
                return Err(1009);
            }
            let mut mask = [0; 4];
            r.read_exact(&mut mask).await.map_err(lost)?;
            let mut frame = if op == 0 {
                self.partial.take().ok_or(1002u16)?
            } else {
                Frame(op, Vec::new())
            };
            frame.1.resize(prior + len as usize, 0);
            let data = &mut frame.1[prior..];
            r.read_exact(data).await.map_err(lost)?;
            for (i, b) in data.iter_mut().enumerate() {
                *b ^= mask[i % 4];
            }
            if !fin {
                self.partial = Some(frame);
                continue;
            }
            if op == 8 && !data.is_empty() {
                if data.len() == 1
                    || !matches!(u16::from_be_bytes([data[0],data[1]]),1000..=1003|1007..=1014|3000..=4999)
                {
                    return Err(1002);
                }
                std::str::from_utf8(&data[2..]).map_err(|_| 1007u16)?;
            }
            if frame.0 == 1 {
                std::str::from_utf8(&frame.1).map_err(|_| 1007u16)?;
            }
            return Ok(frame);
        }
    }
}

pub(crate) fn protocol_error(code: u16) {
    tracing::warn!(name:"live.ws.protocol_error", close_code=u64::from(code));
}

pub(crate) fn record_close(code: u16) {
    tracing::info!(name:"live.ws.close", close_code=u64::from(code));
}

pub fn upgrade(mut req: Request, hs: Handshake, mut socket: crate::live::Socket) -> Response {
    let inbound = hyper::upgrade::on(&mut req);
    tokio::spawn(async move {
        let Ok(io) = inbound.await else {
            return record_close(1006);
        };
        let (mut r, mut w) = tokio::io::split(TokioIo::new(io));
        let mut decoder = Decoder::default();
        let mut tick = tokio::time::interval(Duration::from_millis(500));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            // A timer must never cancel a partially read header or payload.
            let next = timeout(Duration::from_secs(90), decoder.read(&mut r));
            tokio::pin!(next);
            loop {
                let incoming = tokio::select! {
                    _=tick.tick()=>None,
                    result=&mut next=>Some(match result{
                        Ok(Ok(frame))=>frame,
                        Ok(Err(1006)) => return record_close(1006),
                        Ok(Err(code)) => {
                            protocol_error(code);
                            Frame::close(code)
                        },
                        Err(_)=>Frame::close(1000),
                    }),
                };
                let received = incoming.is_some();
                let replies = match incoming {
                    Some(frame @ Frame(8, _)) => vec![frame],
                    Some(Frame(9, data)) => vec![Frame(10, data)],
                    Some(Frame(10, _)) => Vec::new(),
                    data => {
                        let replies = socket.step(data).await;
                        if replies
                            .last()
                            .is_some_and(|f| f.0 == 8 && f.1 == 4002u16.to_be_bytes())
                        {
                            protocol_error(4002);
                        }
                        replies
                    }
                };
                for reply in replies {
                    if !matches!(
                        timeout(Duration::from_secs(5), reply.write(&mut w)).await,
                        Ok(Ok(()))
                    ) {
                        return record_close(1006);
                    }
                    if reply.0 == 8 {
                        let code = match reply.1.as_slice() {
                            [hi, lo, ..] => u16::from_be_bytes([*hi, *lo]),
                            _ => 1005,
                        };
                        return record_close(code);
                    }
                }
                if received {
                    break;
                }
            }
        }
    });
    axum::http::Response::builder()
        .status(101)
        .header("connection", "Upgrade")
        .header("upgrade", "websocket")
        .header("sec-websocket-accept", hs.accept)
        .header("sec-websocket-protocol", hs.protocol)
        .body(Body::empty())
        .expect("validated upgrade")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_accept_and_header_validation() {
        let request = axum::http::Request::builder()
            .header("upgrade", "WebSocket")
            .header("connection", "keep-alive, Upgrade")
            .header("sec-websocket-version", "13")
            .header("sec-websocket-protocol", "maktab.live.v1")
            .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
            .body(axum::body::Body::empty())
            .unwrap();
        let mut req = request;
        assert_eq!(
            handshake(&req).unwrap().accept,
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        req.headers_mut()
            .append("sec-websocket-key", "bad".parse().unwrap());
        assert!(handshake(&req).is_none());
        req.headers_mut()
            .insert("sec-websocket-key", "YQ==".parse().unwrap());
        assert!(handshake(&req).is_none());
    }

    #[tokio::test]
    async fn interleaved_ping_does_not_drop_fragmented_message() {
        let mut stream = &[
            0x01,
            0x81,
            1,
            2,
            3,
            4,
            b'a' ^ 1,
            0x89,
            0x81,
            1,
            2,
            3,
            4,
            9,
            0x80,
            0x81,
            0,
            0,
            0,
            0,
            b'b',
        ][..];
        let mut decoder = Decoder::default();
        assert_eq!(decoder.read(&mut stream).await.unwrap(), Frame(9, vec![8]));
        assert_eq!(
            decoder.read(&mut stream).await.unwrap(),
            Frame(1, b"ab".to_vec())
        );
        let mut bytes = Vec::new();
        Frame(10, vec![8]).write(&mut bytes).await.unwrap();
        assert_eq!(bytes, [0x8a, 1, 8]);
        for code in [1000u16, 4001, 4002, 4003] {
            let mut bytes = Vec::new();
            Frame::close(code).write(&mut bytes).await.unwrap();
            assert_eq!(&bytes[..2], &[0x88, 2]);
            assert_eq!(bytes[2..4], code.to_be_bytes());
        }
    }

    #[tokio::test]
    async fn empty_continuations_are_bounded_across_control_frames_and_reset_after_fin() {
        let start = [0x02, 0x80, 0, 0, 0, 0];
        let more = [0x00, 0x80, 0, 0, 0, 0];
        let end = [0x80, 0x80, 0, 0, 0, 0];
        let ping = [0x89, 0x80, 0, 0, 0, 0];
        let mut frames = start.to_vec();
        frames.extend(more.repeat(255));
        frames.extend(end);
        frames.extend(start);
        frames.extend(ping);
        frames.extend(more.repeat(257));
        frames.extend(end);
        let mut input = frames.as_slice();
        let mut decoder = Decoder::default();
        assert_eq!(decoder.read(&mut input).await, Ok(Frame(2, vec![])));
        assert_eq!(decoder.read(&mut input).await, Ok(Frame(9, vec![])));
        assert_eq!(decoder.read(&mut input).await, Err(1009));
        // The ping cannot reset the budget. At least one continuation and FIN remain.
        assert!(input.len() >= more.len() + end.len());
    }

    #[tokio::test]
    async fn invalid_headers_are_refused_before_allocating_or_reading_payloads() {
        for mut bytes in [
            &[0x82, 0][..],
            &[0x09, 0x80],
            &[0xc2, 0x80],
            &[0x80, 0x80],
            &[0x88, 0x81, 0, 0, 0, 0, 0],
            &[0x89, 0xfe, 0, 126],
            &[0x82, 0xfe, 0, 1],
            &[0x82, 0xff, 0, 0, 0, 0, 0, 16, 0, 37],
            &[0x81, 0x81, 0, 0, 0, 0, 0xff],
        ] {
            assert!(matches!(
                Decoder::default().read(&mut bytes).await,
                Err(1002 | 1007 | 1009)
            ));
        }
    }
}
