//! pdf.js' predefined CMaps (`createBuiltInCMap` + `BinaryCMapReader`).
//!
//! The 168 Adobe CMaps pdf.js ships as packed `.bcmap` files are embedded as
//! one LZMA blob (`data/bcmaps.lzma`, built by
//! `tools/documents/pack_bcmaps.py`; licence in `data/bcmaps.LICENSE`). The
//! blob is only unpacked the first time a PDF names a predefined CMap other
//! than `Identity-H/V`, or needs a CJK `*-UCS2` map.

use std::sync::OnceLock;

use super::pdf_font::{CMap, CVal};
use super::pdf_tables as t;

static PACKED: &[u8] = include_bytes!("data/bcmaps.lzma");

fn unpacked() -> Option<&'static [u8]> {
    static DATA: OnceLock<Option<Vec<u8>>> = OnceLock::new();
    DATA.get_or_init(|| {
        let mut out = Vec::new();
        lzma_rs::lzma_decompress(&mut std::io::Cursor::new(PACKED), &mut out).ok()?;
        Some(out)
    })
    .as_deref()
}

/// The packed `.bcmap` bytes of a predefined CMap.
fn bcmap(name: &str) -> Option<&'static [u8]> {
    let d = unpacked()?;
    let count = usize::from(u16::from_be_bytes([*d.first()?, *d.get(1)?]));
    let mut pos = 2;
    let mut data_pos = 0usize;
    let mut found = None;
    for _ in 0..count {
        let len = usize::from(*d.get(pos)?);
        let entry = d.get(pos + 1..pos + 1 + len)?;
        let size = d.get(pos + 1 + len..pos + 5 + len)?;
        let size = u32::from_be_bytes([size[0], size[1], size[2], size[3]]) as usize;
        if entry == name.as_bytes() {
            found = Some((data_pos, size));
        }
        data_pos += size;
        pos += 5 + len;
    }
    let (start, size) = found?;
    d.get(pos + start..pos + start + size)
}

/// `createBuiltInCMap`: `None` where pdf.js throws (an unknown name).
pub(super) fn builtin_cmap(name: &str) -> Option<CMap> {
    if name == "Identity-H" || name == "Identity-V" {
        return Some(CMap::identity(name == "Identity-V"));
    }
    if t::BUILT_IN_CMAPS.binary_search(&name).is_err() {
        return None;
    }
    let mut cmap = CMap { builtin: true, ..CMap::default() };
    let use_cmap = read_bcmap(bcmap(name)?, &mut cmap)?;
    match use_cmap {
        Some(u) => extend_cmap(cmap, &u),
        None => Some(cmap),
    }
}

/// `extendCMap`: codespace ranges (when the CMap has none) and every
/// mapping the CMap does not define itself come from `usecmap`.
pub(super) fn extend_cmap(mut cmap: CMap, use_cmap: &str) -> Option<CMap> {
    let base = builtin_cmap(use_cmap)?;
    if cmap.ranges.iter().all(Vec::is_empty) {
        cmap.ranges.clone_from(&base.ranges);
    }
    if base.identity {
        for code in 0..=0xffff {
            cmap.map.entry(code).or_insert(CVal::Cid(code));
        }
    } else {
        for (k, v) in base.map {
            cmap.map.entry(k).or_insert(v);
        }
    }
    Some(cmap)
}

const MAX_NUM_SIZE: usize = 16;

struct Stream<'a> {
    d: &'a [u8],
    p: usize,
}

