//! Pixel ABI v1: immutable premultiplied RGBA8 slabs, single-use tickets and leases.
//!
//! UniFFI carries only a ticket number. The host exchanges it for a [`MkPixelsV1`] through the
//! three C functions at the end of this file. This module and `jni` are the only places in the
//! crate where unsafe code is allowed.

use crate::budget::Permit;
use crate::error::{contain, lock, MobileError};
use maktab_protocol::mobile::{PIXEL_ABI_VERSION, PIXEL_FORMAT_RGBA8_PREMUL_SRGB};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use zeroize::Zeroizing;

/// Bytes of one pixel.
pub const BYTES_PER_PIXEL: usize = 4;

/// Success of every C entry point.
pub const MK_OK: i32 = 0;
/// A null or misaligned pointer, or a descriptor of another ABI version.
pub const MK_BAD_ARGUMENT: i32 = 1;
/// The ticket is unknown, was used already, or belongs to another session.
pub const MK_STALE: i32 = 2;
/// The lease is unknown or was released already.
pub const MK_UNKNOWN_LEASE: i32 = 3;
/// The target bitmap has another size, format or alpha type.
pub const MK_BAD_TARGET: i32 = 4;
/// A defect, contained.
pub const MK_INTERNAL: i32 = 5;

/// `(c * a + 127) / 255` with a wide intermediate.
pub const fn premultiply_channel(channel: u8, alpha: u8) -> u8 {
    ((channel as u32 * alpha as u32 + 127) / 255) as u8
}

/// Convert straight alpha to premultiplied exactly once. A transparent pixel gets no colour.
pub fn premultiply(rgba: &mut [u8]) {
    for pixel in rgba.as_chunks_mut::<BYTES_PER_PIXEL>().0 {
        let alpha = pixel[3];
        if alpha == u8::MAX {
            continue;
        }
        for channel in &mut pixel[..3] {
            *channel = premultiply_channel(*channel, alpha);
        }
    }
}

/// An immutable tile. Its bytes are scrubbed when the last owner drops it, and only then does
/// its permit go back to the governor.
#[derive(Debug)]
pub struct PixelSlab {
    // Declared before the permit: fields drop in this order.
    bytes: Zeroizing<Vec<u8>>,
    width: u32,
    height: u32,
    _permit: Permit,
}

impl PixelSlab {
    /// Seal premultiplied rows without padding.
    pub fn seal(
        bytes: Vec<u8>,
        width: u32,
        height: u32,
        permit: Permit,
    ) -> Result<Arc<Self>, MobileError> {
        let bytes = Zeroizing::new(bytes);
        let expected = byte_len(width, height).ok_or(MobileError::BudgetExceeded)?;
        if bytes.len() != expected || permit.bytes() < expected as u64 {
            return Err(MobileError::Internal);
        }
        Ok(Arc::new(Self {
            bytes,
            width,
            height,
            _permit: permit,
        }))
    }

    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }

    pub const fn stride(&self) -> u32 {
        self.width * BYTES_PER_PIXEL as u32
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Bytes of a tile without padding, or `None` for an empty or absurd size.
pub fn byte_len(width: u32, height: u32) -> Option<usize> {
    if width == 0 || height == 0 {
        return None;
    }
    let row = (width as usize).checked_mul(BYTES_PER_PIXEL)?;
    u32::try_from(row).ok()?;
    row.checked_mul(height as usize)
}

#[derive(Debug, Default)]
struct Registry {
    tickets: HashMap<u64, (u64, Arc<PixelSlab>)>,
    leases: HashMap<u64, Arc<PixelSlab>>,
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(Mutex::default)
}

/// Ticket and lease numbers share one counter from 1 and are never used again.
fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// A number that buys one look at `slab`, only for `session`.
pub(crate) fn issue_ticket(session: u64, slab: Arc<PixelSlab>) -> u64 {
    let ticket = next_id();
    lock(registry()).tickets.insert(ticket, (session, slab));
    ticket
}

/// Exchange a ticket for a lease. The ticket is spent even when nothing else follows.
pub(crate) fn acquire(session: u64, ticket: u64) -> Result<Lease, MobileError> {
    let mut registry = lock(registry());
    // A ticket of another session is not spent by a wrong guess.
    let slab = match registry.tickets.get(&ticket) {
        Some((owner, _)) if *owner == session => registry.tickets.remove(&ticket),
        _ => None,
    };
    let Some((_, slab)) = slab else {
        return Err(MobileError::Stale);
    };
    let id = next_id();
    registry.leases.insert(id, Arc::clone(&slab));
    Ok(Lease { id, slab })
}

/// Give back a ticket nobody will use.
pub(crate) fn discard(session: u64, ticket: u64) -> bool {
    let mut registry = lock(registry());
    let owned = matches!(registry.tickets.get(&ticket), Some((owner, _)) if *owner == session);
    let slab = if owned {
        registry.tickets.remove(&ticket)
    } else {
        None
    };
    drop(registry);
    // Scrubbing a slab takes a moment, so it happens without the lock.
    drop(slab);
    owned
}

/// Close a session: no ticket of it works any more, and its leases stay readable.
pub(crate) fn revoke_session(session: u64) -> usize {
    let mut registry = lock(registry());
    let spent: Vec<u64> = registry
        .tickets
        .iter()
        .filter(|(_, (owner, _))| *owner == session)
        .map(|(ticket, _)| *ticket)
        .collect();
    let slabs: Vec<_> = spent
        .iter()
        .filter_map(|ticket| registry.tickets.remove(ticket))
        .collect();
    drop(registry);
    slabs.len()
}

/// End a lease. A second call for the same number finds nothing.
pub(crate) fn release(lease: u64) -> bool {
    let slab = lock(registry()).leases.remove(&lease);
    slab.is_some()
}

/// An acquired slab. The registry holds it too, until [`release`].
#[derive(Debug)]
pub(crate) struct Lease {
    pub(crate) id: u64,
    pub(crate) slab: Arc<PixelSlab>,
}

/// Leases not released yet, for leak tests.
pub fn outstanding_leases() -> usize {
    lock(registry()).leases.len()
}

/// Tickets neither used nor discarded yet, for leak tests.
pub fn outstanding_tickets() -> usize {
    lock(registry()).tickets.len()
}

/// Copy rows into a target with its own stride and clear what lies between them.
pub fn copy_rows(
    source: &[u8],
    source_stride: usize,
    row_bytes: usize,
    rows: usize,
    target: &mut [u8],
    target_stride: usize,
) -> Result<(), MobileError> {
    let wrong = MobileError::Unsupported;
    if row_bytes == 0 || rows == 0 || source_stride < row_bytes || target_stride < row_bytes {
        return Err(wrong);
    }
    let needed = |stride: usize| (rows - 1).checked_mul(stride)?.checked_add(row_bytes);
    if needed(source_stride).is_none_or(|bytes| source.len() < bytes)
        || needed(target_stride).is_none_or(|bytes| target.len() < bytes)
    {
        return Err(wrong);
    }
    let to = target.chunks_mut(target_stride).take(rows);
    for (from, to) in source.chunks(source_stride).zip(to) {
        let (visible, padding) = to.split_at_mut(row_bytes);
        visible.copy_from_slice(&from[..row_bytes]);
        padding.fill(0);
    }
    Ok(())
}

/// The descriptor of a leased tile. Must match `include/mk_pixels.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct MkPixelsV1 {
    /// In: [`PIXEL_ABI_VERSION`]. A host compiled against another version is refused.
    pub version: u32,
    /// In: `sizeof(MkPixelsV1)` as the host sees it.
    pub struct_size: u32,
    pub width: u32,
    pub height: u32,
    pub stride_bytes: u32,
    pub format: u32,
    pub byte_len: u64,
    pub lease_id: u64,
    pub data: *const u8,
}

