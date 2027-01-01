//! The JSON every caller gets back: a result object, or `{"error": ...}`.

use serde_json::{json, Value};
use std::any::Any;
use std::fmt::Display;

/// The reply that reports a failure.
pub fn error(e: impl Display) -> Value {
    json!({ "error": e.to_string() })
}

/// A call's outcome as reply text.
pub fn text(outcome: Result<Value, String>) -> String {
    outcome.unwrap_or_else(error).to_string()
}

/// What a caught panic said, as an error message.
pub fn panic_message(panic: Box<dyn Any + Send>) -> String {
    let what = panic
        .downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "panic".to_string());
    format!("internal error: {what}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_valid_json_whatever_they_say() {
        let said = r#"read 'C:\new "plans"\a.dwg'"#;
        let back: Value = serde_json::from_str(&text(Err(said.to_string()))).unwrap();
        assert_eq!(back["error"], said);
    }

    #[test]
    fn panics_keep_their_message() {
        for f in [|| panic!("plain"), || panic!("{}", "plain")] as [fn(); 2] {
            let panic = std::panic::catch_unwind(f).unwrap_err();
            assert_eq!(panic_message(panic), "internal error: plain");
        }
    }
}
