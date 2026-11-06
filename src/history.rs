//! Session-only opt-in history: no disk IO, no context, no external calls.
use crate::{Candidate, InputKind, Request};
use std::collections::HashMap;

#[derive(Default)]
pub struct History {
    enabled: bool,
    counts: HashMap<(String, String), u32>,
}
impl History {
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.clear();
        }
    }
    pub fn clear(&mut self) {
        self.counts.clear();
    }
    pub fn len(&self) -> usize {
        self.counts.len()
    }
    pub fn is_empty(&self) -> bool {
        self.counts.is_empty()
    }
    pub fn commit(&mut self, r: &Request, text: &str) {
        if !self.enabled || r.private || r.kind != InputKind::Normal || r.reading.is_empty() {
            return;
        }
        if self.counts.len() >= 1024
            && !self
                .counts
                .contains_key(&(r.reading.clone(), text.to_string()))
        {
            return;
        }
        let count = self
            .counts
            .entry((r.reading.clone(), text.to_string()))
            .or_default();
        *count = count.saturating_add(1);
    }
    pub fn apply(&self, r: &Request, items: &mut [Candidate]) {
        if !self.enabled || r.private || r.kind != InputKind::Normal {
            return;
        }
        items.sort_by_key(|c| {
            std::cmp::Reverse(
                self.counts
                    .get(&(r.reading.clone(), c.text.clone()))
                    .copied()
                    .unwrap_or(0),
            )
        });
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn req() -> Request {
        Request {
            reading: "はし".into(),
            context: "".into(),
            kind: InputKind::Normal,
            private: false,
        }
    }
    #[test]
    fn default_off() {
        let mut h = History::default();
        h.commit(&req(), "箸");
        assert!(h.is_empty());
    }
    #[test]
    fn opt_in_and_clear() {
        let mut h = History::default();
        h.set_enabled(true);
        h.commit(&req(), "箸");
        assert_eq!(h.len(), 1);
        h.set_enabled(false);
        assert!(h.is_empty());
    }
    #[test]
    fn private_never_learns() {
        let mut h = History::default();
        h.set_enabled(true);
        let mut r = req();
        r.private = true;
        h.commit(&r, "箸");
        assert!(h.is_empty());
    }
    #[test]
    fn password_never_learns() {
        let mut h = History::default();
        h.set_enabled(true);
        let mut r = req();
        r.kind = InputKind::Password;
        h.commit(&r, "x");
        assert!(h.is_empty());
    }
}
