//! Enter waits for a new view (DESIGN.md §5 "Enter after a new view").
//!
//! Without the kitty keyboard protocol (deepsec-tui does not ask for it)
//! crossterm reports a key the user holds down as a stream of ordinary
//! presses: the first one, then after the terminal's repeat delay (250 to
//! 500 ms on most systems) one every 25 to 50 ms. A repeat cannot be told
//! from a deliberate press. So when a new view appears (a screen is pushed,
//! replaced or popped back to, or a dialog, option list or panel opens or
//! closes), enter is ignored for [PAUSE]; an enter ignored in that time
//! starts the pause again, so the repeats of a held key keep it shut and a
//! held enter stops at the first view it opens. Every other key acts at
//! once, and an enter after the pause acts at once: no enter is ever
//! delayed, only dropped.

use std::time::{Duration, Instant};

use super::screen::ScreenId;

/// Longer than the repeat delay of most terminals and systems (500 ms is
/// the common default; a hold whose first repeat comes later walks one
/// view further and then stops), short enough that a press made after
/// reading the new view acts.
pub const PAUSE: Duration = Duration::from_millis(600);

/// What the user looks at: the screen on top, and whether a dialog (or an
/// option list or panel) is open on it.
pub type View = (ScreenId, bool);

#[derive(Debug, Default)]
pub struct EnterPause {
    view: Option<View>,
    /// Enter is ignored before this moment.
    shut_until: Option<Instant>,
    /// The latest moment seen, so that a time read from the clock never
    /// goes back behind one given with an event (tests give their own).
    latest: Option<Instant>,
}

impl EnterPause {
    fn at(&mut self, now: Instant) -> Instant {
        let now = self.latest.map_or(now, |l| l.max(now));
        self.latest = Some(now);
        now
    }

    /// The view at `now`; a different one than before shuts enter for
    /// [PAUSE].
    pub fn see(&mut self, view: View, now: Instant) {
        let now = self.at(now);
        if self.view != Some(view) {
            self.view = Some(view);
            self.shut_until = Some(now + PAUSE);
        }
    }

    /// Whether an enter that came at `now` acts. One that does not starts
    /// the pause again.
    pub fn enter_acts(&mut self, now: Instant) -> bool {
        let now = self.at(now);
        match self.shut_until {
            Some(until) if now < until => {
                self.shut_until = Some(now + PAUSE);
                false
            }
            _ => true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(t0: Instant, m: u64) -> Instant {
        t0 + Duration::from_millis(m)
    }

    // Enter is ignored for PAUSE after a new view, and acts at once after it.
    #[test]
    fn enter_waits_for_the_pause_after_a_new_view() {
        let t0 = Instant::now();
        let mut p = EnterPause::default();
        p.see((1, false), t0);
        assert!(!p.enter_acts(ms(t0, 100)));
        // The ignored enter started the pause again.
        assert!(!p.enter_acts(ms(t0, 650)));
        assert!(p.enter_acts(ms(t0, 1300)));
        assert!(p.enter_acts(ms(t0, 1400)), "the same view: no pause");
        p.see((1, true), ms(t0, 1400));
        assert!(!p.enter_acts(ms(t0, 1500)), "a dialog opened");
        p.see((1, true), ms(t0, 2200));
        assert!(p.enter_acts(ms(t0, 2200)));
    }

    // A clock read that lags behind an event's time counts as that time.
    #[test]
    fn time_never_goes_back() {
        let t0 = Instant::now();
        let mut p = EnterPause::default();
        assert!(p.enter_acts(ms(t0, 1000)));
        p.see((2, false), t0);
        assert!(!p.enter_acts(ms(t0, 1500)));
    }
}
