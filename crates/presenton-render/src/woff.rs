//! WOFF 1.0 to sfnt (W3C WOFF File Format 1.0 §4–5): zlib-compressed tables are inflated
//! and written back with a fresh table directory.

use std::io::Read;

fn be16(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn be32(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

/// Decode a WOFF 1.0 file; `None` when it is malformed.
#[must_use]
pub fn decode_woff1(woff: &[u8]) -> Option<Vec<u8>> {
    if woff.get(..4)? != b"wOFF" {
        return None;
    }
    let flavor = be32(woff, 4)?;
    let num_tables = usize::from(be16(woff, 12)?);
    let mut tables = Vec::with_capacity(num_tables);
    for i in 0..num_tables {
        let e = 44 + i * 20;
        let tag = be32(woff, e)?;
        let offset = be32(woff, e + 4)? as usize;
        let comp = be32(woff, e + 8)? as usize;
        let orig = be32(woff, e + 12)? as usize;
        let checksum = be32(woff, e + 16)?;
        let raw = woff.get(offset..offset + comp)?;
        let data = if comp < orig {
            let mut out = Vec::with_capacity(orig);
            flate2::read::ZlibDecoder::new(raw)
                .read_to_end(&mut out)
                .ok()?;
            if out.len() != orig {
                return None;
            }
            out
        } else {
            raw.to_vec()
        };
        tables.push((tag, checksum, data));
    }
    tables.sort_by_key(|t| t.0);
    let n = u16::try_from(num_tables).ok()?;
    let mut entry_selector = 0u16;
    while (1u32 << (entry_selector + 1)) <= u32::from(n) {
        entry_selector += 1;
    }
    let search_range = (1u16 << entry_selector) * 16;
    let range_shift = n * 16 - search_range;
    let mut out = Vec::new();
    out.extend_from_slice(&flavor.to_be_bytes());
    for v in [n, search_range, entry_selector, range_shift] {
        out.extend_from_slice(&v.to_be_bytes());
    }
    let mut offset = 12 + num_tables * 16;
    let mut body = Vec::new();
    for (tag, checksum, data) in &tables {
        out.extend_from_slice(&tag.to_be_bytes());
        out.extend_from_slice(&checksum.to_be_bytes());
        out.extend_from_slice(&u32::try_from(offset).ok()?.to_be_bytes());
        out.extend_from_slice(&u32::try_from(data.len()).ok()?.to_be_bytes());
        body.extend_from_slice(data);
        while body.len() % 4 != 0 {
            body.push(0);
        }
        offset = 12 + num_tables * 16 + body.len();
    }
    out.extend_from_slice(&body);
    Some(out)
}
