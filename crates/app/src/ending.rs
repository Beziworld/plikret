//! What happens with the computer after the queue ends.

use std::time::{Duration, Instant};

use plikret_core::{system, t};

use crate::icons::Icon;

/// Time in which the user can stop the change.
const COUNTDOWN: Duration = Duration::from_secs(60);

/// Chosen for the running session only, so that a computer is never turned
/// off because of a choice made long ago.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Ending {
    #[default]
    Nothing,
    Notify,
    Sleep,
    ShutDown,
}

impl Ending {
    pub const ALL: [Self; 4] = [Self::Nothing, Self::Notify, Self::Sleep, Self::ShutDown];

    pub fn label(self) -> String {
        match self {
            Self::Nothing => t!("ending.nothing"),
            Self::Notify => t!("ending.notify"),
            Self::Sleep => t!("ending.sleep"),
            Self::ShutDown => t!("ending.shut_down"),
        }
    }

    pub fn icon(self) -> Icon {
        match self {
            Self::Nothing => Icon::Minus,
            Self::Notify => Icon::Info,
            Self::Sleep => Icon::Moon,
            Self::ShutDown => Icon::Monitor,
        }
    }

    /// Question shown while the time runs.
    pub fn warning(self, seconds: u64) -> String {
        match self {
            Self::ShutDown => t!("ending.shut_down_soon", count = seconds),
            _ => t!("ending.sleep_soon", count = seconds),
        }
    }
}

/// State of the queue that matters for its end.
#[derive(Clone, Copy, Debug, Default)]
pub struct Work {
    pub busy: bool,
    /// Transfers stopped by the user, so the work did not really end.
    pub paused: bool,
}

/// Notices the moment in which the work ends.
#[derive(Default)]
pub struct Watch {
    pub chosen: Ending,
    busy: bool,
    until: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    None,
    Notify,
    /// The countdown started and has to be shown.
    Ask(Ending, Instant),
    /// New work appeared, so the question is no longer valid.
    Withdraw,
    Carry(Ending),
}

impl Watch {
    pub fn update(&mut self, work: Work, now: Instant) -> Step {
        let ended = std::mem::replace(&mut self.busy, work.busy) && !work.busy && !work.paused;
        if let Some(until) = self.until {
            if work.busy {
                self.until = None;
                return Step::Withdraw;
            }
            if now >= until {
                return Step::Carry(self.take());
            }
            return Step::None;
        }
        match self.chosen {
            Ending::Notify if ended => Step::Notify,
            Ending::Sleep | Ending::ShutDown if ended => {
                let until = now + COUNTDOWN;
                self.until = Some(until);
                Step::Ask(self.chosen, until)
            }
            _ => Step::None,
        }
    }

    /// Ends the countdown and forgets the choice.
    pub fn take(&mut self) -> Ending {
        self.until = None;
        std::mem::take(&mut self.chosen)
    }
}

pub fn notify(text: &str) {
    system::notify("Plikret", text);
}

#[cfg(test)]
mod tests {
    use super::*;

    const BUSY: Work = Work { busy: true, paused: false };
    const IDLE: Work = Work { busy: false, paused: false };

    #[test]
    fn computer_sleeps_only_after_work_and_a_countdown() {
        let (start, mut watch) = (Instant::now(), Watch { chosen: Ending::Sleep, ..Watch::default() });
        assert_eq!(watch.update(IDLE, start), Step::None, "nothing was running");
        watch.update(BUSY, start);
        let until = start + COUNTDOWN;
        assert_eq!(watch.update(IDLE, start), Step::Ask(Ending::Sleep, until));
        assert_eq!(watch.update(IDLE, start + COUNTDOWN / 2), Step::None);
        assert_eq!(watch.update(IDLE, until), Step::Carry(Ending::Sleep));
        assert_eq!(watch.chosen, Ending::Nothing, "the choice is valid once");
    }

    #[test]
    fn new_work_withdraws_the_question_and_pausing_never_asks() {
        let (now, mut watch) = (Instant::now(), Watch { chosen: Ending::ShutDown, ..Watch::default() });
        watch.update(BUSY, now);
        assert!(matches!(watch.update(IDLE, now), Step::Ask(..)));
        assert_eq!(watch.update(BUSY, now), Step::Withdraw);
        assert_eq!(watch.update(Work { busy: false, paused: true }, now), Step::None);
        watch.update(BUSY, now);
        assert!(matches!(watch.update(IDLE, now), Step::Ask(Ending::ShutDown, _)));
    }
}
