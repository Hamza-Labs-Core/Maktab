// Pixel ABI v1 of maktab-mobile-core. Must match `src/pixels.rs`.
#ifndef MK_PIXELS_H
#define MK_PIXELS_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

#define MK_PIXELS_VERSION 1u
#define MK_FORMAT_RGBA8_PREMUL_SRGB 1u

#define MK_OK 0
#define MK_BAD_ARGUMENT 1
#define MK_STALE 2
#define MK_UNKNOWN_LEASE 3
#define MK_BAD_TARGET 4
#define MK_INTERNAL 5

// Set `version` and `struct_size` before `mk_acquire_v1`. All other fields are results.
typedef struct {
    uint32_t version;
    uint32_t struct_size;
    uint32_t width;
    uint32_t height;
    uint32_t stride_bytes;
    uint32_t format;
    uint64_t byte_len;
    uint64_t lease_id;
    const uint8_t *data;
} MkPixelsV1;

// Exchange a single-use ticket for pixels that stay readable until `mk_release_v1`.
int32_t mk_acquire_v1(uint64_t session, uint64_t ticket, MkPixelsV1 *out);
// Give back a ticket that will not be used.
int32_t mk_discard_v1(uint64_t session, uint64_t ticket);
// End a lease, from any thread.
int32_t mk_release_v1(uint64_t lease_id);

#ifdef __cplusplus
}
#endif

#endif
