//! Wave 0 S00-03 CranL Operational Spike Harness:
//! 1. Binary WebSocket idle + heartbeat + pipelined burst verifier using the S05-02
//!    36-byte `maktab.collab.v1` frame header and subprotocol negotiation.
//! 2. Authenticated AES-256-GCM encrypted backup/restore drill helper bound to region AAD.
#![forbid(unsafe_code)]

use aes_gcm::aead::{Aead, AeadCore, KeyInit, OsRng, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, Semaphore};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

/// WebSocket subprotocol negotiated for Maktab collaboration sessions (`S05-02`).
pub const COLLAB_SUBPROTOCOL: &str = "maktab.collab.v1";
/// Magic 2-byte prefix (`0x4d 0x4b` = `MK`) per `S05-02`.
pub const COLLAB_FRAME_MAGIC: [u8; 2] = *b"MK";
/// Wire protocol version (`1`).
pub const COLLAB_PROTOCOL_VERSION: u8 = 1;
/// Frame kind `0x04` (`UPDATE`) per `S05-02`.
pub const COLLAB_KIND_UPDATE: u8 = 0x04;
/// Fixed header length in bytes (`0x0024` = 36) per `S05-02`.
pub const COLLAB_HEADER_LEN: usize = 36;

/// Decoded 36-byte `maktab.collab.v1` header (`S05-02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CollabHeader {
    pub version: u8,
    pub kind: u8,
    pub flags: u16,
    pub header_len: u16,
    pub doc_id: [u8; 16],
    pub epoch: u32,
    pub seq: u32,
    pub payload_len: u32,
}

/// Summary of a binary WebSocket idle + heartbeat + pipelined burst probe run.
#[derive(Debug, Clone, Serialize)]
pub struct WsProbeReport {
    pub subprotocol: String,
    pub frames_sent: u32,
    pub frames_received: u32,
    pub dropped_frames: u32,
    pub max_in_flight: usize,
    pub pings_sent: u64,
    pub pongs_received: u64,
    pub server_pings_answered: u64,
    pub elapsed_ms: u64,
    pub max_rtt_ms: u64,
}

/// Configuration for the binary WebSocket probe.
#[derive(Debug, Clone)]
pub struct WsProbeConfig {
    pub doc_id: [u8; 16],
    pub epoch: u32,
    pub idle_cycles: u64,
    pub ping_interval: Duration,
    pub burst_frames: u32,
    pub max_in_flight: usize,
    pub payload_bytes: usize,
    pub connect_timeout: Duration,
    pub frame_timeout: Duration,
}

impl Default for WsProbeConfig {
    fn default() -> Self {
        Self {
            doc_id: [
                0x01, 0x94, 0x00, 0x00, 0x00, 0x00, 0x70, 0x00, 0x80, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x01,
            ],
            epoch: 1,
            idle_cycles: 60, // 60 * 10s = 10 minutes live CranL gate
            ping_interval: Duration::from_secs(10),
            burst_frames: 1_000,
            max_in_flight: 32,
            payload_bytes: 128,
            connect_timeout: Duration::from_secs(15),
            frame_timeout: Duration::from_secs(15),
        }
    }
}

