//! Read local recovery operations in the isolated document worker. A malformed
//! or rejected operation is a hard boundary, never a reason to skip ahead.
use maktab_protocol::web::frame::Op;

pub fn replay(mut bytes: &[u8], mut apply: impl FnMut(Op) -> bool) -> usize {
    let mut count = 0;
    while let Some((len, rest)) = bytes.split_first_chunk::<4>() {
        let Some((body, tail)) = rest.split_at_checked(u32::from_le_bytes(*len) as usize) else {
            break;
        };
        let Ok(op) = Op::from_bytes(body) else {
            break;
        };
        if !apply(op) {
            break;
        }
        count += 1;
        bytes = tail;
    }
    tracing::info!(name: "recovery.replay", complete = bytes.is_empty(), "local replay");
    count
}
