//! Wave 0 S00-03 CranL Operational Spike Harness:
//! 1. Binary WebSocket idle + heartbeat + burst frame verifier (`maktab.collab.v1` 36-byte header).
//! 2. Authenticated AES-256-GCM encrypted backup/restore drill helper bound to region AAD.
#![forbid(unsafe_code)]

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

/// Magic 4-byte prefix for `maktab.collab.v1` binary frames (`MKTB`).
pub const COLLAB_FRAME_MAGIC: [u8; 4] = *b"MKTB";
/// Total header length of a `maktab.collab.v1` frame (bytes).
pub const COLLAB_HEADER_LEN: usize = 36;

/// Summary of a binary WebSocket idle + heartbeat + burst probe run.
#[derive(Debug, Clone, Serialize)]
pub struct WsProbeReport {
    pub frames_sent: u64,
    pub frames_received: u64,
    pub dropped_frames: u64,
    pub pings_sent: u64,
    pub pongs_received: u64,
    pub elapsed_ms: u64,
    pub max_rtt_ms: u64,
}

/// Configuration for the binary WebSocket probe.
#[derive(Debug, Clone)]
pub struct WsProbeConfig {
    pub idle_cycles: u64,
    pub ping_interval: Duration,
    pub burst_frames: u64,
    pub payload_bytes: usize,
    pub frame_timeout: Duration,
}

impl Default for WsProbeConfig {
    fn default() -> Self {
        Self {
            idle_cycles: 60, // 60 * 10s = 10 minutes live CranL gate
            ping_interval: Duration::from_secs(10),
            burst_frames: 1_000,
            payload_bytes: 128,
            frame_timeout: Duration::from_secs(15),
        }
    }
}

/// Encode a deterministic 36-byte `maktab.collab.v1` frame header + payload.
pub fn encode_collab_frame(seq: u64, payload_len: usize) -> Vec<u8> {
    let mut frame = Vec::with_capacity(COLLAB_HEADER_LEN + payload_len);
    frame.extend_from_slice(&COLLAB_FRAME_MAGIC);
    frame.extend_from_slice(&1u16.to_be_bytes()); // protocol version = 1
    frame.extend_from_slice(&0x0001u16.to_be_bytes()); // kind = delta
    frame.extend_from_slice(&seq.to_be_bytes()); // 8-byte sequence
    frame.extend_from_slice(&[0x5Au8; 16]); // 16-byte opaque op_id placeholder
    frame.extend_from_slice(&(payload_len as u32).to_be_bytes());
    debug_assert_eq!(frame.len(), COLLAB_HEADER_LEN);
    for i in 0..payload_len {
        frame.push(((seq as usize + i) & 0xff) as u8);
    }
    frame
}

/// Run the binary WebSocket idle/ping/burst probe against an already-connected stream.
pub async fn run_ws_probe_on_stream(
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    cfg: &WsProbeConfig,
) -> Result<WsProbeReport, String> {
    let started = Instant::now();
    let (mut sink, mut stream) = ws.split();
    let mut frames_sent = 0u64;
    let mut frames_received = 0u64;
    let mut pings_sent = 0u64;
    let mut pongs_received = 0u64;
    let mut max_rtt_ms = 0u64;

    // Phase 1: idle window with periodic Ping/Pong heartbeats.
    for cycle in 0..cfg.idle_cycles {
        tokio::time::sleep(cfg.ping_interval).await;
        let ping_token = cycle.to_be_bytes().to_vec();
        let ping_sent_at = Instant::now();
        sink.send(Message::Ping(ping_token.clone().into()))
            .await
            .map_err(|e| format!("send ping {cycle} failed: {e}"))?;
        pings_sent += 1;

        let msg = tokio::time::timeout(cfg.frame_timeout, stream.next())
            .await
            .map_err(|_| format!("timed out waiting for pong {cycle}"))?
            .ok_or_else(|| format!("stream closed waiting for pong {cycle}"))?
            .map_err(|e| format!("ws error waiting for pong {cycle}: {e}"))?;

        match msg {
            Message::Pong(data) if data.as_ref() == ping_token.as_slice() => {
                pongs_received += 1;
                let rtt = ping_sent_at.elapsed().as_millis() as u64;
                max_rtt_ms = max_rtt_ms.max(rtt);
            }
            other => {
                return Err(format!(
                    "expected matching Pong for cycle {cycle}, got {other:?}"
                ));
            }
        }
    }

    // Phase 2: burst of sequenced binary frames, verifying zero drops and exact echo bytes.
    for seq in 0..cfg.burst_frames {
        let expected = encode_collab_frame(seq, cfg.payload_bytes);
        let sent_at = Instant::now();
        sink.send(Message::Binary(expected.clone().into()))
            .await
            .map_err(|e| format!("send binary frame {seq} failed: {e}"))?;
        frames_sent += 1;

        let msg = tokio::time::timeout(cfg.frame_timeout, stream.next())
            .await
            .map_err(|_| format!("timed out waiting for binary frame {seq}"))?
            .ok_or_else(|| format!("stream closed waiting for binary frame {seq}"))?
            .map_err(|e| format!("ws error waiting for binary frame {seq}: {e}"))?;

        match msg {
            Message::Binary(data) if data.as_ref() == expected.as_slice() => {
                frames_received += 1;
                let rtt = sent_at.elapsed().as_millis() as u64;
                max_rtt_ms = max_rtt_ms.max(rtt);
            }
            other => {
                return Err(format!(
                    "unexpected binary response for seq {seq}: {other:?}"
                ));
            }
        }
    }

    let _ = sink.send(Message::Close(None)).await;

    Ok(WsProbeReport {
        frames_sent,
        frames_received,
        dropped_frames: frames_sent.saturating_sub(frames_received),
        pings_sent,
        pongs_received,
        elapsed_ms: started.elapsed().as_millis() as u64,
        max_rtt_ms,
    })
}