/// Encode a deterministic `S05-02`-compliant 36-byte `maktab.collab.v1` frame header + payload.
///
/// Layout (big-endian unsigned integers, 16-octet network-order UUID):
/// - `0..2`:   magic `4d 4b` (`MK`)
/// - `2`:      version (`1`)
/// - `3`:      kind (`0x04` = `UPDATE`)
/// - `4..6`:   flags (`0`)
/// - `6..8`:   header_len (`36` = `0x0024`)
/// - `8..24`:  `doc_id` (16 bytes)
/// - `24..28`: `epoch` (`u32`)
/// - `28..32`: `seq` (`u32`)
/// - `32..36`: `payload_len` (`u32`, excluding header)
pub fn encode_collab_frame(
    doc_id: &[u8; 16],
    epoch: u32,
    seq: u32,
    payload_len: usize,
) -> Result<Vec<u8>, String> {
    let payload_len_u32 = u32::try_from(payload_len)
        .map_err(|_| format!("payload_len {payload_len} exceeds u32::MAX"))?;
    let mut frame = Vec::with_capacity(COLLAB_HEADER_LEN + payload_len);
    frame.extend_from_slice(&COLLAB_FRAME_MAGIC);
    frame.push(COLLAB_PROTOCOL_VERSION);
    frame.push(COLLAB_KIND_UPDATE);
    frame.extend_from_slice(&0u16.to_be_bytes());
    frame.extend_from_slice(&(COLLAB_HEADER_LEN as u16).to_be_bytes());
    frame.extend_from_slice(doc_id);
    frame.extend_from_slice(&epoch.to_be_bytes());
    frame.extend_from_slice(&seq.to_be_bytes());
    frame.extend_from_slice(&payload_len_u32.to_be_bytes());
    debug_assert_eq!(frame.len(), COLLAB_HEADER_LEN);
    for i in 0..payload_len {
        frame.push(((seq as usize).wrapping_add(i) & 0xff) as u8);
    }
    Ok(frame)
}

/// Decode and validate a 36-byte `maktab.collab.v1` binary frame header (`S05-02`).
pub fn decode_collab_header(frame: &[u8]) -> Result<CollabHeader, String> {
    if frame.len() < COLLAB_HEADER_LEN {
        return Err(format!(
            "frame too short: {} < {COLLAB_HEADER_LEN}",
            frame.len()
        ));
    }
    if frame[0..2] != COLLAB_FRAME_MAGIC {
        return Err(format!("invalid frame magic: {:02x?}", &frame[0..2]));
    }
    let version = frame[2];
    if version != COLLAB_PROTOCOL_VERSION {
        return Err(format!("unsupported protocol version: {version}"));
    }
    let kind = frame[3];
    let flags = u16::from_be_bytes([frame[4], frame[5]]);
    if flags != 0 {
        return Err(format!("nonzero v1 flags: {flags:#06x}"));
    }
    let header_len = u16::from_be_bytes([frame[6], frame[7]]);
    if usize::from(header_len) != COLLAB_HEADER_LEN {
        return Err(format!("invalid header_len: {header_len}"));
    }
    let mut doc_id = [0u8; 16];
    doc_id.copy_from_slice(&frame[8..24]);
    let epoch = u32::from_be_bytes([frame[24], frame[25], frame[26], frame[27]]);
    let seq = u32::from_be_bytes([frame[28], frame[29], frame[30], frame[31]]);
    let payload_len = u32::from_be_bytes([frame[32], frame[33], frame[34], frame[35]]);
    if frame.len() != COLLAB_HEADER_LEN + payload_len as usize {
        return Err(format!(
            "frame length {} does not match header {} + payload {}",
            frame.len(),
            COLLAB_HEADER_LEN,
            payload_len
        ));
    }
    Ok(CollabHeader {
        version,
        kind,
        flags,
        header_len,
        doc_id,
        epoch,
        seq,
        payload_len,
    })
}

/// Connect to a WebSocket endpoint negotiating `Sec-WebSocket-Protocol: maktab.collab.v1`
/// under a bounded connection timeout and verifying the server accepted the subprotocol.
pub async fn connect_collab_ws(
    url: &str,
    connect_timeout: Duration,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, String> {
    let mut req = url
        .into_client_request()
        .map_err(|e| format!("invalid WebSocket URL: {e}"))?;
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static(COLLAB_SUBPROTOCOL),
    );
    let (ws, response) = tokio::time::timeout(connect_timeout, connect_async(req))
        .await
        .map_err(|_| format!("WebSocket connect timed out after {connect_timeout:?}"))?
        .map_err(|e| format!("WebSocket connect failed: {e}"))?;

    let negotiated = response
        .headers()
        .get("Sec-WebSocket-Protocol")
        .and_then(|v| v.to_str().ok());
    if negotiated != Some(COLLAB_SUBPROTOCOL) {
        return Err(format!(
            "server did not negotiate {COLLAB_SUBPROTOCOL} subprotocol (got {negotiated:?})"
        ));
    }
    Ok(ws)
}

enum WriterCmd {
    Frame { seq: u32, bytes: Vec<u8> },
    Flush,
}

