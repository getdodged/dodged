//! The start with Windows: one value of this user under
//! `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`, named after the
//! launcher (`DODGED`; a testnet build has its own, the name comes from
//! `main`) — the path of the running EXE in quotes and `--background` (the
//! window stays in the tray). No administrator, no service, no scheduled task.
//!
//! The choice of the player is kept in `state/autostart.json`: `on` or
//! `off`; no file — he has not chosen. The entry is put by default once, at
//! the first account of this computer, and never again after `off`. At every
//! start an entry that points elsewhere (the EXE was moved, a new version
//! took its place) is rewritten to the running EXE.
//!
//! [`plan`] decides, pure; [`Run`] is the registry behind a small trait, so
//! that the tests use a key of their own, not the real `Run`.

use crate::registry;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const FILE: &str = "autostart.json";

/// What the player chose in the settings.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Choice {
    On,
    Off,
}

#[derive(Default, Deserialize, Serialize)]
struct Saved {
    choice: Option<Choice>,
}

/// What the settings show.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Status {
    pub enabled: bool,
}

/// The value of the entry for `exe`.
pub fn entry(exe: &Path) -> String {
    format!("\"{}\" --background", exe.display())
}

/// What a start or a new account does with the entry.
#[derive(Debug, Eq, PartialEq)]
pub struct Plan {
    /// Write the wanted value.
    pub write: bool,
    /// The choice to keep: the default of the first account counts as `on`.
    pub remember: Option<Choice>,
}

/// `choice` — the saved one; `account` — this computer has an account;
/// `current` — the value in the registry; `wanted` — [`entry`] of the
/// running EXE.
pub fn plan(choice: Option<Choice>, account: bool, current: Option<&str>, wanted: &str) -> Plan {
    let nothing = Plan {
        write: false,
        remember: None,
    };
    match (choice, current) {
        // Switched off: an entry that somebody else wrote is not ours.
        (Some(Choice::Off), _) => nothing,
        // An entry is there: it follows the running EXE.
        (choice, Some(current)) => Plan {
            write: current != wanted,
            remember: (choice.is_none() && account).then_some(Choice::On),
        },
        // No entry, no choice, the first account: the default.
        (None, None) if account => Plan {
            write: true,
            remember: Some(Choice::On),
        },
        // No entry that the player did not remove himself.
        (_, None) => nothing,
    }
}

/// The value of the launcher in the registry.
pub trait Run {
    fn read(&self) -> Option<String>;
    fn write(&self, value: &str) -> std::io::Result<()>;
    fn remove(&self) -> std::io::Result<()>;
}

/// The value `name` under `HKCU\<key>`.
pub struct Registry {
    key: String,
    name: &'static str,
}

impl Registry {
    /// The value `name` of the `Run` key of Windows.
    pub fn windows(name: &'static str) -> Self {
        Self {
            key: RUN_KEY.to_owned(),
            name,
        }
    }
}

impl Run for Registry {
    fn read(&self) -> Option<String> {
        registry::read(&self.key, self.name)
    }
    fn write(&self, value: &str) -> std::io::Result<()> {
        registry::write(&self.key, self.name, value)
    }
    fn remove(&self) -> std::io::Result<()> {
        registry::remove(&self.key, self.name)
    }
}

