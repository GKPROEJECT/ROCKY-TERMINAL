use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_SESSION_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SessionId(u64);

impl SessionId {
    pub fn allocate() -> Self {
        Self(NEXT_SESSION_ID.fetch_add(1, Ordering::Relaxed))
    }

    pub fn get(self) -> u64 {
        self.0
    }

    /// Rebuilds an id received from outside (e.g. the control socket); it
    /// only matches a session if one with that number exists.
    pub fn from_raw(raw: u64) -> Self {
        Self(raw)
    }
}

pub struct Session<T> {
    pub id: SessionId,
    pub title: String,
    pub payload: T,
}

pub struct SessionRegistry<T> {
    sessions: Vec<Session<T>>,
    active: Option<SessionId>,
}

impl<T> Default for SessionRegistry<T> {
    fn default() -> Self {
        Self {
            sessions: Vec::new(),
            active: None,
        }
    }
}

impl<T> SessionRegistry<T> {
    pub fn insert(&mut self, id: SessionId, title: String, payload: T) -> bool {
        if self.get(id).is_some() {
            return false;
        }

        self.sessions.push(Session { id, title, payload });
        self.active.get_or_insert(id);
        true
    }

    pub fn select(&mut self, id: SessionId) -> bool {
        if self.get(id).is_none() {
            return false;
        }
        self.active = Some(id);
        true
    }

    pub fn active_id(&self) -> Option<SessionId> {
        self.active
    }

    pub fn active(&self) -> Option<&Session<T>> {
        self.active.and_then(|id| self.get(id))
    }

    pub fn get(&self, id: SessionId) -> Option<&Session<T>> {
        self.sessions.iter().find(|session| session.id == id)
    }

    pub fn get_mut(&mut self, id: SessionId) -> Option<&mut Session<T>> {
        self.sessions.iter_mut().find(|session| session.id == id)
    }

    pub fn remove(&mut self, id: SessionId) -> Option<Session<T>> {
        let index = self.sessions.iter().position(|session| session.id == id)?;
        let removed = self.sessions.remove(index);
        if self.active == Some(id) {
            self.active = None;
        }
        Some(removed)
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.sessions.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    #[test]
    fn sessions_keep_independent_payloads_and_switch_by_id() {
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let mut sessions = SessionRegistry::default();

        assert!(sessions.insert(first, "one".to_owned(), String::from("first PTY")));
        assert!(sessions.insert(second, "two".to_owned(), String::from("second PTY")));
        assert_eq!(sessions.active_id(), Some(first));
        assert!(sessions.select(second));
        assert_eq!(sessions.active().unwrap().payload, "second PTY");
        assert_eq!(sessions.get(first).unwrap().payload, "first PTY");
    }

    #[test]
    fn removing_active_session_clears_focus_and_empty_registry_is_safe() {
        let first = SessionId::allocate();
        let second = SessionId::allocate();
        let mut sessions = SessionRegistry::default();
        sessions.insert(first, "one".to_owned(), ());
        sessions.insert(second, "two".to_owned(), ());
        sessions.select(second);

        assert!(sessions.remove(second).is_some());
        assert_eq!(sessions.active_id(), None);
        assert!(sessions.select(first));
        assert!(sessions.remove(first).is_some());
        assert_eq!(sessions.active_id(), None);
        assert!(sessions.active().is_none());
    }

    #[test]
    fn registry_rejects_duplicate_ids_and_unknown_selection() {
        let id = SessionId::allocate();
        let mut sessions = SessionRegistry::default();
        assert!(sessions.insert(id, "one".to_owned(), ()));
        assert!(!sessions.insert(id, "duplicate".to_owned(), ()));
        assert!(!sessions.select(SessionId::allocate()));
        assert_eq!(sessions.len(), 1);
    }

    #[test]
    fn removing_a_session_drops_its_owned_resources() {
        struct DropProbe(Arc<AtomicBool>);

        impl Drop for DropProbe {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let id = SessionId::allocate();
        let mut sessions = SessionRegistry::default();
        sessions.insert(id, "owned".into(), DropProbe(Arc::clone(&dropped)));

        drop(sessions.remove(id));

        assert!(dropped.load(Ordering::SeqCst));
    }
}
