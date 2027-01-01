//! How to wake each renderer. Renderers draw on demand, so whoever changes
//! what a session shows has to ask for a frame.
//!
//! The callbacks hold page objects, which belong to the page's one thread,
//! so they live in a thread-local beside the session registry.

use crate::session::{RendererKey, SessionRegistry};
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    static REPAINT: RefCell<HashMap<RendererKey, Box<dyn Fn()>>> = RefCell::default();
}

/// Register how to ask a renderer for a frame. `request` only schedules
/// one: it is called while the session registry is locked.
pub(crate) fn register(key: RendererKey, request: impl Fn() + 'static) {
    REPAINT.with_borrow_mut(|m| m.insert(key, Box::new(request)));
}

pub(crate) fn unregister(key: &str) {
    REPAINT.with_borrow_mut(|m| m.remove(key));
}

/// Ask one renderer for a frame.
pub(crate) fn wake(key: &str) {
    REPAINT.with_borrow(|m| {
        if let Some(request) = m.get(key) {
            request();
        }
    });
}

/// Ask every renderer that shows `session_id` for a frame.
pub(crate) fn wake_session(reg: &SessionRegistry, session_id: &str) {
    for (key, sid) in &reg.renderers {
        if sid == session_id {
            wake(key);
        }
    }
}
