//! Minimal strict ZIP reader (stored and deflate) and a writer that records nothing but
//! names and bytes: no timestamps, comments or extra fields.

use super::{invalid, refuse};
use crate::drive::DriveError;
use maktab_protocol::drive::TemplateRefusal;

fn too_large() -> DriveError {
    refuse(TemplateRefusal::TooLarge)
}

const ZIP_LOCAL_SIG: &[u8; 4] = b"PK\x03\x04";
const ZIP_CENTRAL_SIG: &[u8; 4] = b"PK\x01\x02";
const ZIP_EOCD_SIG: &[u8; 4] = b"PK\x05\x06";
const MAX_ZIP_ENTRIES: usize = 512;
const MAX_ZIP_ENTRY_BYTES: usize = 16 * 1024 * 1024;
const MAX_ZIP_TOTAL_BYTES: usize = 32 * 1024 * 1024;

pub(super) struct ZipEntry {
    pub name: String,
    pub data: Vec<u8>,
}

fn read_u16_le(bytes: &[u8], off: usize) -> Result<u16, DriveError> {
    let slice = bytes.get(off..off + 2).ok_or_else(invalid)?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Result<u32, DriveError> {
    let slice = bytes.get(off..off + 4).ok_or_else(invalid)?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

pub(super) fn parse_zip_strict(raw: &[u8]) -> Result<Vec<ZipEntry>, DriveError> {
    if raw.len() < 22 {
        return Err(invalid());
    }
    // Locate EOCD scanning backwards within max ZIP comment window (65535 + 22).
    let search_start = raw.len().saturating_sub(65_557);
    let eocd_off = (search_start..=raw.len() - 22)
        .rev()
        .find(|&i| &raw[i..i + 4] == ZIP_EOCD_SIG)
        .ok_or_else(invalid)?;

    let total_entries = usize::from(read_u16_le(raw, eocd_off + 10)?);
    if total_entries == 0 {
        return Err(invalid());
    }
    if total_entries > MAX_ZIP_ENTRIES {
        return Err(too_large());
    }
    let cd_size = usize::try_from(read_u32_le(raw, eocd_off + 12)?).map_err(|_| invalid())?;
    let cd_offset = usize::try_from(read_u32_le(raw, eocd_off + 16)?).map_err(|_| invalid())?;
    let cd_end = cd_offset.checked_add(cd_size).ok_or_else(invalid)?;
    if cd_end > eocd_off {
        return Err(invalid());
    }

    let mut pos = cd_offset;
    let mut entries = Vec::with_capacity(total_entries);
    let mut total_uncompressed = 0usize;

    for _ in 0..total_entries {
        if raw.get(pos..pos + 4) != Some(ZIP_CENTRAL_SIG) {
            return Err(invalid());
        }
        let method = read_u16_le(raw, pos + 10)?;
        let expected_crc = read_u32_le(raw, pos + 16)?;
        let comp_size = usize::try_from(read_u32_le(raw, pos + 20)?).map_err(|_| invalid())?;
        let uncomp_size = usize::try_from(read_u32_le(raw, pos + 24)?).map_err(|_| invalid())?;
        let name_len = usize::from(read_u16_le(raw, pos + 28)?);
        let extra_len = usize::from(read_u16_le(raw, pos + 30)?);
        let comment_len = usize::from(read_u16_le(raw, pos + 32)?);
        let local_off = usize::try_from(read_u32_le(raw, pos + 42)?).map_err(|_| invalid())?;

        if uncomp_size > MAX_ZIP_ENTRY_BYTES {
            return Err(too_large());
        }
        total_uncompressed = total_uncompressed
            .checked_add(uncomp_size)
            .ok_or_else(invalid)?;
        if total_uncompressed > MAX_ZIP_TOTAL_BYTES {
            return Err(too_large());
        }

        let name_bytes = raw.get(pos + 46..pos + 46 + name_len).ok_or_else(invalid)?;
        let name = std::str::from_utf8(name_bytes)
            .map_err(|_| invalid())?
            .to_owned();
        pos = pos
            .checked_add(46 + name_len + extra_len + comment_len)
            .ok_or_else(invalid)?;

        // Verify local file header.
        if raw.get(local_off..local_off + 4) != Some(ZIP_LOCAL_SIG) {
            return Err(invalid());
        }
        let l_name_len = usize::from(read_u16_le(raw, local_off + 26)?);
        let l_extra_len = usize::from(read_u16_le(raw, local_off + 28)?);
        let data_off = local_off
            .checked_add(30 + l_name_len + l_extra_len)
            .ok_or_else(invalid)?;
        let comp_bytes = raw
            .get(data_off..data_off + comp_size)
            .ok_or_else(invalid)?;

        let data = match method {
            0 => comp_bytes.to_vec(),
            8 => {
                miniz_oxide::inflate::decompress_to_vec_with_limit(comp_bytes, MAX_ZIP_ENTRY_BYTES)
                    .map_err(|_| invalid())?
            }
            _ => return Err(invalid()),
        };
        if data.len() != uncomp_size || crc32_ieee(&data) != expected_crc {
            return Err(invalid());
        }
        entries.push(ZipEntry { name, data });
    }

    Ok(entries)
}

pub(super) fn write_zip_stored(entries: &[ZipEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for entry in entries {
        let local_off = out.len() as u32;
        let name_bytes = entry.name.as_bytes();
        let crc = crc32_ieee(&entry.data);
        let size = entry.data.len() as u32;

        // Local file header (method = 0 stored, zeroed timestamps/metadata).
        out.extend_from_slice(ZIP_LOCAL_SIG);
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(&entry.data);

        // Central directory header.
        central.extend_from_slice(ZIP_CENTRAL_SIG);
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&local_off.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);

    out.extend_from_slice(ZIP_EOCD_SIG);
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}
