//! Axes of variable fonts that computed styles set.

/// Settings at most: no font has as many axes.
const MOST: usize = 32;

/// `(tag, value)` of `font-variation-settings`, with the optical size `font-optical-sizing: auto`
/// takes from the font size (`auto_size`) unless the settings name one.
#[must_use]
pub fn axes(settings: &str, auto_size: Option<f32>) -> Vec<([u8; 4], f32)> {
    let mut out: Vec<([u8; 4], f32)> = Vec::new();
    for part in settings.split(',').take(MOST) {
        let mut words = part.split_whitespace();
        let tag = words.next().map(|t| t.trim_matches(['"', '\'']).as_bytes());
        let value = words.next().and_then(|v| v.parse::<f32>().ok()).filter(|v| v.is_finite());
        if let (Some(Ok(tag)), Some(value)) = (tag.map(<[u8; 4]>::try_from), value) {
            // The last one counts.
            out.retain(|a| a.0 != tag);
            out.push((tag, value));
        }
    }
    if let Some(size) = auto_size.filter(|_| !out.iter().any(|a| a.0 == *b"opsz")) {
        out.push((*b"opsz", size));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_come_before_the_automatic_optical_size() {
        assert_eq!(axes("normal", None), vec![]);
        assert_eq!(axes("normal", Some(12.0)), vec![(*b"opsz", 12.0)]);
        assert_eq!(axes("\"SOFT\" 100, 'WONK' 1", Some(20.0)), vec![(*b"SOFT", 100.0), (*b"WONK", 1.0), (*b"opsz", 20.0)]);
        assert_eq!(axes("\"opsz\" 9, \"opsz\" 10, \"x\" 1, \"wght\" oops", Some(20.0)), vec![(*b"opsz", 10.0)]);
    }
}
