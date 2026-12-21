//! Timestamps as the old stack stored and returned them.
//!
//! SQLAlchemy writes timezone-aware UTC datetimes into SQLite as naive text
//! (`2026-12-21 17:47:07.580307`), reads them back naive, and the API returns
//! Python's `isoformat()` of that value (`2026-12-21T17:47:07.580307`, with the
//! fraction omitted when it is zero).

use chrono::{NaiveDateTime, Utc};

/// Current UTC time, truncated to microseconds like Python's `datetime`.
#[must_use]
pub fn now() -> NaiveDateTime {
    let t = Utc::now().naive_utc();
    let micros = t.and_utc().timestamp_subsec_micros();
    t.with_nanosecond_micros(micros)
}

trait MicrosExt {
    fn with_nanosecond_micros(self, micros: u32) -> Self;
}

impl MicrosExt for NaiveDateTime {
    fn with_nanosecond_micros(self, micros: u32) -> Self {
        use chrono::Timelike;
        self.with_nanosecond(micros * 1000).unwrap_or(self)
    }
}

/// SQLite storage form: `YYYY-MM-DD HH:MM:SS.ffffff` (SQLAlchemy's format).
#[must_use]
pub fn to_db(t: NaiveDateTime) -> String {
    t.format("%Y-%m-%d %H:%M:%S%.6f").to_string()
}

/// Parse a stored timestamp (accepts the SQLAlchemy form and ISO `T` form).
#[must_use]
pub fn from_db(s: &str) -> Option<NaiveDateTime> {
    let s = s.trim();
    let s = s.strip_suffix("+00:00").or_else(|| s.strip_suffix('Z')).unwrap_or(s);
    ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f", "%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S"]
        .iter()
        .find_map(|f| NaiveDateTime::parse_from_str(s, f).ok())
}

/// Python `datetime.isoformat()` of a naive value.
#[must_use]
pub fn isoformat(t: NaiveDateTime) -> String {
    use chrono::Timelike;
    if t.nanosecond() / 1000 == 0 {
        t.format("%Y-%m-%dT%H:%M:%S").to_string()
    } else {
        t.format("%Y-%m-%dT%H:%M:%S%.6f").to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_like_sqlalchemy() {
        let t = from_db("2026-12-21 17:47:07.580307").expect("parse");
        assert_eq!(to_db(t), "2026-12-21 17:47:07.580307");
        assert_eq!(isoformat(t), "2026-12-21T17:47:07.580307");
        let whole = from_db("2026-12-21 17:47:07").expect("parse");
        assert_eq!(isoformat(whole), "2026-12-21T17:47:07");
        assert_eq!(to_db(whole), "2026-12-21 17:47:07.000000");
    }
}
