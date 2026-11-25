//! A held enter key acts once (final gate, DESIGN.md §5 "Held enter").
//!
//! Without the kitty keyboard protocol (deepsec-tui does not ask for it)
//! crossterm reports a key the user holds down as a stream of ordinary
//! presses: the first one, then after the terminal's repeat delay (about
//! 250 to 660 ms) one every 25 to 50 ms. A held enter would walk through
//! every screen it opens. So an enter is not handed to the screens at once:
//! it waits [GAP]. When another enter arrives within [GAP] of the one
//! before it, the key is being held: that enter, the one waiting, and every
//! further enter less than [GAP] after the one before are dropped. The
//! first press of a hold has acted by then (the repeat delay is longer than
//! [GAP]), so holding enter does exactly what one press does. An enter
//! [GAP] or more after the last one, or any other key, is a new press.
//! A terminal that reports key repeats as such (KeyEventKind::Repeat) has
//! them dropped the same way; a release ends the hold.
//!
//! The cost: every enter acts [GAP] late, and two deliberate presses less
//! than [GAP] apart do nothing.

use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind};

/// Less than a human double press, more than the interval of key repeat at
/// 7 per second and faster (terminals repeat at 20 to 40 per second).
pub const GAP: Duration = Duration::from_millis(150);

#[derive(Debug, Default)]
pub struct HeldEnter {
    /// An enter that waits to act, and when it came.
    pending: Option<(KeyEvent, Instant)>,
    /// When the last enter came (acted, waiting or dropped), while no
    /// other key came since.
    last: Option<Instant>,
}

fn is_enter(ev: &Event) -> Option<&KeyEvent> {
    match ev {
        Event::Key(k) if k.code == KeyCode::Enter => Some(k),
        _ => None,
    }
}

impl HeldEnter {
    /// The events to hand to the screens now, in order, for an event that
    /// came at `now`.
    pub fn push(&mut self, ev: Event, now: Instant) -> Vec<Event> {
        let mut out = Vec::new();
        match is_enter(&ev) {
            Some(k) if k.kind == KeyEventKind::Release => {
                // The key was let go: the next press is a new one.
                self.last = None;
                out.extend(self.due(now));
            }
            Some(k) => {
                let k = *k;
                let repeat = k.kind == KeyEventKind::Repeat
                    || self
                        .last
                        .is_some_and(|t| now.saturating_duration_since(t) < GAP);
                self.last = Some(now);
                if repeat {
                    // Held: neither this enter nor the waiting one acts.
                    self.pending = None;
                } else {
                    // An older waiting enter acts first (its time is up).
                    out.extend(self.pending.take().map(|(e, _)| Event::Key(e)));
                    self.pending = Some((k, now));
                }
            }
            None => {
                // Another key (or a resize, a focus report) ends the hold;
                // a waiting enter came before it and acts first.
                if matches!(ev, Event::Key(_)) {
                    self.last = None;
                }
                out.extend(self.pending.take().map(|(e, _)| Event::Key(e)));
                out.push(ev);
            }
        }
        out
    }

    /// The waiting enter, when its time is up at `now`.
    pub fn due(&mut self, now: Instant) -> Option<Event> {
        match self.pending {
            Some((_, at)) if now.saturating_duration_since(at) >= GAP => {
                self.pending.take().map(|(e, _)| Event::Key(e))
            }
            _ => None,
        }
    }

    /// How long until the waiting enter acts, if one waits.
    pub fn wait(&self, now: Instant) -> Option<Duration> {
        self.pending
            .map(|(_, at)| GAP.saturating_sub(now.saturating_duration_since(at)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::KeyModifiers;

    fn enter() -> Event {
        Event::Key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE))
    }

    /// Feed (milliseconds, event) pairs as the event loop does: the loop
    /// wakes at least every 50 ms and hands over a due enter. Returns how
    /// many enters acted.
    fn acted(events: &[(u64, Event)]) -> usize {
        let t0 = Instant::now();
        let mut h = HeldEnter::default();
        let mut n = 0;
        let mut count = |evs: Vec<Event>| n += evs.iter().filter(|e| is_enter(e).is_some()).count();
        let mut clock = 0;
        for (at, ev) in events {
            while clock + 50 <= *at {
                clock += 50;
                count(
                    h.due(t0 + Duration::from_millis(clock))
                        .into_iter()
                        .collect(),
                );
            }
            clock = *at;
            count(h.push(ev.clone(), t0 + Duration::from_millis(*at)));
        }
        count(
            h.due(t0 + Duration::from_millis(clock) + GAP)
                .into_iter()
                .collect(),
        );
        n
    }

    /// A hold: the first press, then repeats after the delay every
    /// `every` ms.
    fn hold(delay: u64, every: u64, n: u64) -> Vec<(u64, Event)> {
        let mut v = vec![(0, enter())];
        v.extend((0..n).map(|i| (delay + i * every, enter())));
        v
    }

    // A held enter acts exactly once, for the common repeat delays and
    // rates (and not at all when the delay is shorter than GAP).
    #[test]
    fn a_held_enter_acts_once() {
        for delay in [200, 250, 500, 660, 1000] {
            for every in [25, 33, 50, 100] {
                assert_eq!(acted(&hold(delay, every, 200)), 1, "{delay} {every}");
            }
        }
        assert_eq!(acted(&hold(100, 30, 50)), 0);
    }

    // Deliberate presses (GAP or more apart) each act, also right after a
    // hold ended; another key between two quick enters makes both act.
    #[test]
    fn separate_presses_each_act() {
        let presses: Vec<_> = (0..5).map(|i| (i * 300, enter())).collect();
        assert_eq!(acted(&presses), 5);
        let mut v = hold(500, 30, 20);
        v.push((500 + 19 * 30 + 400, enter()));
        assert_eq!(acted(&v), 2);
        let right = Event::Key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        assert_eq!(acted(&[(0, enter()), (40, right), (80, enter())]), 2);
    }

    // Other keys are never held back, and a waiting enter acts before the
    // key that came after it.
    #[test]
    fn order_is_kept() {
        let t0 = Instant::now();
        let mut h = HeldEnter::default();
        assert!(h.push(enter(), t0).is_empty());
        let down = Event::Key(KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        assert_eq!(
            h.push(down.clone(), t0 + Duration::from_millis(10)),
            vec![enter(), down]
        );
        assert_eq!(h.wait(t0), None);
    }

    // A terminal that reports repeats and releases: a repeat never acts,
    // and after a release a quick press is a new one.
    #[test]
    fn reported_repeats_and_releases() {
        let mut rep = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
        rep.kind = KeyEventKind::Repeat;
        let mut rel = rep;
        rel.kind = KeyEventKind::Release;
        let mut v = vec![(0, enter())];
        v.extend((0..20).map(|i| (500 + i * 30, Event::Key(rep))));
        assert_eq!(acted(&v), 1);
        assert_eq!(
            acted(&[(0, enter()), (60, Event::Key(rel)), (400, enter())]),
            2
        );
    }
}
