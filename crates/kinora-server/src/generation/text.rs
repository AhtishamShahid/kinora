//! Small Python string semantics the ported code relies on.

/// The current local time as `strftime(fmt)` would print it.
#[must_use]
pub fn now_local(fmt: &str) -> String {
    chrono::Local::now().format(fmt).to_string()
}
