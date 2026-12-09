//! What delivery tells the modules above it. Delivery names none of them:
//! `main` registers the listeners, and each takes the notices it knows.
//! A listener runs on the thread where the thing happened, in the order of
//! registration, with no lock of the delivery state held.

use super::{lock, Delivery};
use dodged_ipc::{DeliveredBy, Event};
use dodged_sdk_proto::ids::GameKey;
use std::sync::Arc;

pub(crate) enum Notice<'a> {
    /// An event of the role `net`, after delivery applied it to its state:
    /// a listener reads the download it names as the event left it.
    Role(&'a Event),
    /// The player cancelled this object of the showcase on the downloads page.
    Cancelled(u64),
    /// Who sent verified bytes of a release of `game`.
    Delivered {
        game: GameKey,
        providers: &'a [DeliveredBy],
    },
    /// A release of this game may be ready for its local preparation: a
    /// step of its chain ended, its files came into the library, or its
    /// record was read again. Nothing need have been downloaded.
    MayPrepare(GameKey),
    /// The player removed this game: what is kept about it goes with it.
    Removed(GameKey),
    /// A proven read of record `game` was just noted in the release book: the
    /// showcase can mirror price/release/votes immediately with zero extra TON reads.
    ReleaseRead(GameKey, &'a crate::releases::Read),
    /// A game process has just launched in the sandbox: durable launch tracking
    /// marks it eligible for the user's curator collection.
    GameLaunched(GameKey),
    /// A running game just stopped (no game holds the pause now): the updater
    /// can check whether a staged automatic update may switch immediately.
    GameStopped,
}

pub(super) type Listener = Arc<dyn Fn(&Notice) + Send + Sync>;

impl Delivery {
    pub(crate) fn listen(&self, listener: impl Fn(&Notice) + Send + Sync + 'static) {
        lock(&self.listeners).push(Arc::new(listener));
    }

    /// The end of an object someone waits for comes first
    /// ([`Delivery::fetch_and_wait`]), then the listeners. The list is
    /// copied first: no lock is held while a listener runs.
    pub(super) fn tell(&self, notice: Notice) {
        match &notice {
            Notice::Role(Event::DownloadComplete { request_id, .. }) => {
                self.end_wait(*request_id, Ok(()));
            }
            Notice::Role(Event::DownloadFailed {
                request_id, reason, ..
            }) => self.end_wait(*request_id, Err(reason.clone())),
            Notice::Cancelled(request_id) => {
                self.end_wait(*request_id, Err("загрузка отменена".to_owned()));
            }
            _ => {}
        }
        let listeners = lock(&self.listeners).clone();
        for listener in listeners {
            listener(&notice);
        }
    }
}
