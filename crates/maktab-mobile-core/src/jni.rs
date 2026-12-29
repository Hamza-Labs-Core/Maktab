//! Android: copy a tile straight into a locked `Bitmap`, without a Java array in between.
//!
//! The JNI entry point exists on Android only. The row copy itself is
//! [`crate::pixels::copy_rows`], which is tested on every host.

use crate::error::{contain, MobileError};
use crate::pixels::{
    acquire, copy_rows, release, BYTES_PER_PIXEL, MK_BAD_ARGUMENT, MK_BAD_TARGET, MK_INTERNAL,
    MK_OK, MK_STALE,
};
use std::ffi::c_void;

/// `ANDROID_BITMAP_RESULT_SUCCESS`.
const BITMAP_SUCCESS: i32 = 0;
/// `ANDROID_BITMAP_FORMAT_RGBA_8888`.
const BITMAP_RGBA_8888: i32 = 1;
/// `ANDROID_BITMAP_FLAGS_ALPHA_MASK`.
const BITMAP_ALPHA_MASK: u32 = 0x3;
/// `ANDROID_BITMAP_FLAGS_ALPHA_PREMUL`.
const BITMAP_ALPHA_PREMUL: u32 = 0;
/// `ANDROID_BITMAP_FLAGS_IS_HARDWARE`.
const BITMAP_IS_HARDWARE: u32 = 1 << 31;

/// `AndroidBitmapInfo` of `android/bitmap.h`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct AndroidBitmapInfo {
    width: u32,
    height: u32,
    stride: u32,
    format: i32,
    flags: u32,
}

#[link(name = "jnigraphics")]
#[allow(unsafe_code)]
extern "C" {
    fn AndroidBitmap_getInfo(
        env: *mut c_void,
        bitmap: *mut c_void,
        info: *mut AndroidBitmapInfo,
    ) -> i32;
    fn AndroidBitmap_lockPixels(
        env: *mut c_void,
        bitmap: *mut c_void,
        pixels: *mut *mut c_void,
    ) -> i32;
    fn AndroidBitmap_unlockPixels(env: *mut c_void, bitmap: *mut c_void) -> i32;
}

/// Releases the lease on every way out of the copy.
struct LeaseGuard(u64);

impl Drop for LeaseGuard {
    fn drop(&mut self) {
        release(self.0);
    }
}

/// Unlocks the bitmap on every way out after a successful lock.
struct LockGuard {
    env: *mut c_void,
    bitmap: *mut c_void,
}

impl Drop for LockGuard {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // SAFETY: made only after `AndroidBitmap_lockPixels` succeeded for this very pair, on
        // this thread and within the same JNI call, so both references are still valid.
        unsafe {
            AndroidBitmap_unlockPixels(self.env, self.bitmap);
        }
    }
}

/// `NativePixelBridge.nativeCopyTile(session, ticket, bitmap)`.
///
/// # Safety
///
/// Called by the Java VM only, which passes a valid `JNIEnv` of this thread and local
/// references that live until the call returns.
#[allow(unsafe_code)]
#[no_mangle]
pub unsafe extern "system" fn Java_dev_hamzalabs_maktab_core_NativePixelBridge_nativeCopyTile(
    env: *mut c_void,
    _receiver: *mut c_void,
    session: i64,
    ticket: i64,
    bitmap: *mut c_void,
) -> i32 {
    contain("native_copy_tile", || {
        let (Ok(session), Ok(ticket)) = (u64::try_from(session), u64::try_from(ticket)) else {
            return MK_BAD_ARGUMENT;
        };
        if env.is_null() || bitmap.is_null() {
            return MK_BAD_ARGUMENT;
        }
        // Spend the ticket first: a refused bitmap must not leave a tile waiting for ever.
        let Ok(lease) = acquire(session, ticket) else {
            return MK_STALE;
        };
        let _lease = LeaseGuard(lease.id);
        let mut info = AndroidBitmapInfo::default();
        // SAFETY: `env` and `bitmap` are not null and come from the VM for this call. `info`
        // is a live local with the layout of `AndroidBitmapInfo`.
        let known = unsafe { AndroidBitmap_getInfo(env, bitmap, &mut info) };
        let row_bytes = lease.slab.stride() as usize;
        let rows = lease.slab.height() as usize;
        let fits = known == BITMAP_SUCCESS
            && info.format == BITMAP_RGBA_8888
            && info.flags & BITMAP_IS_HARDWARE == 0
            && info.flags & BITMAP_ALPHA_MASK == BITMAP_ALPHA_PREMUL
            && info.width == lease.slab.width()
            && info.height == lease.slab.height()
            && info.stride as usize >= row_bytes
            && info.stride as usize % BYTES_PER_PIXEL == 0;
        let Some(length) = (info.stride as usize).checked_mul(rows).filter(|_| fits) else {
            return MK_BAD_TARGET;
        };
        let mut pixels: *mut c_void = std::ptr::null_mut();
        // SAFETY: as above. `pixels` is a live local that receives the address.
        let locked = unsafe { AndroidBitmap_lockPixels(env, bitmap, &mut pixels) };
        if locked != BITMAP_SUCCESS {
            return MK_BAD_TARGET;
        }
        let _lock = LockGuard { env, bitmap };
        if pixels.is_null() {
            return MK_BAD_TARGET;
        }
        // SAFETY: the bitmap is locked until `_lock` drops, so the system neither moves nor
        // reads it. Its buffer has `stride * height` bytes, height was compared with ours,
        // and bytes have no alignment. The Kotlin caller owns the bitmap alone while the
        // copy runs, so this is the only reference to the buffer.
        let target = unsafe { std::slice::from_raw_parts_mut(pixels.cast::<u8>(), length) };
        let copied = copy_rows(
            lease.slab.bytes(),
            row_bytes,
            row_bytes,
            rows,
            target,
            info.stride as usize,
        );
        match copied {
            Ok(()) => MK_OK,
            Err(MobileError::Unsupported) => MK_BAD_TARGET,
            Err(_) => MK_INTERNAL,
        }
    })
    .unwrap_or(MK_INTERNAL)
}
