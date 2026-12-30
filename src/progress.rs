//! Guard repeated actions with no observable effect. Only compare separate model decisions.
use crate::action::{Action, WaitFor};

#[derive(Default)]
pub struct Progress {
    recent: Vec<Attempt>,
}

struct Attempt {
    flight: u64,
    window: u64,
    display: usize,
    action: Action,
}

#[derive(Debug, PartialEq)]
pub enum Advice {
    Continue,
    Inspect,
    Replan,
    Stop,
}

impl Progress {
    pub fn observe(&mut self, flight: u64, window: u64, display: usize, unchanged: Option<&Action>) -> Advice {
        let Some(action @ (Action::Click { .. } | Action::DoubleClick { .. } | Action::RightClick { .. }
            | Action::Scroll { .. } | Action::Wait { on: WaitFor::Screen })) = unchanged else {
            self.recent.clear();
            return Advice::Continue;
        };
        if self.recent.last().is_some_and(|a| (a.window, a.display) != (window, display) || a.flight == flight) {
            self.recent.clear();
        }
        if self.recent.len() == 4 { self.recent.remove(0); }
        self.recent.push(Attempt { flight, window, display, action: action.clone() });
        let same = |a: &Attempt, b: &Attempt| {
            if let (Action::Scroll { down: x, .. }, Action::Scroll { down: y, .. }) = (&a.action, &b.action)
                && x != y { return false; }
            std::mem::discriminant(&a.action) == std::mem::discriminant(&b.action)
                && a.action.point().zip(b.action.point()).is_none_or(|((x, y), (u, v))| x.abs_diff(u) <= 16 && y.abs_diff(v) <= 16)
        };
        match self.recent.as_slice() {
            [a, b, c, d] if same(a, c) && same(b, d) => Advice::Stop,
            [.., a, b, c] if same(a, b) && same(b, c) => Advice::Replan,
            [.., a, b] if same(a, b) => Advice::Inspect,
            _ => Advice::Continue,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Advice::*;

    #[test]
    fn stops_repeated_and_alternating_misses() {
        let mut p = Progress::default();
        let mut flight = 0;
        let mut click = |x| {
            flight += 1;
            p.observe(flight, 1, 0, Some(&Action::Click { x, y: 5 }))
        };
        assert_eq!([1, 2, 3, 4].map(&mut click), [Continue, Inspect, Replan, Stop]);
        assert_eq!([80, 300, 80, 300].map(click), [Continue, Continue, Continue, Stop]);
    }

    #[test]
    fn progress_new_window_and_repetitions_in_one_answer_break_the_pattern() {
        let mut p = Progress::default();
        let click = Some(&Action::Click { x: 4, y: 5 });
        for _ in 0..6 { assert_eq!(p.observe(1, 1, 0, click), Continue); }
        assert_eq!(p.observe(2, 2, 0, click), Continue);
        assert_eq!(p.observe(3, 2, 1, click), Continue);
        assert_eq!(p.observe(4, 2, 1, None), Continue);
        assert_eq!(p.observe(5, 2, 1, click), Continue);
        assert_eq!(p.observe(6, 2, 1, Some(&Action::Type { text: "typing".into() })), Continue);
        assert_eq!(p.observe(7, 2, 1, click), Continue);
    }
}