/// Run the binary WebSocket idle/ping/pipelined-burst probe against an already-connected stream.
pub async fn run_ws_probe_on_stream(
    ws: WebSocketStream<MaybeTlsStream<TcpStream>>,
    cfg: &WsProbeConfig,
) -> Result<WsProbeReport, String> {
    if cfg.max_in_flight == 0 {
        return Err("max_in_flight must be >= 1".to_string());
    }
    let started = Instant::now();
    let (mut sink, mut stream) = ws.split();
    let mut pings_sent = 0u64;
    let mut pongs_received = 0u64;
    let mut server_pings_answered = 0u64;
    let mut max_rtt_ms = 0u64;

    // Phase 1: idle window with periodic Ping/Pong heartbeats. While waiting for the next
    // heartbeat, poll the stream concurrently so server-initiated Pings are answered promptly
    // without resetting the client heartbeat timer.
    for cycle in 0..cfg.idle_cycles {
        let next_ping_at = tokio::time::Instant::now() + cfg.ping_interval;
        loop {
            let maybe_msg = tokio::select! {
                biased;
                () = tokio::time::sleep_until(next_ping_at) => break,
                msg = stream.next() => msg,
            };
            let msg = maybe_msg
                .ok_or_else(|| format!("stream closed during idle sleep before cycle {cycle}"))?
                .map_err(|e| format!("ws error during idle sleep before cycle {cycle}: {e}"))?;

            match msg {
                Message::Ping(_) => {
                    tokio::time::timeout(cfg.frame_timeout, sink.flush())
                        .await
                        .map_err(|_| {
                            format!(
                                "timed out flushing pong for server ping during idle cycle {cycle}"
                            )
                        })?
                        .map_err(|e| format!("failed flushing pong during idle cycle: {e}"))?;
                    server_pings_answered += 1;
                }
                Message::Pong(_) => {
                    // RFC 6455 §5.5.3 permits unsolicited Pongs; continue waiting until next_ping_at.
                }
                other => {
                    return Err(format!(
                        "unexpected frame during idle sleep before cycle {cycle}: {other:?}"
                    ));
                }
            }
        }

        let ping_token = cycle.to_be_bytes().to_vec();
        let ping_sent_at = Instant::now();
        tokio::time::timeout(
            cfg.frame_timeout,
            sink.send(Message::Ping(ping_token.clone().into())),
        )
        .await
        .map_err(|_| format!("timed out sending ping {cycle}"))?
        .map_err(|e| format!("send ping {cycle} failed: {e}"))?;
        pings_sent += 1;

        let deadline = tokio::time::Instant::now() + cfg.frame_timeout;
        loop {
            let msg = tokio::time::timeout_at(deadline, stream.next())
                .await
                .map_err(|_| format!("timed out waiting for pong {cycle}"))?
                .ok_or_else(|| format!("stream closed waiting for pong {cycle}"))?
                .map_err(|e| format!("ws error waiting for pong {cycle}: {e}"))?;

            match msg {
                Message::Pong(data) if data.as_ref() == ping_token.as_slice() => {
                    pongs_received += 1;
                    let rtt = ping_sent_at.elapsed().as_millis() as u64;
                    max_rtt_ms = max_rtt_ms.max(rtt);
                    break;
                }
                Message::Pong(_) => {
                    // RFC 6455 §5.5.3 permits unsolicited unidirectional Pongs; keep waiting
                    // within the fixed deadline for our matching ping_token Pong.
                }
                Message::Ping(_) => {
                    // tungstenite automatically queues the RFC 6455 Pong reply on read;
                    // flush the sink to transmit it promptly without sending a duplicate Pong.
                    tokio::time::timeout_at(deadline, sink.flush())
                        .await
                        .map_err(|_| {
                            format!("timed out flushing pong for server ping during cycle {cycle}")
                        })?
                        .map_err(|e| format!("failed flushing pong for server ping: {e}"))?;
                    server_pings_answered += 1;
                }
                other => {
                    return Err(format!(
                        "expected matching Pong for cycle {cycle}, got {other:?}"
                    ));
                }
            }
        }
    }

    // Phase 2: pipelined burst with bounded in-flight window (`cfg.max_in_flight`),
    // concurrently sending frames and collecting echoes while answering server pings and
    // tracking per-sequence RTTs under an absolute binary-progress deadline.
    let sem = Arc::new(Semaphore::new(cfg.max_in_flight));
    let sent_at = Arc::new(Mutex::new(HashMap::<u32, Instant>::with_capacity(
        cfg.max_in_flight,
    )));
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<WriterCmd>(cfg.max_in_flight.saturating_mul(2) + 8);
    let write_timeout = cfg.frame_timeout;
    let writer_sent_at = Arc::clone(&sent_at);

    let writer_task = async move {
        while let Some(cmd) = cmd_rx.recv().await {
            match cmd {
                WriterCmd::Frame { seq, bytes } => {
                    writer_sent_at
                        .lock()
                        .map_err(|_| "sent_at mutex poisoned".to_string())?
                        .insert(seq, Instant::now());
                    tokio::time::timeout(write_timeout, sink.send(Message::Binary(bytes.into())))
                        .await
                        .map_err(|_| "timed out writing burst WebSocket frame".to_string())?
                        .map_err(|e| format!("WebSocket write failed during burst: {e}"))?;
                }
                WriterCmd::Flush => {
                    tokio::time::timeout(write_timeout, sink.flush())
                        .await
                        .map_err(|_| "timed out flushing WebSocket pong during burst".to_string())?
                        .map_err(|e| format!("WebSocket flush failed during burst: {e}"))?;
                }
            }
        }
        let _ = tokio::time::timeout(write_timeout, sink.send(Message::Close(None))).await;
        Ok::<(), String>(())
    };

    let prod_sem = Arc::clone(&sem);
    let prod_tx = cmd_tx.clone();
    let doc_id = cfg.doc_id;
    let epoch = cfg.epoch;
    let burst_frames = cfg.burst_frames;
    let payload_bytes = cfg.payload_bytes;
    let frame_timeout = cfg.frame_timeout;
    let producer_task = async move {
        for seq in 0..burst_frames {
            let permit = tokio::time::timeout(frame_timeout, prod_sem.acquire())
                .await
                .map_err(|_| format!("timed out waiting for in-flight window at seq {seq}"))?
                .map_err(|_| "in-flight semaphore closed".to_string())?;
            permit.forget();

            let frame = encode_collab_frame(&doc_id, epoch, seq, payload_bytes)?;
            tokio::time::timeout(
                frame_timeout,
                prod_tx.send(WriterCmd::Frame { seq, bytes: frame }),
            )
            .await
            .map_err(|_| format!("timed out queuing burst frame {seq}"))?
            .map_err(|_| "writer channel closed during burst".to_string())?;
        }
        drop(prod_tx);
        Ok::<u32, String>(burst_frames)
    };

    let read_sem = Arc::clone(&sem);
    let read_tx = cmd_tx;
    let reader_sent_at = Arc::clone(&sent_at);
    let reader_task = async move {
        let mut received = HashSet::with_capacity(burst_frames as usize);
        let mut burst_server_pings = 0u64;
        let mut burst_max_rtt_ms = 0u64;
        let mut progress_deadline = tokio::time::Instant::now() + frame_timeout;

        while received.len() < burst_frames as usize {
            let msg = tokio::time::timeout_at(progress_deadline, stream.next())
                .await
                .map_err(|_| {
                    format!(
                        "timed out during pipelined burst ({}/{} received)",
                        received.len(),
                        burst_frames
                    )
                })?
                .ok_or_else(|| {
                    format!(
                        "stream closed early during pipelined burst ({}/{} received)",
                        received.len(),
                        burst_frames
                    )
                })?
                .map_err(|e| format!("ws error during burst: {e}"))?;

            match msg {
                Message::Binary(data) => {
                    let header = decode_collab_header(data.as_ref())?;
                    if header.kind != COLLAB_KIND_UPDATE {
                        return Err(format!("unexpected frame kind: {:#04x}", header.kind));
                    }
                    if header.doc_id != doc_id || header.epoch != epoch {
                        return Err("echoed frame doc_id or epoch mismatch".to_string());
                    }
                    if header.seq >= burst_frames {
                        return Err(format!("out-of-range seq: {}", header.seq));
                    }
                    if received.contains(&header.seq) {
                        return Err(format!("duplicate echoed seq: {}", header.seq));
                    }
                    let expected = encode_collab_frame(&doc_id, epoch, header.seq, payload_bytes)?;
                    if data.as_ref() != expected.as_slice() {
                        return Err(format!("payload corruption for seq {}", header.seq));
                    }
                    let t0 = reader_sent_at
                        .lock()
                        .map_err(|_| "sent_at mutex poisoned".to_string())?
                        .remove(&header.seq)
                        .ok_or_else(|| format!("received echo for unsent seq {}", header.seq))?;
                    received.insert(header.seq);
                    burst_max_rtt_ms = burst_max_rtt_ms.max(t0.elapsed().as_millis() as u64);
                    read_sem.add_permits(1);
                    progress_deadline = tokio::time::Instant::now() + frame_timeout;
                }
                Message::Ping(_) => {
                    tokio::time::timeout_at(progress_deadline, read_tx.send(WriterCmd::Flush))
                        .await
                        .map_err(|_| {
                            "timed out queuing server pong flush during burst".to_string()
                        })?
                        .map_err(|_| {
                            "writer channel closed while answering server ping".to_string()
                        })?;
                    burst_server_pings += 1;
                }
                Message::Pong(_) => {
                    // Do not advance progress_deadline on control frames.
                }
                other => {
                    return Err(format!(
                        "unexpected WebSocket frame during burst: {other:?}"
                    ));
                }
            }
        }
        drop(read_tx);
        Ok::<(u32, u64, u64), String>((received.len() as u32, burst_server_pings, burst_max_rtt_ms))
    };

    let ((), frames_sent, (frames_received, burst_server_pings, burst_max_rtt_ms)) =
        tokio::try_join!(writer_task, producer_task, reader_task)?;
    server_pings_answered += burst_server_pings;
    max_rtt_ms = max_rtt_ms.max(burst_max_rtt_ms);

    Ok(WsProbeReport {
        subprotocol: COLLAB_SUBPROTOCOL.to_string(),
        frames_sent,
        frames_received,
        dropped_frames: frames_sent.saturating_sub(frames_received),
        max_in_flight: cfg.max_in_flight,
        pings_sent,
        pongs_received,
        server_pings_answered,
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
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

    async fn spawn_collab_echo_server(
        drop_seq: Option<u32>,
        inject_server_ping: bool,
    ) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");

        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept client");
            let ws = accept_hdr_async(stream, |req: &Request, mut resp: Response| {
                let offered = req
                    .headers()
                    .get("Sec-WebSocket-Protocol")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");
                if offered.split(',').any(|p| p.trim() == COLLAB_SUBPROTOCOL) {
                    resp.headers_mut().insert(
                        "Sec-WebSocket-Protocol",
                        HeaderValue::from_static(COLLAB_SUBPROTOCOL),
                    );
                    Ok(resp)
                } else {
                    Err(ErrorResponse::new(Some(
                        "missing maktab.collab.v1 subprotocol".to_string(),
                    )))
                }
            })
            .await
            .expect("ws handshake");

            let (mut write, mut read) = ws.split();
            let mut seen = 0u32;
            while let Some(Ok(msg)) = read.next().await {
                match msg {
                    Message::Binary(data) => {
                        let seq = decode_collab_header(data.as_ref()).map(|h| h.seq).ok();
                        if inject_server_ping && seen == 5 {
                            let _ = write.send(Message::Ping(b"srv-ping".to_vec().into())).await;
                        }
                        seen += 1;
                        if drop_seq.is_some() && seq == drop_seq {
                            continue;
                        }
                        if write.send(Message::Binary(data)).await.is_err() {
                            break;
                        }
                    }
                    Message::Ping(_) => {
                        // tungstenite auto-queues the RFC 6455 Pong for the received Ping;
                        // either send our injected server Ping (which also flushes the Pong)
                        // or flush directly so we never emit duplicate Pongs.
                        if inject_server_ping {
                            if write
                                .send(Message::Ping(b"srv-idle-ping".to_vec().into()))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        } else if write.flush().await.is_err() {
                            break;
                        }
                    }
                    Message::Pong(_) => {}
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        });
        (addr, server)
    }

    #[test]
    fn collab_v1_header_matches_independent_s05_02_byte_fixture() {
        let doc_id: [u8; 16] = [
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
            0x0f, 0x10,
        ];
        let frame = encode_collab_frame(&doc_id, 0x0000_0007, 0x0000_002a, 4).expect("encode");

        // Independent S05-02 wire fixture (36-byte header + 4-byte deterministic payload).
        let expected: [u8; 40] = [
            0x4d, 0x4b, // magic "MK"
            0x01, // version 1
            0x04, // kind UPDATE
            0x00, 0x00, // flags 0
            0x00, 0x24, // header_len 36
            0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, // doc_id[0..8]
            0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e, 0x0f, 0x10, // doc_id[8..16]
            0x00, 0x00, 0x00, 0x07, // epoch 7
            0x00, 0x00, 0x00, 0x2a, // seq 42
            0x00, 0x00, 0x00, 0x04, // payload_len 4
            0x2a, 0x2b, 0x2c, 0x2d, // payload
        ];
        assert_eq!(frame.as_slice(), &expected);

        let decoded = decode_collab_header(&expected).expect("decode fixture");
        assert_eq!(
            decoded,
            CollabHeader {
                version: 1,
                kind: 0x04,
                flags: 0,
                header_len: 36,
                doc_id,
                epoch: 7,
                seq: 42,
                payload_len: 4,
            }
        );

        // Reject invalid magic/version/flags.
        let mut bad_magic = expected;
        bad_magic[0] = b'X';
        assert!(decode_collab_header(&bad_magic).is_err());

        let mut bad_ver = expected;
        bad_ver[2] = 0x54;
        assert!(decode_collab_header(&bad_ver).is_err());
    }

    #[tokio::test]
    async fn pipelined_ws_probe_negotiates_subprotocol_handles_server_pings_and_drops_zero() {
        let (addr, server) = spawn_collab_echo_server(None, true).await;
        let url = format!("ws://{addr}");
        let ws = connect_collab_ws(&url, Duration::from_secs(5))
            .await
            .expect("connect with maktab.collab.v1");
        let cfg = WsProbeConfig {
            idle_cycles: 2,
            ping_interval: Duration::from_millis(20),
            burst_frames: 250,
            max_in_flight: 32,
            payload_bytes: 96,
            connect_timeout: Duration::from_secs(5),
            frame_timeout: Duration::from_secs(5),
            ..WsProbeConfig::default()
        };
        let report = run_ws_probe_on_stream(ws, &cfg)
            .await
            .expect("probe succeeds");
        server.await.expect("server join");

        assert_eq!(report.subprotocol, COLLAB_SUBPROTOCOL);
        assert_eq!(report.frames_sent, 250);
        assert_eq!(report.frames_received, 250);
        assert_eq!(report.dropped_frames, 0);
        assert_eq!(report.pings_sent, 2);
        assert_eq!(report.pongs_received, 2);
        assert!(
            report.server_pings_answered >= 3,
            "expected server pings during idle and burst to be answered"
        );
    }

    #[tokio::test]
    async fn pipelined_ws_probe_detects_dropped_frame() {
        let (addr, _server) = spawn_collab_echo_server(Some(17), false).await;
        let url = format!("ws://{addr}");
        let ws = connect_collab_ws(&url, Duration::from_secs(5))
            .await
            .expect("connect");
        let cfg = WsProbeConfig {
            idle_cycles: 0,
            ping_interval: Duration::from_millis(10),
            burst_frames: 64,
            max_in_flight: 16,
            payload_bytes: 32,
            connect_timeout: Duration::from_secs(5),
            frame_timeout: Duration::from_millis(250),
            ..WsProbeConfig::default()
        };
        let err = run_ws_probe_on_stream(ws, &cfg)
            .await
            .expect_err("dropped frame in pipelined burst must fail probe");
        assert!(
            err.contains("timed out") || err.contains("closed early"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn pipelined_ws_probe_times_out_despite_unsolicited_pongs_when_final_frame_dropped() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let _server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let ws = accept_hdr_async(stream, |_req: &Request, mut resp: Response| {
                resp.headers_mut().insert(
                    "Sec-WebSocket-Protocol",
                    HeaderValue::from_static(COLLAB_SUBPROTOCOL),
                );
                Ok(resp)
            })
            .await
            .expect("handshake");
            let (mut write, mut read) = ws.split();
            while let Some(Ok(msg)) = read.next().await {
                if let Message::Binary(data) = msg {
                    let seq = decode_collab_header(data.as_ref()).map(|h| h.seq).ok();
                    if seq == Some(7) {
                        // Drop the final frame and keep emitting unsolicited Pongs every 40 ms.
                        for _ in 0..20 {
                            tokio::time::sleep(Duration::from_millis(40)).await;
                            if write
                                .send(Message::Pong(b"keepalive".to_vec().into()))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        break;
                    }
                    if write.send(Message::Binary(data)).await.is_err() {
                        break;
                    }
                }
            }
        });

        let url = format!("ws://{addr}");
        let ws = connect_collab_ws(&url, Duration::from_secs(5))
            .await
            .expect("connect");
        let cfg = WsProbeConfig {
            idle_cycles: 0,
            ping_interval: Duration::from_millis(10),
            burst_frames: 8,
            max_in_flight: 8,
            payload_bytes: 32,
            connect_timeout: Duration::from_secs(5),
            frame_timeout: Duration::from_millis(200),
            ..WsProbeConfig::default()
        };
        let started = Instant::now();
        let err = run_ws_probe_on_stream(ws, &cfg)
            .await
            .expect_err("unsolicited Pongs must not postpone burst timeout");
        assert!(err.contains("timed out"), "unexpected error: {err}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "probe waited too long despite absolute burst progress deadline"
        );
    }

    #[tokio::test]
    async fn idle_phase_answers_server_ping_between_client_heartbeats() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let ws = accept_hdr_async(stream, |_req: &Request, mut resp: Response| {
                resp.headers_mut().insert(
                    "Sec-WebSocket-Protocol",
                    HeaderValue::from_static(COLLAB_SUBPROTOCOL),
                );
                Ok(resp)
            })
            .await
            .expect("handshake");
            let (mut write, mut read) = ws.split();

            // Immediately send a server Ping while the client is inside its 400 ms idle sleep,
            // and require the Pong reply within 150 ms (strictly before the client heartbeat fires).
            let token = b"mid-sleep-ping".to_vec();
            write
                .send(Message::Ping(token.clone().into()))
                .await
                .expect("send server ping");
            let reply = tokio::time::timeout(Duration::from_millis(150), read.next())
                .await
                .expect("client must answer server ping during idle sleep")
                .expect("stream open")
                .expect("valid ws frame");
            match reply {
                Message::Pong(data) => assert_eq!(data.as_ref(), token.as_slice()),
                other => panic!("expected Pong during idle sleep, got {other:?}"),
            }

            // Now handle the client's scheduled heartbeat Ping and small burst.
            while let Some(Ok(msg)) = read.next().await {
                match msg {
                    Message::Ping(_) => {
                        if write.flush().await.is_err() {
                            break;
                        }
                    }
                    Message::Binary(data) => {
                        if write.send(Message::Binary(data)).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        });

        let url = format!("ws://{addr}");
        let ws = connect_collab_ws(&url, Duration::from_secs(5))
            .await
            .expect("connect");
        let cfg = WsProbeConfig {
            idle_cycles: 1,
            ping_interval: Duration::from_millis(400),
            burst_frames: 4,
            max_in_flight: 4,
            payload_bytes: 16,
            connect_timeout: Duration::from_secs(5),
            frame_timeout: Duration::from_secs(5),
            ..WsProbeConfig::default()
        };
        let report = run_ws_probe_on_stream(ws, &cfg)
            .await
            .expect("probe succeeds");
        server.await.expect("server assertions passed");
        assert_eq!(report.server_pings_answered, 1);
        assert_eq!(report.pongs_received, 1);
        assert_eq!(report.frames_received, 4);
    }

    #[tokio::test]
    async fn burst_mode_with_zero_idle_cycles_reports_delayed_binary_rtt() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let ws = accept_hdr_async(stream, |_req: &Request, mut resp: Response| {
                resp.headers_mut().insert(
                    "Sec-WebSocket-Protocol",
                    HeaderValue::from_static(COLLAB_SUBPROTOCOL),
                );
                Ok(resp)
            })
            .await
            .expect("handshake");
            let (mut write, mut read) = ws.split();
            while let Some(Ok(msg)) = read.next().await {
                match msg {
                    Message::Binary(data) => {
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        if write.send(Message::Binary(data)).await.is_err() {
                            break;
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        });

        let url = format!("ws://{addr}");
        let ws = connect_collab_ws(&url, Duration::from_secs(5))
            .await
            .expect("connect");
        let cfg = WsProbeConfig {
            idle_cycles: 0,
            ping_interval: Duration::from_millis(10),
            burst_frames: 4,
            max_in_flight: 4,
            payload_bytes: 32,
            connect_timeout: Duration::from_secs(5),
            frame_timeout: Duration::from_secs(5),
            ..WsProbeConfig::default()
        };
        let report = run_ws_probe_on_stream(ws, &cfg)
            .await
            .expect("probe succeeds");
        server.await.expect("server join");
        assert_eq!(report.frames_received, 4);
        assert!(
            report.max_rtt_ms >= 30,
            "expected delayed burst RTT >= 30 ms, got {} ms",
            report.max_rtt_ms
        );
    }

    #[tokio::test]
    async fn pipelined_ws_probe_rejects_premature_unsent_echo() {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let cfg = WsProbeConfig {
            idle_cycles: 0,
            ping_interval: Duration::from_millis(10),
            burst_frames: 2,
            max_in_flight: 1,
            payload_bytes: 32,
            connect_timeout: Duration::from_secs(5),
            frame_timeout: Duration::from_secs(2),
            ..WsProbeConfig::default()
        };
        let premature_seq1 =
            encode_collab_frame(&cfg.doc_id, cfg.epoch, 1, cfg.payload_bytes).expect("encode");

        let _server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let ws = accept_hdr_async(stream, |_req: &Request, mut resp: Response| {
                resp.headers_mut().insert(
                    "Sec-WebSocket-Protocol",
                    HeaderValue::from_static(COLLAB_SUBPROTOCOL),
                );
                Ok(resp)
            })
            .await
            .expect("handshake");
            let (mut write, mut read) = ws.split();
            if let Some(Ok(Message::Binary(seq0_data))) = read.next().await {
                // With max_in_flight == 1, seq 1 has NOT been sent yet.
                // Return seq 1 prematurely, then echo seq 0 and drop real seq 1.
                let _ = write.send(Message::Binary(premature_seq1.into())).await;
                let _ = write.send(Message::Binary(seq0_data)).await;
            }
        });

        let url = format!("ws://{addr}");
        let ws = connect_collab_ws(&url, Duration::from_secs(5))
            .await
            .expect("connect");
        let err = run_ws_probe_on_stream(ws, &cfg)
            .await
            .expect_err("premature echo for unsent seq 1 must be rejected");
        assert!(
            err.contains("unsent seq 1"),
            "expected unsent seq 1 error, got: {err}"
        );
    }

    #[test]
    fn encrypted_backup_roundtrip_and_ciphertext_tag_and_region_tamper_fail_closed() {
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

        // Single bit flip in ciphertext body (first ciphertext byte immediately after 12-byte nonce).
        let mut tampered_ciphertext = sealed.clone();
        tampered_ciphertext[12] ^= 0x01;
        assert!(open_backup(&key, aad_ksa, &tampered_ciphertext).is_err());

        // Single bit flip in the 16-byte GCM authentication tag.
        let mut tampered_tag = sealed.clone();
        let last = tampered_tag.len() - 1;
        tampered_tag[last] ^= 0x01;
        assert!(open_backup(&key, aad_ksa, &tampered_tag).is_err());
    }
}
