//! The one queue of a collection signed here (policy §6): one `Publish` at
//! a time — of the collection or of a vote on a launcher version — asked in
//! its native window, sent, and seen in TON. A press of a favorite or a mark
//! while it runs only asks for one more round after it; a refusal, an error
//! or a `Publish` not seen in time ends the queue, and the changes wait on
//! this computer for the next press.

use super::record::Declined;
use anyhow::Result;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};

/// The queue of the collection of this launcher.
pub(super) static QUEUE: Queue = Queue::new();

static ON_UPDATED: OnceLock<Arc<dyn Fn() + Send + Sync>> = OnceLock::new();

pub(super) fn on_updated(notify: impl Fn() + Send + Sync + 'static) {
    let _ = ON_UPDATED.set(Arc::new(notify));
}

pub(super) fn notify_updated() {
    if let Some(notify) = ON_UPDATED.get() {
        notify();
    }
}

pub(super) struct Queue(Mutex<State>);

struct State {
    running: bool,
    /// A press came while a round ran: one more round after it.
    again: bool,
    /// Why the last round ended without its `Publish`; none after a refusal
    /// in the window.
    note: Option<String>,
}

impl Queue {
    pub(super) const fn new() -> Self {
        Self(Mutex::new(State {
            running: false,
            again: false,
            note: None,
        }))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the queue for a round: false — a round runs, and one more is
    /// asked for after it.
    pub(super) fn begin(&self) -> bool {
        self.press(true)
    }

    /// A favorite or a mark changed: while a round runs — even the first
    /// `Publish` of the collection, not in TON yet — one more is asked for
    /// after it; otherwise the queue is taken only when the collection
    /// publishes itself (`auto`), and else left as it is.
    pub(super) fn press(&self, auto: bool) -> bool {
        let mut state = self.state();
        if state.running {
            state.again = true;
            return false;
        }
        if !auto {
            return false;
        }
        *state = State {
            running: true,
            again: false,
            note: None,
        };
        drop(state);
        notify_updated();
        true
    }

    pub(super) fn running(&self) -> bool {
        self.state().running
    }

    pub(super) fn note(&self) -> Option<String> {
        self.state().note.clone()
    }

    /// Runs the queue taken by [`begin`](Self::begin) from the outcome of
    /// its `first` round: a sent `Publish` (`Some`) is waited for by
    /// `settle` until TON shows it; then, while presses came meanwhile, the
    /// next `round`. `None` — nothing differed from the list in TON.
    pub(super) fn drive<T>(
        &self,
        first: Result<Option<T>>,
        mut round: impl FnMut() -> Result<Option<T>>,
        mut settle: impl FnMut(T) -> Result<()>,
    ) {
        let mut outcome = first;
        loop {
            let ended = match outcome {
                Ok(Some(sent)) => settle(sent).err(),
                Ok(None) => None,
                Err(error) => Some(error),
            };
            let mut state = self.state();
            if ended.is_none() && std::mem::take(&mut state.again) {
                drop(state);
                notify_updated();
                outcome = round();
                continue;
            }
            end(state, ended.as_ref());
            notify_updated();
            return;
        }
    }

    /// Ends the queue taken by [`begin`](Self::begin) at once: `error`
    /// ended its first round.
    pub(super) fn fail(&self, error: &anyhow::Error) {
        end(self.state(), Some(error));
        notify_updated();
    }
}

/// The queue is free; a refusal in the window leaves no note.
fn end(mut state: MutexGuard<'_, State>, ended: Option<&anyhow::Error>) {
    state.note = ended
        .filter(|error| !error.is::<Declined>())
        .map(|error| format!("{error:#}"));
    state.running = false;
    state.again = false;
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    fn queue() -> Queue {
        Queue::new()
    }

    /// Presses while a `Publish` is asked and waited for make one next
    /// round, not one each; a round that finds nothing new ends the queue.
    #[test]
    fn presses_during_a_publish_make_one_next_round() {
        let queue = queue();
        assert!(queue.begin());
        let mut rounds = 0;
        let mut settled = Vec::new();
        queue.drive(
            // The first round: three presses while its window is open.
            {
                for _ in 0..3 {
                    assert!(!queue.begin());
                }
                Ok(Some(1))
            },
            || {
                rounds += 1;
                assert!(queue.running());
                // Pressed again while the second waits for TON.
                if rounds == 1 {
                    assert!(!queue.begin());
                }
                Ok(Some(rounds + 1))
            },
            |sent| {
                settled.push(sent);
                Ok(())
            },
        );
        assert_eq!(rounds, 2, "one round per wave of presses");
        assert_eq!(settled, [1, 2, 3]);
        assert!(!queue.running() && queue.note().is_none());
        // Free again: the next press takes it.
        assert!(queue.begin());
        queue.drive(Ok(None::<u8>), || panic!("no presses"), |_| Ok(()));
        assert!(!queue.running());
    }

    /// «Нет» in the window ends the queue without a note and without the
    /// round the presses asked for; another error ends it with its reason.
    #[test]
    fn a_refusal_or_an_error_ends_the_queue_and_the_changes_wait() {
        let queue = queue();
        assert!(queue.begin());
        assert!(!queue.begin());
        let refused: Result<Option<u8>> = Err(Declined.into());
        queue.drive(refused, || panic!("no second window"), |_| Ok(()));
        assert!(!queue.running() && queue.note().is_none());

        assert!(queue.begin());
        assert!(!queue.begin());
        let failed: Result<Option<u8>> = Err(anyhow!("нет сети"));
        queue.drive(failed, || panic!("no second round"), |_| Ok(()));
        assert_eq!(queue.note().as_deref(), Some("нет сети"));

        // A `Publish` not seen in TON in time ends it the same way.
        assert!(queue.begin());
        assert!(!queue.begin());
        queue.drive(
            Ok(Some(1)),
            || panic!("not before the first is seen"),
            |_| Err(anyhow!("ещё не видна")),
        );
        assert_eq!(queue.note().as_deref(), Some("ещё не видна"));
        // The next press starts afresh and clears the note.
        assert!(queue.begin());
        assert!(queue.note().is_none());
        // An error before any `Publish` ends it at once, with its reason.
        assert!(!queue.begin());
        queue.fail(&anyhow!("нет записи"));
        assert!(!queue.running());
        assert_eq!(queue.note().as_deref(), Some("нет записи"));
        assert!(queue.begin());
        queue.fail(&Declined.into());
        assert!(!queue.running() && queue.note().is_none());
    }

    /// A collection that does not publish itself (never published, or
    /// signed on another device) leaves the queue alone; a press during a
    /// round — the very first `Publish`, before TON shows it and the
    /// collection publishes itself — still makes one more round.
    #[test]
    fn a_press_without_auto_publication_only_joins_a_running_round() {
        let queue = queue();
        queue.fail(&anyhow!("прежняя ошибка"));
        assert!(!queue.press(false));
        assert!(!queue.running());
        assert_eq!(queue.note().as_deref(), Some("прежняя ошибка"), "untouched");

        // The first `Publish`, from the button: not shown yet, so not auto.
        assert!(queue.begin());
        let mut rounds = 0;
        queue.drive(
            {
                assert!(!queue.press(false));
                Ok(Some(1))
            },
            || {
                rounds += 1;
                Ok(Some(2))
            },
            |_| Ok(()),
        );
        assert_eq!(rounds, 1, "the press in the first window is published next");
        assert!(!queue.running());
        // Shown now and signed here: a press takes the queue itself.
        assert!(queue.press(true));
    }
}