impl Stream<'_> {
    fn byte(&mut self) -> Option<u8> {
        let b = *self.d.get(self.p)?;
        self.p += 1;
        Some(b)
    }

    fn number(&mut self) -> Option<u32> {
        let mut n: u32 = 0;
        loop {
            let b = self.byte()?;
            n = n.wrapping_shl(7) | u32::from(b & 0x7f);
            if b & 0x80 == 0 {
                return Some(n);
            }
        }
    }

    fn signed(&mut self) -> Option<i64> {
        let n = self.number()?;
        Some(if n & 1 == 1 { !i64::from(n >> 1) } else { i64::from(n >> 1) })
    }

    fn hex(&mut self, num: &mut [u8], size: usize) -> Option<()> {
        num[..=size].copy_from_slice(self.d.get(self.p..=self.p + size)?);
        self.p += size + 1;
        Some(())
    }

    fn hex_number(&mut self, num: &mut [u8], size: usize) -> Option<()> {
        let mut stack = Vec::with_capacity(4);
        loop {
            let b = self.byte()?;
            stack.push(b & 0x7f);
            if b & 0x80 == 0 {
                break;
            }
        }
        let (mut buffer, mut bits) = (0u32, 0i32);
        for i in (0..=size).rev() {
            while bits < 8 && let Some(v) = stack.pop() {
                buffer |= u32::from(v) << bits;
                bits += 7;
            }
            num[i] = (buffer & 0xff) as u8;
            buffer >>= 8;
            bits -= 8;
        }
        Some(())
    }

    fn hex_signed(&mut self, num: &mut [u8], size: usize) -> Option<()> {
        self.hex_number(num, size)?;
        let sign = if num[size] & 1 == 1 { 0xff } else { 0 };
        let mut c: u32 = 0;
        for v in num.iter_mut().take(size + 1) {
            c = ((c & 1) << 8) | u32::from(*v);
            *v = u8::try_from((c >> 1) & 0xff).unwrap_or(0) ^ sign;
        }
        Some(())
    }

    fn string(&mut self) -> Option<String> {
        let len = self.number()?;
        (0..len).map(|_| self.number().map(|c| char::from_u32(c).unwrap_or('\u{fffd}'))).collect()
    }
}

fn hex_to_int(a: &[u8], size: usize) -> u32 {
    a[..=size].iter().fold(0u32, |n, &b| n.wrapping_shl(8) | u32::from(b))
}

fn add_hex(a: &mut [u8], b: &[u8], size: usize) {
    let mut c: u32 = 0;
    for i in (0..=size).rev() {
        c += u32::from(a[i]) + u32::from(b[i]);
        a[i] = (c & 0xff) as u8;
        c >>= 8;
    }
}

fn inc_hex(a: &mut [u8], size: usize) {
    let mut c: u32 = 1;
    for i in (0..=size).rev() {
        if c == 0 {
            break;
        }
        c += u32::from(a[i]);
        a[i] = (c & 0xff) as u8;
        c >>= 8;
    }
}

fn add_range(cmap: &mut CMap, n: usize, lo: u32, hi: u32) {
    if let Some(r) = cmap.ranges.get_mut(n) {
        r.push((lo, hi));
    }
}

fn map_cid_range(cmap: &mut CMap, mut lo: u32, hi: u32, mut dst: u32) {
    while lo <= hi {
        cmap.map.insert(lo, CVal::Cid(dst));
        lo += 1;
        dst = dst.wrapping_add(1);
    }
}

/// `CMap.mapBfRange` with a byte-string destination.
fn map_bf_range(cmap: &mut CMap, mut lo: u32, hi: u32, mut dst: Vec<u8>) {
    let last = dst.len() - 1;
    while lo <= hi {
        cmap.map.insert(lo, CVal::Str(dst.clone()));
        lo += 1;
        if dst[last] == 0xff {
            if last >= 1 {
                dst[last - 1] = dst[last - 1].wrapping_add(1);
            }
            dst[last] = 0;
        } else {
            dst[last] += 1;
        }
    }
}

