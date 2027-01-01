//! Pure-Rust bounded offline ZIP archive reader and writer for OOXML & Diagram packages.
//!
//! Enforces strict decompression, entry count, expansion-ratio, path-traversal, and duplicate
//! entry budgets so malicious archives can never cause unbounded allocation or path escape.

use crate::preservation::inventory::SandboxBudgets;
use flate2::read::DeflateDecoder;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use maktab_protocol::collab::{CollabError, CorruptInputCode, SourceSpan};
use std::collections::BTreeMap;
use std::io::{Read, Write};

const LOCAL_FILE_HEADER_SIG: u32 = 0x0403_4b50;
const CENTRAL_DIR_HEADER_SIG: u32 = 0x0201_4b50;
const EOCD_SIG: u32 = 0x0605_4b50;
const METHOD_STORED: u16 = 0;
const METHOD_DEFLATED: u16 = 8;

/// Decoded ZIP archive entry with its original local-entry byte span in the source stream.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ZipEntry {
    pub name: String,
    pub bytes: Vec<u8>,
    pub span: SourceSpan,
}

/// Parse a ZIP archive within strict offline sandbox budgets and return entries keyed by path.
pub fn read_zip_archive(
    archive: &[u8],
    budgets: SandboxBudgets,
) -> Result<BTreeMap<String, Vec<u8>>, CollabError> {
    let entries = read_zip_entries(archive, budgets)?;
    Ok(entries.into_iter().map(|e| (e.name, e.bytes)).collect())
}

/// Parse a ZIP archive and preserve exact source byte spans per entry.
pub fn read_zip_entries(
    archive: &[u8],
    budgets: SandboxBudgets,
) -> Result<Vec<ZipEntry>, CollabError> {
    if archive.is_empty() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::EmptyPayload,
        });
    }
    if archive.len() > budgets.max_archive_bytes {
        return Err(CollabError::BudgetExceeded);
    }

    let eocd_pos = find_eocd(archive).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidArchive,
    })?;
    let total_entries = usize::from(read_u16(archive, eocd_pos + 10)?);
    let cd_size = read_u32(archive, eocd_pos + 12)? as usize;
    let cd_offset = read_u32(archive, eocd_pos + 16)? as usize;

    if total_entries > budgets.max_entries {
        return Err(CollabError::BudgetExceeded);
    }
    let cd_end = cd_offset
        .checked_add(cd_size)
        .ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidArchive,
        })?;
    if cd_end > eocd_pos {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidArchive,
        });
    }
    // Every ZIP central directory header is at least 46 bytes; reject impossible entry counts
    // before pre-allocating.
    let max_possible_entries = cd_size / 46;
    if total_entries > max_possible_entries {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidArchive,
        });
    }

    let mut entries = Vec::with_capacity(total_entries.min(256));
    let mut seen_names = std::collections::BTreeSet::new();
    let mut total_uncompressed = 0usize;
    let mut cursor = cd_offset;

    for _ in 0..total_entries {
        let header_end = cursor.checked_add(46).ok_or(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidArchive,
        })?;
        if header_end > cd_end || read_u32(archive, cursor)? != CENTRAL_DIR_HEADER_SIG {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            });
        }
        // The bytes of an encrypted entry are not its content.
        if read_u16(archive, cursor + 8)? & 1 != 0 {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            });
        }
        let method = read_u16(archive, cursor + 10)?;
        let expected_crc = read_u32(archive, cursor + 16)?;
        let comp_size = read_u32(archive, cursor + 20)? as usize;
        let uncomp_size = read_u32(archive, cursor + 24)? as usize;
        let name_len = usize::from(read_u16(archive, cursor + 28)?);
        let extra_len = usize::from(read_u16(archive, cursor + 30)?);
        let comment_len = usize::from(read_u16(archive, cursor + 32)?);
        let local_offset = read_u32(archive, cursor + 42)? as usize;

        let name_start = header_end;
        let name_end = name_start
            .checked_add(name_len)
            .ok_or(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            })?;
        let next_cursor = name_end
            .checked_add(extra_len)
            .and_then(|v| v.checked_add(comment_len))
            .ok_or(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            })?;
        if next_cursor > cd_end {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            });
        }

        let name = core::str::from_utf8(&archive[name_start..name_end])
            .map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            })?
            .to_owned();
        validate_entry_name(&name)?;
        if !seen_names.insert(name.clone()) {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            });
        }

        if uncomp_size > budgets.max_entry_uncompressed_bytes {
            return Err(CollabError::BudgetExceeded);
        }
        total_uncompressed = total_uncompressed
            .checked_add(uncomp_size)
            .ok_or(CollabError::BudgetExceeded)?;
        if total_uncompressed > budgets.max_uncompressed_bytes {
            return Err(CollabError::BudgetExceeded);
        }

        // Parse local file header with checked arithmetic and verify local/central name match.
        let local_hdr_end = local_offset
            .checked_add(30)
            .ok_or(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            })?;
        if local_hdr_end > cd_offset || read_u32(archive, local_offset)? != LOCAL_FILE_HEADER_SIG {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            });
        }
        let local_name_len = usize::from(read_u16(archive, local_offset + 26)?);
        let local_extra_len = usize::from(read_u16(archive, local_offset + 28)?);
        let local_name_end =
            local_hdr_end
                .checked_add(local_name_len)
                .ok_or(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidArchive,
                })?;
        let data_start =
            local_name_end
                .checked_add(local_extra_len)
                .ok_or(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidArchive,
                })?;
        if data_start > cd_offset || &archive[local_hdr_end..local_name_end] != name.as_bytes() {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            });
        }
        let data_end = data_start
            .checked_add(comp_size)
            .ok_or(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            })?;
        if data_end > cd_offset {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            });
        }
        let compressed = &archive[data_start..data_end];

        let bytes = match method {
            METHOD_STORED => {
                if comp_size != uncomp_size {
                    return Err(CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidArchive,
                    });
                }
                compressed.to_vec()
            }
            METHOD_DEFLATED => {
                let cap = budgets.max_entry_uncompressed_bytes;
                let mut decoder = DeflateDecoder::new(compressed).take((cap + 1) as u64);
                // Cap initial pre-allocation so a tiny corrupt deflate stream declaring a
                // multi-megabyte `uncomp_size` grows incrementally instead of reserving `cap`.
                let mut decoded = Vec::with_capacity(uncomp_size.min(cap).min(64 * 1024));
                decoder
                    .read_to_end(&mut decoded)
                    .map_err(|_| CollabError::CorruptInput {
                        code: CorruptInputCode::InvalidArchive,
                    })?;
                if decoded.len() > cap || decoded.len() != uncomp_size {
                    return Err(CollabError::BudgetExceeded);
                }
                let denom = comp_size.max(1);
                if decoded.len() / denom > budgets.max_expansion_ratio && decoded.len() > 4096 {
                    return Err(CollabError::BudgetExceeded);
                }
                decoded
            }
            _ => {
                return Err(CollabError::CorruptInput {
                    code: CorruptInputCode::InvalidArchive,
                });
            }
        };

        if crc32_ieee(&bytes) != expected_crc {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::DigestMismatch,
            });
        }

        entries.push(ZipEntry {
            name,
            bytes,
            span: SourceSpan {
                offset: local_offset as u64,
                len: (data_end - local_offset) as u64,
            },
        });
        cursor = next_cursor;
    }

    Ok(entries)
}

