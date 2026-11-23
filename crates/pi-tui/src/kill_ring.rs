//! Ring buffer for Emacs-style kill/yank operations.
//!
//! Tracks killed (deleted) text entries. Consecutive kills can accumulate into
//! a single entry. Supports yank (paste most recent) and yank-pop (cycle).

use pi_js_compat::js_json::JsString;

/// Ring buffer of killed text.
#[derive(Debug, Default)]
pub struct KillRing {
    ring: Vec<JsString>,
}

impl KillRing {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add text to the ring.
    ///
    /// When `accumulate` is set and the ring is non-empty, the text is merged
    /// into the most recent entry: prepended for backward deletion, appended
    /// for forward deletion.
    pub fn push(&mut self, text: &JsString, prepend: bool, accumulate: bool) {
        if text.is_empty() {
            return;
        }

        if accumulate && !self.ring.is_empty() {
            let last = self.ring.pop().expect("ring is non-empty");
            self.ring.push(if prepend { text.clone() + &last } else { last + text });
        } else {
            self.ring.push(text.clone());
        }
    }

    /// Most recent entry without modifying the ring.
    pub fn peek(&self) -> Option<&JsString> {
        self.ring.last()
    }

    /// Move the last entry to the front (for yank-pop cycling).
    pub fn rotate(&mut self) {
        if self.ring.len() > 1 {
            let last = self.ring.pop().expect("ring has more than one entry");
            self.ring.insert(0, last);
        }
    }

    /// Rewrite every entry, e.g. to expand references before their registry is cleared.
    pub fn map(&mut self, mut transform: impl FnMut(&JsString) -> JsString) {
        for entry in &mut self.ring {
            *entry = transform(entry);
        }
    }

    pub fn len(&self) -> usize {
        self.ring.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ring.is_empty()
    }
}