/// `BinaryCMapReader.process`; returns the `usecmap` name, `None` on malformed data.
#[allow(clippy::too_many_lines, clippy::option_option)]
fn read_bcmap(data: &[u8], cmap: &mut CMap) -> Option<Option<String>> {
    let mut s = Stream { d: data, p: 0 };
    let header = s.byte()?;
    cmap.vertical = header & 1 == 1;
    let mut use_cmap = None;
    let (mut start, mut end, mut chr, mut code_bytes, mut tmp) = ([0u8; MAX_NUM_SIZE], [0u8; MAX_NUM_SIZE], [0u8; MAX_NUM_SIZE], [0u8; MAX_NUM_SIZE], [0u8; MAX_NUM_SIZE]);
    while let Some(b) = s.byte() {
        let kind = b >> 5;
        if kind == 7 {
            match b & 0x1f {
                0 => {
                    s.string()?;
                }
                1 => use_cmap = Some(s.string()?),
                _ => {}
            }
            continue;
        }
        let sequence = b & 0x10 != 0;
        let size = usize::from(b & 15);
        let ucs2 = 1;
        let count = s.number()?;
        match kind {
            0 => {
                s.hex(&mut start, size)?;
                s.hex_number(&mut end, size)?;
                add_hex(&mut end, &start, size);
                add_range(cmap, size, hex_to_int(&start, size), hex_to_int(&end, size));
                for _ in 1..count {
                    inc_hex(&mut end, size);
                    s.hex_number(&mut start, size)?;
                    add_hex(&mut start, &end, size);
                    s.hex_number(&mut end, size)?;
                    add_hex(&mut end, &start, size);
                    add_range(cmap, size, hex_to_int(&start, size), hex_to_int(&end, size));
                }
            }
            1 => {
                s.hex(&mut start, size)?;
                s.hex_number(&mut end, size)?;
                add_hex(&mut end, &start, size);
                s.number()?;
                for _ in 1..count {
                    inc_hex(&mut end, size);
                    s.hex_number(&mut start, size)?;
                    add_hex(&mut start, &end, size);
                    s.hex_number(&mut end, size)?;
                    add_hex(&mut end, &start, size);
                    s.number()?;
                }
            }
            2 => {
                s.hex(&mut chr, size)?;
                let mut code = i64::from(s.number()?);
                cmap.map.insert(hex_to_int(&chr, size), CVal::Cid(u32::try_from(code).ok()?));
                for _ in 1..count {
                    inc_hex(&mut chr, size);
                    if !sequence {
                        s.hex_number(&mut tmp, size)?;
                        add_hex(&mut chr, &tmp, size);
                    }
                    code = s.signed()? + code + 1;
                    cmap.map.insert(hex_to_int(&chr, size), CVal::Cid(u32::try_from(code).ok()?));
                }
            }
            3 => {
                s.hex(&mut start, size)?;
                s.hex_number(&mut end, size)?;
                add_hex(&mut end, &start, size);
                let code = s.number()?;
                map_cid_range(cmap, hex_to_int(&start, size), hex_to_int(&end, size), code);
                for _ in 1..count {
                    inc_hex(&mut end, size);
                    if sequence {
                        start = end;
                    } else {
                        s.hex_number(&mut start, size)?;
                        add_hex(&mut start, &end, size);
                    }
                    s.hex_number(&mut end, size)?;
                    add_hex(&mut end, &start, size);
                    let code = s.number()?;
                    map_cid_range(cmap, hex_to_int(&start, size), hex_to_int(&end, size), code);
                }
            }
            4 => {
                s.hex(&mut chr, ucs2)?;
                s.hex(&mut code_bytes, size)?;
                cmap.map.insert(hex_to_int(&chr, ucs2), CVal::Str(code_bytes[..=size].to_vec()));
                for _ in 1..count {
                    inc_hex(&mut chr, ucs2);
                    if !sequence {
                        s.hex_number(&mut tmp, ucs2)?;
                        add_hex(&mut chr, &tmp, ucs2);
                    }
                    inc_hex(&mut code_bytes, size);
                    s.hex_signed(&mut tmp, size)?;
                    add_hex(&mut code_bytes, &tmp, size);
                    cmap.map.insert(hex_to_int(&chr, ucs2), CVal::Str(code_bytes[..=size].to_vec()));
                }
            }
            5 => {
                s.hex(&mut start, ucs2)?;
                s.hex_number(&mut end, ucs2)?;
                add_hex(&mut end, &start, ucs2);
                s.hex(&mut code_bytes, size)?;
                map_bf_range(cmap, hex_to_int(&start, ucs2), hex_to_int(&end, ucs2), code_bytes[..=size].to_vec());
                for _ in 1..count {
                    inc_hex(&mut end, ucs2);
                    if sequence {
                        start = end;
                    } else {
                        s.hex_number(&mut start, ucs2)?;
                        add_hex(&mut start, &end, ucs2);
                    }
                    s.hex_number(&mut end, ucs2)?;
                    add_hex(&mut end, &start, ucs2);
                    s.hex(&mut code_bytes, size)?;
                    map_bf_range(cmap, hex_to_int(&start, ucs2), hex_to_int(&end, ucs2), code_bytes[..=size].to_vec());
                }
            }
            _ => return None,
        }
    }
    Some(use_cmap)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_predefined_cmaps() {
        let h = builtin_cmap("UniJIS-UCS2-H").expect("cmap");
        assert!(!h.vertical);
        // U+3042 HIRAGANA LETTER A → CID 843 in Adobe-Japan1 (842 is the small ぁ).
        assert_eq!(h.map.get(&0x3042), Some(&CVal::Cid(843)));
        let v = builtin_cmap("UniJIS-UCS2-V").expect("cmap");
        assert!(v.vertical);
        let ucs2 = builtin_cmap("Adobe-Japan1-UCS2").expect("ucs2");
        assert_eq!(ucs2.map.get(&843), Some(&CVal::Str(vec![0x30, 0x42])));
        assert!(builtin_cmap("No-Such-CMap").is_none());
    }
}
