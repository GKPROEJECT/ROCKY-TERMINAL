use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct CursorBlink {
    visible: bool,
    deadline: Option<Instant>,
}

impl Default for CursorBlink {
    fn default() -> Self {
        Self {
            visible: true,
            deadline: None,
        }
    }
}

impl CursorBlink {
    pub fn reset(&mut self, now: Instant, interval: Duration) {
        self.visible = true;
        self.deadline = Some(now + interval);
    }

    pub fn update(&mut self, now: Instant, interval: Duration, enabled: bool) -> bool {
        if !enabled {
            let changed = !self.visible;
            self.visible = true;
            self.deadline = None;
            return changed;
        }
        let Some(deadline) = self.deadline else {
            self.deadline = Some(now + interval);
            return false;
        };
        if now < deadline {
            return false;
        }
        self.visible = !self.visible;
        self.deadline = Some(now + interval);
        true
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.deadline
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_toggles_on_deadlines_and_stops_cleanly_when_disabled_or_unfocused() {
        let start = Instant::now();
        let interval = Duration::from_millis(500);
        let mut cursor = CursorBlink::default();
        cursor.reset(start, interval);

        assert!(cursor.visible());
        assert!(!cursor.update(start + interval - Duration::from_millis(1), interval, true));
        assert!(cursor.update(start + interval, interval, true));
        assert!(!cursor.visible());
        assert!(cursor.update(start + interval, interval, false));
        assert!(cursor.visible());
        assert!(cursor.deadline().is_none());
    }

    #[test]
    fn delayed_event_loop_ticks_do_not_schedule_a_busy_loop() {
        let start = Instant::now();
        let interval = Duration::from_millis(500);
        let mut cursor = CursorBlink::default();

        assert!(!cursor.update(start, interval, true));
        assert_eq!(cursor.deadline(), Some(start + interval));
        assert!(cursor.update(start + Duration::from_secs(2), interval, true));
        assert_eq!(
            cursor.deadline(),
            Some(start + Duration::from_secs(2) + interval)
        );
    }
}
