//! The colour look of a session's 3D view, remembered across views.

/// The render options that make the 3D view's colour look.
const COLOUR_KEYS: [&str; 3] = ["materials", "environment", "ground"];

/// The colour look of a session's 3D view: the last `materials`,
/// `environment` and `ground` options sent to it, and whether they show
/// (colour) or not (plain grey).
#[derive(Default)]
pub(crate) struct View3dColours {
    /// The last value sent for each of [`COLOUR_KEYS`] (null clears one).
    options: serde_json::Map<String, serde_json::Value>,
    /// `None`: never chosen, the options apply as sent (and a bake's own
    /// as baked). `Some(false)`: plain grey, over a bake's own too.
    on: Option<bool>,
    /// Bumped on every change, so views rebuild their scene.
    pub(crate) rev: u64,
}

impl View3dColours {
    /// Move the colour keys out of `options` (a view's start options or a
    /// command's) into this memory. Sending a colour option shows colour.
    pub(crate) fn take_from(&mut self, options: &mut serde_json::Value) {
        let Some(o) = options.as_object_mut() else {
            return;
        };
        let mut changed = false;
        for k in COLOUR_KEYS {
            match o.remove(k) {
                None => {}
                Some(serde_json::Value::Null) => {
                    changed |= self.options.remove(k).is_some();
                }
                Some(v) => {
                    self.options.insert(k.to_string(), v);
                    self.on = Some(true);
                    changed = true;
                }
            }
        }
        if changed {
            self.rev += 1;
        }
    }

    /// Choose colour (true) or plain grey (false).
    pub(crate) fn set_on(&mut self, on: bool) {
        if self.on != Some(on) {
            self.on = Some(on);
            self.rev += 1;
        }
    }

    /// Lay the look over the options a scene is built from (a bake's
    /// options merged with the view's).
    pub(crate) fn apply(&self, opts: &mut serde_json::Value) {
        let Some(o) = opts.as_object_mut() else {
            return;
        };
        if self.on == Some(false) {
            for k in COLOUR_KEYS {
                o.insert(k.to_string(), serde_json::Value::Null);
            }
        } else {
            for (k, v) in &self.options {
                o.insert(k.clone(), v.clone());
            }
        }
    }

    /// (colour shows, there is colour to show) over a bake's `base`
    /// options.
    pub(crate) fn state(&self, base: &serde_json::Value) -> (bool, bool) {
        let in_base = COLOUR_KEYS.iter().any(|k| {
            !matches!(
                base.get(*k),
                None | Some(serde_json::Value::Null) | Some(serde_json::Value::Bool(false))
            )
        });
        let available = !self.options.is_empty() || in_base;
        (available && self.on != Some(false), available)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    #[test]
    fn colour_options_are_remembered_and_taken_out() {
        let mut c = View3dColours::default();
        let mut sent = json!({"materials": {"attr": "m"}, "ground": true, "exposure": 1});
        c.take_from(&mut sent);
        // Only the colour keys move; the rest stays with the view.
        assert_eq!(sent, json!({"exposure": 1}));
        assert_eq!(c.state(&json!({})), (true, true));

        // A view started again (fresh options) gets them back.
        let mut opts = json!({"view": "iso"});
        c.apply(&mut opts);
        assert_eq!(
            opts,
            json!({"view": "iso", "materials": {"attr": "m"}, "ground": true})
        );
    }

    #[test]
    fn grey_hides_and_colour_restores() {
        let mut c = View3dColours::default();
        c.take_from(&mut json!({"environment": "studio"}));
        let rev = c.rev;
        c.set_on(false);
        assert!(c.rev > rev);
        assert_eq!(c.state(&json!({})), (false, true));
        // Grey nulls every colour key, over a bake's own too.
        let mut opts = json!({"materials": {"attr": "baked"}});
        c.apply(&mut opts);
        assert_eq!(
            opts,
            json!({"materials": null, "environment": null, "ground": null})
        );

        c.set_on(true);
        let mut opts = json!({});
        c.apply(&mut opts);
        assert_eq!(opts, json!({"environment": "studio"}));
        // The same choice twice changes nothing.
        let rev = c.rev;
        c.set_on(true);
        assert_eq!(c.rev, rev);
    }

    #[test]
    fn sending_colour_shows_it_and_null_forgets_it() {
        let mut c = View3dColours::default();
        c.take_from(&mut json!({"ground": true}));
        c.set_on(false);
        c.take_from(&mut json!({"materials": {"attr": "m"}}));
        assert_eq!(c.state(&Value::Null), (true, true));
        c.take_from(&mut json!({"materials": null, "ground": null}));
        assert_eq!(c.state(&Value::Null), (false, false));
    }

    #[test]
    fn untouched_look_leaves_options_alone() {
        let c = View3dColours::default();
        let mut opts = json!({"materials": {"attr": "baked"}});
        c.apply(&mut opts);
        assert_eq!(opts, json!({"materials": {"attr": "baked"}}));
        // A bake's own colour counts as colour to show; ground false does not.
        assert_eq!(
            c.state(&json!({"materials": {"attr": "baked"}})),
            (true, true)
        );
        assert_eq!(c.state(&json!({"ground": false})), (false, false));
    }
}
