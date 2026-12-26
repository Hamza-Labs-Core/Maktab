//! Regional transport must connect directly to the approved address, verify
//! TLS against host, disable redirects and proxies, and cap response size/time.
use crate::{Error, Event, HomeRegion};
use maktab_crypto::secret::{constant_time_eq, webhook_mac, SecretBytes};
use maktab_protocol::sign::automation::Callback;
use std::net::IpAddr;
use uuid::Uuid;
pub struct Key {
    pub id: u64,
    pub secret: SecretBytes,
}
impl Key {
    pub fn sign(&self, at: u64, body: &[u8]) -> Result<[u8; 32], Error> {
        if self.secret.len() < 32 || self.id == 0 {
            return Err(Error::Invalid);
        }
        Ok(webhook_mac(&self.secret, at, body))
    }
    pub fn verify(&self, id: u64, now: u64, at: u64, body: &[u8], tag: &[u8]) -> bool {
        self.id == id
            && now.abs_diff(at) <= 300
            && self
                .sign(at, body)
                .is_ok_and(|mac| constant_time_eq(&mac, tag))
    }
}
pub struct Ring {
    pub current: Key,
    pub previous: Option<(Key, u64)>,
}
impl Ring {
    pub fn receive(
        &self,
        id: u64,
        now: u64,
        at: u64,
        body: &[u8],
        tag: &[u8],
    ) -> Result<Callback, Error> {
        if !(self.current.verify(id, now, at, body, tag)
            || self.previous.as_ref().is_some_and(|(old, rotated)| {
                old.id != self.current.id
                    && now >= *rotated
                    && now - rotated <= 300
                    && at <= *rotated
                    && old.verify(id, now, at, body, tag)
            }))
        {
            return Err(Error::Forbidden);
        }
        let event: Callback = serde_json::from_slice(body).map_err(|_| Error::Invalid)?;
        if event.version != 1 || event.event_id.is_nil() || event.sequence == 0 {
            return Err(Error::Invalid);
        }
        Ok(event)
    }
}
pub fn body(event: &Event, id: Uuid) -> Result<Vec<u8>, Error> {
    let e = &event.body;
    serde_json::to_vec(&Callback {
        version: 1,
        event_id: id,
        kind: serde_json::from_value(serde_json::to_value(e.kind).map_err(|_| Error::Invalid)?)
            .map_err(|_| Error::Invalid)?,
        envelope: e.scope.envelope,
        sequence: e.seq,
        region: e.scope.region,
        at: e.at,
    })
    .map_err(|_| Error::Invalid)
}
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a, b, c, _] = v.octets();
            !v.is_private()
                && !v.is_loopback()
                && !v.is_link_local()
                && !v.is_documentation()
                && a != 0
                && a < 224
                && !matches!(
                    (a, b, c),
                    (100, 64..=127, _)
                        | (192, 0, 0)
                        | (192, 88, 99)
                        | (198, 18..=19, _)
                        | (168, 63, 129)
                )
        }
        IpAddr::V6(v) => {
            let [a, b, ..] = v.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, _)
                )
        }
    }
}
pub fn host(origin: &str) -> Option<&str> {
    let h = origin.strip_prefix("https://")?;
    (h.len() <= 253
        && h.contains('.')
        && h.split('.').all(|s| {
            !s.is_empty()
                && s.len() <= 63
                && !s.starts_with('-')
                && !s.ends_with('-')
                && s.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        && h.rsplit('.')
            .next()?
            .bytes()
            .all(|b| b.is_ascii_lowercase()))
    .then_some(h)
}
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    Delivered,
    Retry(u64),
    Dead,
}
pub fn outcome(status: u16, attempt: u32, after: u64, jitter: u64) -> Outcome {
    tracing::info!(name:"hook.attempt",class=status/100,attempt);
    if (200..300).contains(&status) {
        Outcome::Delivered
    } else if attempt >= 8 || !matches!(status, 0 | 408 | 429 | 500..=599) {
        Outcome::Dead
    } else {
        Outcome::Retry(after.max((1 << attempt) + jitter % 30).min(3600))
    }
}
pub struct Destination {
    pub origin: String,
    pub path: String,
    pub region: HomeRegion,
    pub subscription: Uuid,
}
pub struct Signed<'a> {
    pub at: u64,
    pub key_id: u64,
    pub mac: [u8; 32],
    pub body: &'a [u8],
}
pub trait Transport {
    /// Re-resolve and verify the registered destination, region, and KMS key together on every attempt.
    fn approved_address(&self, d: &Destination, key_id: u64) -> Option<IpAddr>;
    fn post_pinned(&self, ip: IpAddr, d: &Destination, request: Signed<'_>) -> (u16, u64);
}
impl Destination {
    pub fn attempt(
        &self,
        transport: &dyn Transport,
        key: &Key,
        body: &[u8],
        at: u64,
        attempt: u32,
        jitter: u64,
    ) -> Result<Outcome, Error> {
        let ip = transport
            .approved_address(self, key.id)
            .filter(|ip| public(*ip))
            .ok_or(Error::Forbidden)?;
        if host(&self.origin).is_none()
            || !self.path.starts_with('/')
            || self.path.starts_with("//")
            || !self
                .path
                .bytes()
                .all(|b| b.is_ascii_graphic() && b != b'\\' && b != b'#')
        {
            return Err(Error::Invalid);
        }
        let (status, after) = transport.post_pinned(
            ip,
            self,
            Signed {
                at,
                key_id: key.id,
                mac: key.sign(at, body)?,
                body,
            },
        );
        Ok(outcome(status, attempt, after, jitter))
    }
}
