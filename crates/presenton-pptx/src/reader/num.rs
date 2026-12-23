//! Number formatting with JavaScript semantics (the converter's output is
//! JSON written by a JavaScript runtime, and SVG text built from JS numbers).

use serde_json::Value;

/// `Math.round(v * 100) / 100`.
#[must_use]
pub fn round2(v: f64) -> f64 {
    js_round(v * 100.0) / 100.0
}

/// `Math.round`: halves round towards +infinity.
#[must_use]
pub fn js_round(v: f64) -> f64 {
    if !v.is_finite() {
        return v;
    }
    let f = v.floor();
    if v - f >= 0.5 { f + 1.0 } else { f }
}

/// A JSON number as JavaScript prints it: integral values without a fraction.
#[must_use]
pub fn json(v: f64) -> Value {
    if !v.is_finite() {
        return Value::Null;
    }
    if v == v.trunc() && v.abs() < 9.0e15 {
        #[allow(clippy::cast_possible_truncation)]
        return Value::from(v as i64);
    }
    serde_json::Number::from_f64(v).map_or(Value::Null, Value::Number)
}

/// `round2` then [`json`].
#[must_use]
pub fn j2(v: f64) -> Value {
    json(round2(v))
}

/// `String(v)` for a JavaScript number.
#[must_use]
pub fn js(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if v == 0.0 {
        return "0".into();
    }
    let a = v.abs();
    if (1e-6..1e21).contains(&a) {
        if v == v.trunc() && a < 9.0e15 {
            #[allow(clippy::cast_possible_truncation)]
            return format!("{}", v as i64);
        }
        return format!("{v}");
    }
    // Exponent form: shortest digits, `d.ddde+N`.
    let s = format!("{v:e}");
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let exp: i32 = exp.parse().unwrap_or(0);
    if exp >= 0 { format!("{mant}e+{exp}") } else { format!("{mant}e{exp}") }
}

/// Lower-case hex of a digest.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_javascript() {
        assert_eq!(js(290.666_666_666_666_7), "290.6666666666667");
        assert_eq!(js(96.0), "96");
        assert_eq!(js(-1.5), "-1.5");
        assert_eq!(js(1e21), "1e+21");
        assert_eq!(js(1.5e-7), "1.5e-7");
        assert_eq!(round2(240.005_9), 240.01);
        assert_eq!(round2(-0.5 / 100.0), 0.0);
    }
}
