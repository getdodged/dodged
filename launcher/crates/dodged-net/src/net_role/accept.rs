//! `Request::Accept` of the role loop ([`Accepting`]): the objects the main
//! process laid out in the `staging` folder of the store are checked off the
//! loop, [`PARALLEL`] at once, and each is answered by `Accepted` or
//! `Refused`. Downloads and serving go on meanwhile.

use std::{
    collections::BTreeSet,
    io::{self, BufWriter, Write},
    sync::Arc,
};

use dodged_ipc::{write_frame, AcceptObject, Event, Fault, Message, Refusal, MAX_ACCEPT_OBJECTS};
use tokio::sync::mpsc::{channel, Receiver, Sender};

use crate::{ObjectId, PackStore};

use super::send_error;

/// Objects read and hashed at once; the others wait.
const PARALLEL: usize = 2;
/// Objects that wait for their check or are checked; one more is refused as
/// [`Refusal::Busy`], and so is an object named again while it is checked.
const MAX_PENDING: usize = 4 * MAX_ACCEPT_OBJECTS;

/// The end of the check of one object, sent to the role loop.
pub(super) struct Checked {
    request_id: u64,
    hash: [u8; 32],
    /// The `Start` the object was checked under ([`Accepting::session`]).
    session: u64,
    result: Result<(), Refusal>,
}

pub(super) struct Accepting {
    /// The objects that wait for their check or are checked: one check of
    /// an object at a time, and no more than [`MAX_PENDING`] of them.
    pending: BTreeSet<[u8; 32]>,
    /// Counts `Start`: an object checked into the store of an earlier
    /// session is not in the store that serves now.
    session: u64,
    slots: Arc<tokio::sync::Semaphore>,
    checked: Sender<Checked>,
}

impl Accepting {
    pub(super) fn new() -> (Self, Receiver<Checked>) {
        let (checked, inbox) = channel(16);
        let accepting = Self {
            pending: BTreeSet::new(),
            session: 0,
            slots: Arc::new(tokio::sync::Semaphore::new(PARALLEL)),
            checked,
        };
        (accepting, inbox)
    }

    /// A new `Start`: its store is another one.
    pub(super) fn new_session(&mut self) {
        self.session += 1;
    }

    /// `Request::Accept`: every object is answered, now with a refusal or
    /// after its check ([`Self::checked`]). A list longer than the request
    /// allows is refused whole.
    pub(super) fn start(
        &mut self,
        output: &mut BufWriter<impl io::Write>,
        store: Option<&PackStore>,
        request_id: u64,
        objects: Vec<AcceptObject>,
        library: u32,
    ) -> anyhow::Result<()> {
        if objects.len() > MAX_ACCEPT_OBJECTS {
            return send_error(output, Fault::BadRequest, &"too many objects to accept");
        }
        for AcceptObject { hash, size } in objects {
            let refusal = match store {
                None => Some(Refusal::NotStarted),
                Some(_) if size == 0 || size > dodged_package::MAX_OBJECT_BYTES => {
                    Some(Refusal::WrongSize)
                }
                Some(_) if self.pending.len() >= MAX_PENDING || self.pending.contains(&hash) => {
                    Some(Refusal::Busy)
                }
                Some(_) => None,
            };
            let (Some(store), None) = (store, refusal) else {
                let reason = refusal.unwrap_or(Refusal::NotStarted);
                answer(output, request_id, hash, Err(reason))?;
                continue;
            };
            self.pending.insert(hash);
            let (store, slots) = (store.clone(), self.slots.clone());
            let (checked, session) = (self.checked.clone(), self.session);
            tokio::spawn(async move {
                let _slot = slots.acquire_owned().await;
                let adopt = move || store.adopt_in(library, ObjectId::from_bytes(hash), size);
                let result = tokio::task::spawn_blocking(adopt).await;
                let result = result.unwrap_or(Err(Refusal::Store));
                let checked = checked.send(Checked {
                    request_id,
                    hash,
                    session,
                    result,
                });
                let _ = checked.await;
            });
        }
        Ok(())
    }

    /// The check of an object ended: it is answered, and an accepted one is
    /// an object of the role.
    pub(super) fn checked(
        &mut self,
        output: &mut BufWriter<impl io::Write>,
        objects: &mut BTreeSet<[u8; 32]>,
        checked: Checked,
    ) -> anyhow::Result<()> {
        self.pending.remove(&checked.hash);
        let current = checked.session == self.session;
        let result = checked.result.and(match current {
            true => Ok(()),
            false => Err(Refusal::NotStarted),
        });
        if result.is_ok() {
            objects.insert(checked.hash);
        }
        answer(output, checked.request_id, checked.hash, result)
    }
}

fn answer(
    output: &mut BufWriter<impl io::Write>,
    request_id: u64,
    hash: [u8; 32],
    result: Result<(), Refusal>,
) -> anyhow::Result<()> {
    let event = match result {
        Ok(()) => Event::Accepted { request_id, hash },
        Err(reason) => Event::Refused {
            request_id,
            hash,
            reason,
        },
    };
    write_frame(output, &Message::Event(event))?;
    output.flush()?;
    Ok(())
}
