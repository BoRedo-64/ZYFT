//! Per-window back/forward history. Pure logic, no GTK.

/// Back and forward stacks around the current location (which the caller
/// keeps). The most recent entry is at the end of each stack.
#[derive(Debug)]
pub struct History<T> {
    back: Vec<T>,
    forward: Vec<T>,
    limit: usize,
}

impl<T> History<T> {
    /// `limit` caps the back stack; the oldest entries are dropped first.
    pub fn new(limit: usize) -> Self {
        Self {
            back: Vec::new(),
            forward: Vec::new(),
            limit: limit.max(1),
        }
    }

    /// Records leaving `from` for a new location. Clears the forward stack.
    pub fn visit(&mut self, from: T) {
        self.back.push(from);
        if self.back.len() > self.limit {
            let excess = self.back.len() - self.limit;
            self.back.drain(..excess);
        }
        self.forward.clear();
    }

    /// Goes back from `current`. Returns the location to show, or `None`
    /// (and changes nothing) if there is no back history.
    pub fn go_back(&mut self, current: T) -> Option<T> {
        let prev = self.back.pop()?;
        self.forward.push(current);
        Some(prev)
    }

    /// Goes forward from `current`. Returns the location to show, or `None`
    /// (and changes nothing) if there is no forward history.
    pub fn go_forward(&mut self, current: T) -> Option<T> {
        let next = self.forward.pop()?;
        self.back.push(current);
        Some(next)
    }

    pub fn can_go_back(&self) -> bool {
        !self.back.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        !self.forward.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_history() {
        let mut h = History::new(10);
        assert!(!h.can_go_back());
        assert!(!h.can_go_forward());
        assert_eq!(h.go_back("a"), None);
        assert_eq!(h.go_forward("a"), None);
        assert!(!h.can_go_forward(), "failed go_back must not touch forward");
    }

    #[test]
    fn back_and_forward() {
        let mut h = History::new(10);
        // a -> b -> c
        h.visit("a");
        h.visit("b");
        assert_eq!(h.go_back("c"), Some("b"));
        assert_eq!(h.go_back("b"), Some("a"));
        assert!(!h.can_go_back());
        assert_eq!(h.go_forward("a"), Some("b"));
        assert_eq!(h.go_forward("b"), Some("c"));
        assert!(!h.can_go_forward());
        assert_eq!(h.go_back("c"), Some("b"));
    }

    #[test]
    fn visit_clears_forward() {
        let mut h = History::new(10);
        h.visit("a"); // a -> b
        assert_eq!(h.go_back("b"), Some("a"));
        assert!(h.can_go_forward());
        h.visit("a"); // a -> x
        assert!(!h.can_go_forward());
        assert_eq!(h.go_back("x"), Some("a"));
    }

    #[test]
    fn limit_drops_oldest() {
        let mut h = History::new(2);
        h.visit(1);
        h.visit(2);
        h.visit(3);
        assert_eq!(h.go_back(4), Some(3));
        assert_eq!(h.go_back(3), Some(2));
        assert_eq!(h.go_back(2), None);
    }
}