/// Build a deterministic ZIP archive (DEFLATE for entries > 64 bytes, STORED otherwise).
pub fn build_zip_archive(entries: &[(&str, &[u8])]) -> Result<Vec<u8>, CollabError> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    let mut seen = std::collections::BTreeSet::new();

    for &(name, data) in entries {
        validate_entry_name(name)?;
        if !seen.insert(name) {
            return Err(CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            });
        }
        let local_offset = out.len() as u32;
        let crc = crc32_ieee(data);
        let (method, payload) = if data.len() > 64 {
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            })?;
            let compressed = enc.finish().map_err(|_| CollabError::CorruptInput {
                code: CorruptInputCode::InvalidArchive,
            })?;
            if compressed.len() < data.len() {
                (METHOD_DEFLATED, compressed)
            } else {
                (METHOD_STORED, data.to_vec())
            }
        } else {
            (METHOD_STORED, data.to_vec())
        };

        let name_bytes = name.as_bytes();
        // Local file header.
        out.extend_from_slice(&LOCAL_FILE_HEADER_SIG.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&method.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&payload);

        // Central directory header.
        central.extend_from_slice(&CENTRAL_DIR_HEADER_SIG.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&method.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        central.extend_from_slice(&(data.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory.
    out.extend_from_slice(&EOCD_SIG.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());

    Ok(out)
}

fn validate_entry_name(name: &str) -> Result<(), CollabError> {
    if name.is_empty()
        || name.len() > 512
        || name.starts_with('/')
        || name.contains('\\')
        || name.contains('\0')
        || name.split('/').any(|seg| seg == "..")
    {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidArchive,
        });
    }
    Ok(())
}

fn find_eocd(archive: &[u8]) -> Option<usize> {
    if archive.len() < 22 {
        return None;
    }
    let min_pos = archive.len().saturating_sub(22 + 65_535);
    let mut pos = archive.len() - 22;
    loop {
        if archive[pos..pos + 4] == EOCD_SIG.to_le_bytes() {
            let comment_len =
                usize::from(u16::from_le_bytes([archive[pos + 20], archive[pos + 21]]));
            if pos + 22 + comment_len == archive.len() {
                return Some(pos);
            }
        }
        if pos == min_pos {
            return None;
        }
        pos -= 1;
    }
}

fn read_u16(buf: &[u8], offset: usize) -> Result<u16, CollabError> {
    let end = offset.checked_add(2).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidArchive,
    })?;
    if end > buf.len() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidArchive,
        });
    }
    Ok(u16::from_le_bytes([buf[offset], buf[offset + 1]]))
}

fn read_u32(buf: &[u8], offset: usize) -> Result<u32, CollabError> {
    let end = offset.checked_add(4).ok_or(CollabError::CorruptInput {
        code: CorruptInputCode::InvalidArchive,
    })?;
    if end > buf.len() {
        return Err(CollabError::CorruptInput {
            code: CorruptInputCode::InvalidArchive,
        });
    }
    Ok(u32::from_le_bytes([
        buf[offset],
        buf[offset + 1],
        buf[offset + 2],
        buf[offset + 3],
    ]))
}

/// Standard IEEE 802.3 CRC-32 used by ZIP archives.
pub fn crc32_ieee(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}
