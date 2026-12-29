//! Natural image sizes from file headers (PNG, JPEG, GIF, WebP, SVG), for `<img>` boxes and
//! the snapshot's `natural_width`/`natural_height`.

/// (width, height) in CSS px.
#[must_use]
pub fn image_size(b: &[u8]) -> Option<(u32, u32)> {
    if b.starts_with(b"\x89PNG\r\n\x1a\n") && b.len() >= 24 {
        return Some((be32(&b[16..20]), be32(&b[20..24])));
    }
    if b.starts_with(b"GIF8") && b.len() >= 10 {
        return Some((u32::from(u16::from_le_bytes([b[6], b[7]])), u32::from(u16::from_le_bytes([b[8], b[9]]))));
    }
    if b.len() >= 30 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        return match &b[12..16] {
            b"VP8 " => Some((u32::from(u16::from_le_bytes([b[26], b[27]]) & 0x3fff), u32::from(u16::from_le_bytes([b[28], b[29]]) & 0x3fff))),
            b"VP8L" => {
                let v = u32::from_le_bytes([b[21], b[22], b[23], b[24]]);
                Some(((v & 0x3fff) + 1, ((v >> 14) & 0x3fff) + 1))
            }
            b"VP8X" => Some((le24(&b[24..27]) + 1, le24(&b[27..30]) + 1)),
            _ => None,
        };
    }
    if b.starts_with(&[0xff, 0xd8]) {
        let mut i = 2;
        while i + 9 < b.len() {
            if b[i] != 0xff {
                i += 1;
                continue;
            }
            let m = b[i + 1];
            if m == 0xd8 || m == 0x01 || (0xd0..=0xd7).contains(&m) {
                i += 2;
                continue;
            }
            let len = usize::from(u16::from_be_bytes([b[i + 2], b[i + 3]]));
            if matches!(m, 0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf) {
                let h = u32::from(u16::from_be_bytes([b[i + 5], b[i + 6]]));
                let w = u32::from(u16::from_be_bytes([b[i + 7], b[i + 8]]));
                return Some(exif_swap(b, w, h));
            }
            i += 2 + len;
        }
        return None;
    }
    let head = &b[..b.len().min(4096)];
    // The end may be in the middle of a character.
    let head = std::str::from_utf8(head).or_else(|e| std::str::from_utf8(&head[..e.valid_up_to()])).ok()?;
    if let Some(p) = head.find("<svg") {
        let tag = &head[p..head[p..].find('>').map_or(head.len(), |e| p + e)];
        let attr = |name: &str| -> Option<f32> {
            let k = tag.find(&format!(" {name}="))? + name.len() + 2;
            quoted(&tag[k..])?.trim_end_matches("px").parse().ok()
        };
        let vb = tag.find("viewBox=").and_then(|k| {
            let v: Vec<f32> = quoted(&tag[k + 8..])?.split([' ', ',']).filter_map(|x| x.parse().ok()).collect();
            (v.len() == 4).then(|| (v[2], v[3]))
        });
        let (w, h) = match (attr("width"), attr("height"), vb) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some((vw, vh))) if vw > 0.0 => (w, w * vh / vw),
            (None, Some(h), Some((vw, vh))) if vh > 0.0 => (h * vw / vh, h),
            // No intrinsic size: the 300x150 default object size, keeping the viewBox ratio.
            (None, None, Some((vw, vh))) if vw > 0.0 && vh > 0.0 => {
                if vw / vh < 2.0 { (150.0 * vw / vh, 150.0) } else { (300.0, 300.0 * vh / vw) }
            }
            _ => (300.0, 150.0),
        };
        return Some((w.round() as u32, h.round() as u32));
    }
    None
}

/// The text up to the second one of the first character.
fn quoted(text: &str) -> Option<&str> {
    let mut chars = text.chars();
    let quote = chars.next()?;
    let rest = chars.as_str();
    rest.find(quote).map(|end| &rest[..end])
}

/// Chromium applies EXIF orientation (image-orientation: from-image).
fn exif_swap(b: &[u8], w: u32, h: u32) -> (u32, u32) {
    let Some(p) = b.windows(6).position(|x| x == b"Exif\0\0") else { return (w, h) };
    let t = &b[p + 6..];
    if t.len() < 16 {
        return (w, h);
    }
    let le = &t[0..2] == b"II";
    let r16 = |o: usize| -> u16 { if le { u16::from_le_bytes([t[o], t[o + 1]]) } else { u16::from_be_bytes([t[o], t[o + 1]]) } };
    let r32 = |o: usize| -> u32 {
        if le { u32::from_le_bytes([t[o], t[o + 1], t[o + 2], t[o + 3]]) } else { u32::from_be_bytes([t[o], t[o + 1], t[o + 2], t[o + 3]]) }
    };
    let ifd = r32(4) as usize;
    if ifd + 2 > t.len() {
        return (w, h);
    }
    let n = usize::from(r16(ifd));
    for k in 0..n {
        let e = ifd + 2 + k * 12;
        if e + 10 > t.len() {
            break;
        }
        if r16(e) == 0x0112 {
            let o = r16(e + 8);
            return if (5..=8).contains(&o) { (h, w) } else { (w, h) };
        }
    }
    (w, h)
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn le24(b: &[u8]) -> u32 {
    u32::from(b[0]) | (u32::from(b[1]) << 8) | (u32::from(b[2]) << 16)
}