impl MkPixelsV1 {
    pub const SIZE: u32 = size_of::<Self>() as u32;

    /// What a host passes to [`mk_acquire_v1`], and what it gets back after a failure.
    pub const fn empty() -> Self {
        Self {
            version: PIXEL_ABI_VERSION,
            struct_size: Self::SIZE,
            width: 0,
            height: 0,
            stride_bytes: 0,
            format: 0,
            byte_len: 0,
            lease_id: 0,
            data: std::ptr::null(),
        }
    }
}

/// Exchange a ticket for pixels that stay valid until [`mk_release_v1`].
///
/// # Safety
///
/// `out` is null, or points to a writable, initialised `MkPixelsV1` that nothing else uses
/// during the call.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "C" fn mk_acquire_v1(session: u64, ticket: u64, out: *mut MkPixelsV1) -> i32 {
    contain("mk_acquire_v1", || {
        if out.is_null() || !out.is_aligned() {
            return MK_BAD_ARGUMENT;
        }
        // SAFETY: `out` is not null and aligned (checked above). The caller promises that it
        // points to an initialised, writable descriptor that is not used elsewhere during
        // this call. Every field is a plain integer or a raw pointer, so any bytes are valid.
        let out = unsafe { &mut *out };
        let known = out.version == PIXEL_ABI_VERSION && out.struct_size == MkPixelsV1::SIZE;
        *out = MkPixelsV1::empty();
        if !known {
            // The ticket is not spent: the host must refuse to start, not lose a tile.
            return MK_BAD_ARGUMENT;
        }
        match acquire(session, ticket) {
            Ok(Lease { id, slab }) => {
                out.width = slab.width();
                out.height = slab.height();
                out.stride_bytes = slab.stride();
                out.format = PIXEL_FORMAT_RGBA8_PREMUL_SRGB;
                out.byte_len = slab.bytes().len() as u64;
                out.lease_id = id;
                // The registry keeps an `Arc` to the slab until the lease is released, and a
                // slab never changes or moves its bytes, so this pointer stays readable.
                out.data = slab.bytes().as_ptr();
                MK_OK
            }
            Err(_) => MK_STALE,
        }
    })
    .unwrap_or(MK_INTERNAL)
}

/// Give back a ticket that will not be used.
#[allow(unsafe_code)] // Only for the exported name. The body is safe.
#[no_mangle]
pub extern "C" fn mk_discard_v1(session: u64, ticket: u64) -> i32 {
    contain("mk_discard_v1", || {
        if discard(session, ticket) {
            MK_OK
        } else {
            MK_STALE
        }
    })
    .unwrap_or(MK_INTERNAL)
}

/// End a lease, from any thread. The pixels must not be read afterwards.
#[allow(unsafe_code)] // Only for the exported name. The body is safe.
#[no_mangle]
pub extern "C" fn mk_release_v1(lease_id: u64) -> i32 {
    contain("mk_release_v1", || {
        if release(lease_id) {
            MK_OK
        } else {
            MK_UNKNOWN_LEASE
        }
    })
    .unwrap_or(MK_INTERNAL)
}
