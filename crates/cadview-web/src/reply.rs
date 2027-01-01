//! The JSON the exports answer with.

use serde_json::json;
use std::fmt::Display;

pub(crate) fn error(message: impl Display) -> String {
    json!({ "error": message.to_string() }).to_string()
}

pub(crate) fn no_session(session_id: &str) -> String {
    error(format!("session '{session_id}' not found"))
}

/// A `cad_call` result with `_session` (which session the call went to)
/// added to an object; an array or a scalar stays what it is. Spliced into
/// the text, because a result can hold a whole drawing.
pub(crate) fn with_session(result: String, session_id: &str) -> String {
    let Some(body) = result.strip_prefix('{').and_then(|r| r.strip_suffix('}')) else {
        return result;
    };
    let comma = if body.trim().is_empty() { "" } else { "," };
    format!("{{{body}{comma}\"_session\":{}}}", json!(session_id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn parsed(s: &str) -> Value {
        serde_json::from_str(s).unwrap_or_else(|e| panic!("{e}: {s}"))
    }

    #[test]
    fn any_session_id_gives_valid_json() {
        let id = r#"C:\drawings\the "old" plan.dwg"#;
        let r = with_session(r#"{"ok":true}"#.into(), id);
        assert_eq!(parsed(&r), json!({"ok": true, "_session": id}));
        assert!(parsed(&no_session(id))["error"]
            .as_str()
            .unwrap()
            .contains(id));
    }

    #[test]
    fn only_objects_get_a_session() {
        assert_eq!(
            with_session(r#"[{"id":"e_1"}]"#.into(), "a"),
            r#"[{"id":"e_1"}]"#
        );
        assert_eq!(with_session("3.5".into(), "a"), "3.5");
        assert_eq!(with_session("null".into(), "a"), "null");
        assert_eq!(
            parsed(&with_session("{}".into(), "a")),
            json!({"_session": "a"})
        );
    }
}