/// An unreadable file is `off`: the registry is not written without a clear
/// permission.
fn read_choice(state: &Path) -> Option<Choice> {
    match std::fs::read(state.join(FILE)) {
        Ok(bytes) => Some(
            serde_json::from_slice::<Saved>(&bytes)
                .map_or(Choice::Off, |saved| saved.choice.unwrap_or(Choice::Off)),
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(Choice::Off),
    }
}

fn save_choice(state: &Path, choice: Choice) -> anyhow::Result<()> {
    dodged_core::atomic_json(
        &state.join(FILE),
        &Saved {
            choice: Some(choice),
        },
    )
}

fn apply_with(run: &dyn Run, state: &Path, exe: &Path, account: bool) -> anyhow::Result<()> {
    let wanted = entry(exe);
    let current = run.read();
    let plan = plan(read_choice(state), account, current.as_deref(), &wanted);
    if plan.write {
        run.write(&wanted)?;
    }
    if let Some(choice) = plan.remember {
        save_choice(state, choice)?;
    }
    Ok(())
}

fn status_with(run: &dyn Run) -> Status {
    Status {
        enabled: run.read().is_some(),
    }
}

fn set_with(run: &dyn Run, state: &Path, exe: &Path, enabled: bool) -> anyhow::Result<Status> {
    if enabled {
        run.write(&entry(exe))?;
    } else {
        run.remove()?;
    }
    save_choice(state, if enabled { Choice::On } else { Choice::Off })?;
    Ok(status_with(run))
}

/// The state of the start with Windows for the commands and for `main`.
#[derive(Clone)]
pub struct Autostart {
    /// `state/` of the data folder.
    state: Option<PathBuf>,
    /// A portable copy does not put itself there (`setup::portable`).
    portable: bool,
    /// The value of this launcher under `Run` (`ton_reads::INSTANCE`).
    name: &'static str,
}

impl Autostart {
    pub fn new(state: Option<PathBuf>, portable: bool, name: &'static str) -> Self {
        Self {
            state,
            portable,
            name,
        }
    }

    fn folder(&self) -> Result<&Path, String> {
        self.state
            .as_deref()
            .ok_or_else(|| "Папка состояния недоступна".to_owned())
    }

    pub fn status(&self) -> Status {
        status_with(&Registry::windows(self.name))
    }

    pub fn set(&self, enabled: bool) -> Result<Status, String> {
        let exe = std::env::current_exe().map_err(|error| error.to_string())?;
        set_with(&Registry::windows(self.name), self.folder()?, &exe, enabled)
            .map_err(|error| format!("{error:#}"))
    }

    /// At every start and when an account is made or imported: the default
    /// of the first account and the path of the entry. A development build
    /// leaves the registry of its developer alone, a portable copy that of
    /// the installed one.
    pub fn apply(&self, account: bool) {
        if cfg!(debug_assertions) || self.portable {
            return;
        }
        let (Ok(state), Ok(exe)) = (self.folder(), std::env::current_exe()) else {
            return;
        };
        if let Err(error) = apply_with(&Registry::windows(self.name), state, &exe, account) {
            eprintln!("autostart: {error:#}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const EXE: &str = r"C:\Games\dodged.exe";
    const WANTED: &str = r#""C:\Games\dodged.exe" --background"#;

    #[test]
    fn the_entry_is_the_quoted_path_and_the_background_flag() {
        assert_eq!(entry(Path::new(EXE)), WANTED);
        assert_eq!(
            entry(Path::new(r"C:\Users\Иван Петров\Загрузки\dodged.exe")),
            r#""C:\Users\Иван Петров\Загрузки\dodged.exe" --background"#
        );
    }

    #[test]
    fn the_plan_puts_the_default_once_and_follows_the_exe() {
        let on = |write, remember| Plan { write, remember };
        let stale = Some(r#""C:\Old\dodged.exe" --background"#);
        // The first account, nothing chosen, no entry: the default.
        assert_eq!(
            plan(None, true, None, WANTED),
            on(true, Some(Choice::On))
        );
        // Without an account nothing is put.
        assert_eq!(plan(None, false, None, WANTED), on(false, None));
        // Chosen `on`, and the entry is gone: the player or a cleaner removed
        // it, it does not come back by itself.
        assert_eq!(plan(Some(Choice::On), true, None, WANTED), on(false, None));
        // `off` is final, whatever the registry holds.
        assert_eq!(plan(Some(Choice::Off), true, None, WANTED), on(false, None));
        assert_eq!(plan(Some(Choice::Off), true, stale, WANTED), on(false, None));
        // An entry of another path is rewritten; the same one is left.
        assert_eq!(
            plan(Some(Choice::On), true, stale, WANTED),
            on(true, None)
        );
        assert_eq!(
            plan(Some(Choice::On), true, Some(WANTED), WANTED),
            on(false, None)
        );
        // Even before an account: the entry exists, so it follows the EXE.
        assert_eq!(plan(None, false, stale, WANTED), on(true, None));
        // An entry from before the choice is taken as `on` with the account.
        assert_eq!(
            plan(None, true, Some(WANTED), WANTED),
            on(false, Some(Choice::On))
        );
    }

    #[derive(Default)]
    struct Memory(RefCell<Option<String>>);

    impl Run for Memory {
        fn read(&self) -> Option<String> {
            self.0.borrow().clone()
        }
        fn write(&self, value: &str) -> std::io::Result<()> {
            *self.0.borrow_mut() = Some(value.to_owned());
            Ok(())
        }
        fn remove(&self) -> std::io::Result<()> {
            *self.0.borrow_mut() = None;
            Ok(())
        }
    }

    #[test]
    fn the_first_account_enables_and_off_stays_off_through_moves() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let (state, run) = (dir.path(), Memory::default());
        let (here, moved) = (Path::new(EXE), Path::new(r"D:\Elsewhere\dodged.exe"));

        // A start before any account touches nothing.
        apply_with(&run, state, here, false)?;
        assert_eq!(run.read(), None);
        assert_eq!(read_choice(state), None);

        // The account is made: the entry is put and remembered.
        apply_with(&run, state, here, true)?;
        assert_eq!(run.read().as_deref(), Some(WANTED));
        assert_eq!(read_choice(state), Some(Choice::On));
        assert_eq!(status_with(&run), Status { enabled: true });

        // The EXE moves: the next start rewrites the path.
        apply_with(&run, state, moved, true)?;
        assert_eq!(
            run.read().as_deref(),
            Some(r#""D:\Elsewhere\dodged.exe" --background"#)
        );

        // The player switches it off: gone, and no start brings it back.
        assert_eq!(set_with(&run, state, moved, false)?, Status { enabled: false });
        assert_eq!(read_choice(state), Some(Choice::Off));
        apply_with(&run, state, here, true)?;
        apply_with(&run, state, here, true)?;
        assert_eq!(run.read(), None);

        // And on again by his hand.
        assert_eq!(set_with(&run, state, here, true)?, Status { enabled: true });
        assert_eq!(run.read().as_deref(), Some(WANTED));
        assert_eq!(read_choice(state), Some(Choice::On));
        Ok(())
    }

    #[test]
    fn an_unreadable_choice_counts_as_off() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join(FILE), b"not json")?;
        let run = Memory::default();
        apply_with(&run, dir.path(), Path::new(EXE), true)?;
        assert_eq!(run.read(), None);
        Ok(())
    }

    /// `HKCU\Software\DODGEDTest-<pid>`, removed at the end: the real `Run`
    /// key is not touched.
    struct TestKey(String);

    impl Drop for TestKey {
        fn drop(&mut self) {
            registry::remove_tree(&self.0);
        }
    }

    #[test]
    fn the_registry_holds_the_value_on_a_key_of_the_test() -> anyhow::Result<()> {
        const NAME: &str = "DODGED-testnet";
        let key = TestKey(format!(r"Software\DODGEDTest-{}", std::process::id()));
        let run = Registry {
            key: key.0.clone(),
            name: NAME,
        };
        let dir = tempfile::tempdir()?;
        assert_eq!(run.read(), None);
        // Removing what is not there is not an error.
        run.remove()?;

        // A launcher writes and reads only its own value: another one's
        // beside it stays.
        registry::write(&key.0, "DODGED", "the mainnet launcher")?;
        apply_with(&run, dir.path(), Path::new(EXE), true)?;
        assert_eq!(registry::read(&key.0, NAME).as_deref(), Some(WANTED));
        assert_eq!(status_with(&run), Status { enabled: true });
        set_with(&run, dir.path(), Path::new(EXE), false)?;
        assert_eq!(status_with(&run), Status { enabled: false });
        assert_eq!(registry::read(&key.0, "DODGED").as_deref(), Some("the mainnet launcher"));
        apply_with(&run, dir.path(), Path::new(EXE), true)?;
        set_with(&run, dir.path(), Path::new(EXE), true)?;
        // A path with spaces and Cyrillic survives the round trip.
        let odd = Path::new(r"C:\Users\Иван Петров\Загрузки\dodged.exe");
        apply_with(&run, dir.path(), odd, true)?;
        assert_eq!(run.read().as_deref(), Some(entry(odd).as_str()));

        set_with(&run, dir.path(), odd, false)?;
        assert_eq!(run.read(), None);
        assert_eq!(read_choice(dir.path()), Some(Choice::Off));

        let name = key.0.clone();
        drop(key);
        assert_eq!(registry::read(&name, NAME), None);
        Ok(())
    }
}
