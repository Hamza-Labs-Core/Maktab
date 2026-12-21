#![no_main]

use libfuzzer_sys::fuzz_target;
use maktab_protocol::collab::{
    decode_frame, decode_frame_header, InboundSequencer, StreamDirection,
};

fuzz_target!(|data: &[u8]| {
    let _ = decode_frame_header(data);
    if let Ok(frame) = decode_frame(data, None) {
        let mut c2s = InboundSequencer::new(StreamDirection::ClientToServer);
        let _ = c2s.accept(frame.clone(), |_| [0u8; 32]);
        let mut s2c = InboundSequencer::new(StreamDirection::ServerToClient);
        let _ = s2c.accept(frame, |_| [0u8; 32]);
    }
});