/// Seal a PostgreSQL dump artifact with AES-256-GCM bound to region/backup AAD using a fresh
/// CSPRNG 96-bit nonce.
/// Output layout: `[12-byte nonce][ciphertext || 16-byte tag]`.
pub fn seal_backup(key: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> Result<Vec<u8>, String> {
    let cipher = Aes256Gcm::new(key.into());
    let nonce = Aes256Gcm::generate_nonce(&mut OsRng);
    let ciphertext = cipher
        .encrypt(
            &nonce,
            Payload {
                msg: plaintext,
                aad,
            },
        )
        .map_err(|_| "AES-256-GCM backup seal failed".to_string())?;
    let mut out = Vec::with_capacity(12 + ciphertext.len());
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

/// Decrypt and authenticate a sealed backup artifact bound to exact `aad`.
pub fn open_backup(key: &[u8; 32], aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, String> {
    if sealed.len() < 12 + 16 {
        return Err("sealed backup shorter than nonce + tag".to_string());
    }
    let (nonce, ciphertext) = sealed.split_at(12);
    let cipher = Aes256Gcm::new(key.into());
    cipher
        .decrypt(
            Nonce::from_slice(nonce),
            Payload {
                msg: ciphertext,
                aad,
            },
        )
        .map_err(|_| "AES-256-GCM backup authentication failed".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::{accept_async, connect_async};

    #[tokio::test]
    async fn loopback_binary_ws_idle_ping_and_burst_drops_zero_frames() {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept client");
            let ws = accept_async(stream).await.expect("ws handshake");
            let (mut write, mut read) = ws.split();
            while let Some(Ok(msg)) = read.next().await {
                match msg {
                    Message::Binary(data) => {
                        if write.send(Message::Binary(data)).await.is_err() {
                            break;
                        }
                    }
                    Message::Ping(payload) => {
                        if write.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        });

        let url = format!("ws://{addr}");
        let (ws, _) = connect_async(&url).await.expect("connect loopback ws");
        let cfg = WsProbeConfig {
            idle_cycles: 3,
            ping_interval: Duration::from_millis(25),
            burst_frames: 250,
            payload_bytes: 96,
            frame_timeout: Duration::from_secs(5),
        };
        let report = run_ws_probe_on_stream(ws, &cfg)
            .await
            .expect("probe succeeds");
        server.await.expect("server join");

        assert_eq!(report.frames_sent, 250);
        assert_eq!(report.frames_received, 250);
        assert_eq!(report.dropped_frames, 0);
        assert_eq!(report.pings_sent, 3);
        assert_eq!(report.pongs_received, 3);
    }

    #[test]
    fn encrypted_backup_roundtrip_and_tamper_or_region_mismatch_fails_closed() {
        let generated_key = Aes256Gcm::generate_key(&mut OsRng);
        let key: [u8; 32] = generated_key.into();
        let aad_ksa = b"region=me-ksa;target=jeddah-1;backup=pg_dump_20261218";
        let aad_eu = b"region=eu;target=germany-1;backup=pg_dump_20261218";
        let dump = b"-- PostgreSQL dump\nCREATE TABLE workspaces (id uuid PRIMARY KEY);\n";

        let sealed = seal_backup(&key, aad_ksa, dump).expect("seal");
        let sealed_second = seal_backup(&key, aad_ksa, dump).expect("seal second");
        assert_ne!(
            &sealed[..12],
            &sealed_second[..12],
            "fresh CSPRNG nonce must differ across seals"
        );
        assert!(!sealed.windows(10).any(|w| w == b"workspaces"));

        let restored = open_backup(&key, aad_ksa, &sealed).expect("restore");
        assert_eq!(restored, dump);

        // Wrong region AAD must fail closed.
        assert!(open_backup(&key, aad_eu, &sealed).is_err());

        // Single bit flip in ciphertext must fail authentication.
        let mut tampered = sealed.clone();
        let last = tampered.len() - 1;
        tampered[last] ^= 0x01;
        assert!(open_backup(&key, aad_ksa, &tampered).is_err());
    }
}
