//! The one place where the launcher's wallet signs, and the native windows it
//! asks through (their look and layout: `core::window`).
//!
//! A native window is the player's click in the main process: the WebView
//! and a game cannot answer it. [`send_after_window`] is the only function
//! that signs a transaction: for real-money payments (`Window::Payment`,
//! `Window::Question`) it shows the window itself — writing the sum and the
//! address of every message into a question, and verifying a payment's
//! message matches its window — while service gas transactions initiated by
//! an explicit launcher button (`Window::Direct`) sign and send directly.

use crate::core::pause::{self, GameProcess};
use crate::core::payment::{self, Facts};
use crate::core::wallet_commands::{address_shown, covers, gram, wallet, wallet_address};
use crate::core::window::Kind;
use crate::ton_reads::{self, TESTNET};
use dodged_ton::providers::WalletInfo;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Mutex;

/// One message of a wallet transaction: destination, value and body.
pub(crate) use dodged_wallet::Outgoing;

/// «Сообщение отправлено»: the one answer of every command that sends — a
/// purchase, a vote, a thank-you, a message of the publisher. `hash` is the
/// hash of the sent message.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Sent {
    pub hash: String,
}

/// Whether and what a native window asks before [`send_after_window`] signs.
pub(crate) enum Window<'a> {
    /// No native window: service transactions (publishing, record changes,
    /// voting) where the player already pressed the action button in the
    /// launcher and only network gas (excess returns) is attached.
    Direct,
    /// A question: the button of the action and the refusal, which is the
    /// default.
    Question(&'a str),
    /// The payment window of these facts (policy §3), for the launcher or
    /// for the game that asked for the payment.
    Payment(&'a Facts, Option<&'a GameProcess>),
}

/// A native window shown by [`ask`].
enum Ask<'a> {
    Question(&'a str),
    Payment(&'a Facts, Option<&'a GameProcess>),
}

/// Why [`send_after_window`] sent nothing.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SendError {
    /// The window was not shown: a game kept a window on the screen.
    NotShown,
    /// The caller did not give the messages: its own reason.
    Build(String),
    /// Nothing went out: the wallet, its balance, the journal of sends or
    /// the network before the broadcast.
    Send(String),
    /// The broadcast failed with an unknown result: the message may still
    /// land, the journal of sends holds its seqno.
    Unconfirmed(String),
}

impl SendError {
    /// Whether the message may have left the launcher.
    pub(crate) fn maybe_sent(&self) -> bool {
        matches!(self, SendError::Unconfirmed(_))
    }
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SendError::NotShown => pause::NOT_HIDDEN,
            SendError::Build(why) | SendError::Send(why) | SendError::Unconfirmed(why) => why,
        })
    }
}

impl std::error::Error for SendError {}

impl From<SendError> for String {
    fn from(error: SendError) -> Self {
        error.to_string()
    }
}

/// Puts the window of `text` on the screen (`core::window`) and waits for
/// the player. In a test the test answers, by the text.
fn shown(text: &str, kind: Kind) -> bool {
    #[cfg(test)]
    {
        let _ = kind;
        test_answer(text)
    }
    #[cfg(not(test))]
    crate::core::window::show(text, kind)
}

/// Shows `window` and waits for the player: `Ok(false)` is a refusal, an
/// error — a window that was not shown. While it is open every running game
/// is paused and its windows are hidden (policy §1, §3); a game whose
/// windows cannot be hidden leaves the launcher without the window.
fn ask(window: Ask<'_>) -> Result<bool, SendError> {
    let asking = match &window {
        Ask::Question(_) => None,
        Ask::Payment(_, game) => *game,
    };
    let answer = pause::while_games_paused(asking, || match window {
        Ask::Question(text) => shown(text, Kind::Question),
        Ask::Payment(facts, game) => {
            let prompt = payment::prompt(facts, &ton_reads::family().constants, game.is_some());
            shown(&prompt, Kind::Payment)
        }
    });
    answer.ok_or(SendError::NotShown)
}

/// The window text of a question that signs `messages`: `text`, then
/// [`transfers`] of them.
pub(crate) fn question(text: &str, messages: &[Outgoing]) -> String {
    format!("{text}\n\n{}", transfers(messages))
}

/// The sum of `messages`, nanoGRAM.
fn total(messages: &[Outgoing]) -> u128 {
    messages
        .iter()
        .fold(0u128, |sum, m| sum.saturating_add(m.value_nanoton))
}

/// A plain question of the launcher (consent to a game's clipboard right,
/// showing the seed phrase): true is the button of the action. A question
/// that could not be shown over a running game is a refusal.
pub(crate) fn confirm(question: &str) -> bool {
    ask(Ask::Question(question)).unwrap_or_else(|why| {
        eprintln!("{why}");
        false
    })
}

/// A notice of the launcher with one «ОК»: why a payment a game asked for
/// did not start (not enough GRAM, the record is off sale, no network).
/// Nothing is asked and nothing is signed. Like every native window it
/// pauses the running games and hides their windows; over a game that keeps
/// a window on the screen it is not shown.
pub(crate) fn notice(text: &str, game: Option<&GameProcess>) {
    let shown = pause::while_games_paused(game, || shown(text, Kind::Notice));
    if shown.is_none() {
        eprintln!("{}", SendError::NotShown);
    }
}

#[cfg(test)]
thread_local! {
    /// The one test hook: a test answers the windows of its thread in the
    /// player's place, by their text; an unanswered window is refused. A
    /// release build has no such hook.
    pub(crate) static TEST_ANSWER: std::cell::RefCell<Option<Box<dyn FnMut(&str) -> Option<()>>>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn test_answer(text: &str) -> bool {
    TEST_ANSWER.with_borrow_mut(|answer| answer.as_mut().is_some_and(|a| a(text).is_some()))
}

/// One wallet transfer at a time.
static TRANSFER: Mutex<()> = Mutex::new(());

#[derive(Debug, Serialize, Deserialize)]
struct PendingTransfer {
    address: String,
    seqno: u32,
    valid_until: u32,
}

/// The send of messages worth `need` from the proven `wallet`: its balance
/// covers them (`covers`, the check of every send; a payment also checks
/// before its window, `pay.rs`), then the seqno is
/// reserved durably before any send, including a send with an unknown result.
/// The file survives a crash between broadcast and its response. Reuse needs
/// a proven seqno advance, or the same seqno in a block after exact expiry.
fn reserved_transfer(
    path: &Path,
    address: &str,
    wallet: &WalletInfo,
    need: u128,
    valid_until: u32,
    sign: impl FnOnce() -> Result<Vec<u8>, String>,
    send: impl FnOnce(&[u8]) -> Result<String, String>,
) -> Result<String, SendError> {
    if !wallet.signature_allowed {
        let off = "Подпись этого кошелька выключена: отправка невозможна.";
        return Err(SendError::Send(off.to_owned()));
    }
    covers(need, wallet.balance).map_err(SendError::Send)?;
    let (seqno, proven_at) = (wallet.seqno, wallet.proven_at);
    let unsent = SendError::Send;
    let pending = match std::fs::read(path) {
        Ok(bytes) => Some(
            serde_json::from_slice::<PendingTransfer>(&bytes)
                .map_err(|e| unsent(format!("Журнал незавершённой оплаты повреждён: {e}")))?,
        ),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(unsent(format!("Не удалось прочитать журнал оплаты: {e}"))),
    };
    if let Some(pending) = pending {
        if pending.address != address {
            return Err(unsent(
                "Журнал незавершённой отправки относится к другому аккаунту.".to_owned(),
            ));
        }
        if seqno < pending.seqno || (seqno == pending.seqno && proven_at <= pending.valid_until) {
            return Err(unsent("Предыдущая отправка ещё не подтверждена. Дождитесь обновления TON и повторите действие; повторная оплата пока заблокирована.".to_owned()));
        }
    }
    let boc = sign().map_err(unsent)?;
    dodged_core::atomic_json(
        path,
        &PendingTransfer {
            address: address.to_owned(),
            seqno,
            valid_until,
        },
    )
    .map_err(|e| unsent(format!("Не удалось сохранить незавершённую оплату: {e:#}")))?;
    send(&boc).map_err(|e| SendError::Unconfirmed(format!(
        "Результат отправки пока не подтверждён: {e}. Новая оплата заблокирована до обновления TON или истечения срока сообщения."
    )))
}

/// «Отправка: 0,05 GRAM → адрес», a line for every message: what a question
/// says about the transaction, whatever its caller wrote above.
fn transfers(messages: &[Outgoing]) -> String {
    let line = |m: &Outgoing| {
        let dest = address_shown(&m.dest, m.bounce);
        format!("Отправка: {} GRAM → {dest}", gram(m.value_nanoton))
    };
    messages.iter().map(line).collect::<Vec<_>>().join("\n")
}

/// The expiry of a message signed at `now`: a minute by the clock of this
/// computer. A clock half a minute or more behind the proven wallet state
/// would leave the message too little of it to land: nothing is signed then.
fn valid_until(now: u64, proven_at: u32) -> Result<u32, SendError> {
    const LIVES: u32 = 60;
    let behind = i64::from(proven_at) - i64::try_from(now).unwrap_or(i64::MAX);
    if behind >= i64::from(LIVES / 2) {
        let clock = dodged_ton::lite::pool::ReadError::Clock { skew: -behind };
        return Err(SendError::Send(clock.to_string()));
    }
    let now = u32::try_from(now).map_err(|e| SendError::Send(e.to_string()))?;
    Ok(now.saturating_add(LIVES))
}

/// The one place where the launcher's wallet signs a transaction. For
/// `Window::Question` and `Window::Payment` it shows the native window
/// itself, and the window names what is sent; for `Window::Direct` it skips
/// the window and signs directly. A question is asked after `messages` are
/// built and ends with [`transfers`] of them. A payment window shows the
/// exact sum of its facts to send; its message is built after the yes (the
/// window may outlive an invoice) and must go to the destination of the
/// facts — the record, or the UsdRate for a price in dollars (`Facts::dest`)
/// — with that sum (`payment::names`). Then the proven balance must cover
/// the messages and the wallet fee (`covers`; questions and payments also
/// check it before their window), and one wallet transaction with the proven
/// seqno and `wallet_id` is signed and sent (liteservers, then TON Center,
/// then TonAPI). Returns the message hash; `Ok(None)` — the player refused,
/// nothing was signed or sent; an error names the step that failed
/// ([`SendError`]).
pub(crate) fn send_after_window(
    window: Window<'_>,
    messages: impl FnOnce() -> Result<Vec<Outgoing>, String>,
) -> Result<Option<String>, SendError> {
    let messages = match window {
        Window::Direct => messages().map_err(SendError::Build)?,
        Window::Question(text) => {
            let messages = messages().map_err(SendError::Build)?;
            // A yes the proven balance cannot pay is not asked (22.11; a
            // payment checks it before its window too). Without an account
            // the wallet step after the window says so.
            if let Some(address) = wallet_address() {
                let balance = ton_reads::proven_balance(&address)
                    .map_err(|e| SendError::Send(format!("{e:#}")))?;
                covers(total(&messages), balance).map_err(SendError::Send)?;
            }
            let asked = question(text, &messages);
            if !ask(Ask::Question(&asked))? {
                return Ok(None);
            }
            messages
        }
        Window::Payment(facts, game) => {
            if !ask(Ask::Payment(facts, game))? {
                return Ok(None);
            }
            let messages = messages().map_err(SendError::Build)?;
            if !matches!(&messages[..], [one] if payment::names(facts, one)) {
                let differs = "Оплата не отправлена: сообщение расходится с окном оплаты.";
                return Err(SendError::Send(differs.to_owned()));
            }
            messages
        }
    };
    // After the player's yes: the wallet, its balance, the journal of sends,
    // the network.
    let need = total(&messages);
    let unsent = SendError::Send;
    let store = wallet().ok_or_else(|| unsent("Кошелёк недоступен: войдите в аккаунт.".into()))?;
    let _serial = TRANSFER
        .lock()
        .map_err(|_| unsent("Отправка оплаты недоступна".into()))?;
    let address = store
        .chain_address(TESTNET)
        .map_err(|e| unsent(e.to_string()))?;
    let proven = ton_reads::wallet_proven(&address).map_err(|e| unsent(format!("{e:#}")))?;
    let wallet = proven.value;
    let wallet_id = match wallet.version {
        Some(_) => wallet.wallet_id,
        None => store
            .default_wallet_id(TESTNET)
            .map_err(|e| unsent(e.to_string()))?,
    };
    // One journal per account: a pending send of another account (an earlier
    // one, or the e2e stand's) neither blocks this one nor is overwritten.
    let state = dodged_core::Paths::state_dir().map_err(|e| unsent(format!("{e:#}")))?;
    let path = state.join(format!(
        "wallet-pending-{}-{}.json",
        ton_reads::network_name(),
        address.replace(':', "_")
    ));
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| unsent(e.to_string()))?
        .as_secs();
    let valid_until = valid_until(now, wallet.proven_at)?;
    let sent = reserved_transfer(
        &path,
        &address,
        &wallet,
        need,
        valid_until,
        || {
            store
                .sign_transfer_until(&messages, wallet.seqno, wallet_id, valid_until)
                .map_err(|e| e.to_string())
        },
        |boc| ton_reads::send(boc).map_err(|e| format!("{e:#}")),
    );
    if quoted(&messages, &ton_reads::family().usd_rate.address, &sent) {
        super::keeper::flush_after_quote();
    }
    sent.map(Some)
}

/// Whether `sent` may have carried a `Quote` — a message of `messages` to
/// the UsdRate `usd_rate` that went or may have gone: then the keeper looks
/// again when its request may be flushed (`flush_after_quote`), so a silent
/// source delays the payment by `EARLY_TTL` (`PENDING_TTL` when the votes
/// give no rate) and not by the hourly pass.
fn quoted(
    messages: &[Outgoing],
    usd_rate: &tonlib_core::TonAddress,
    sent: &Result<String, SendError>,
) -> bool {
    let maybe = sent.as_ref().map_or_else(SendError::maybe_sent, |_| true);
    maybe && messages.iter().any(|m| m.dest == *usd_rate)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A deployed wallet at `seqno`, proven at `proven_at`, with 1 GRAM.
    fn proven(seqno: u32, proven_at: u32) -> WalletInfo {
        WalletInfo {
            proven_at,
            version: None,
            balance: crate::core::wallet_commands::GRAM,
            seqno,
            wallet_id: 0,
            public_key: [0; 32],
            signature_allowed: true,
        }
    }

    /// A wallet with signed messages turned off refuses whatever is signed:
    /// nothing is signed, sent or written.
    #[test]
    fn a_wallet_without_signatures_sends_nothing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("pending.json");
        let off = WalletInfo {
            signature_allowed: false,
            ..proven(7, 100)
        };
        let refused = reserved_transfer(
            &path,
            "0:own",
            &off,
            0,
            160,
            || panic!("signed for a wallet without signatures"),
            |_| panic!("sent"),
        )
        .unwrap_err();
        assert!(!refused.maybe_sent() && refused.to_string().contains("выключена"));
        assert!(!path.exists());
    }

    /// A message lives a minute by this computer's clock; a clock half a
    /// minute behind the proven wallet state would sign one about to expire
    /// in TON. A few seconds behind is the usual clock and signs.
    #[test]
    fn a_clock_behind_the_chain_signs_nothing() {
        assert_eq!(valid_until(1_000, 1_000), Ok(1_060));
        assert_eq!(valid_until(1_000, 900), Ok(1_060));
        assert_eq!(valid_until(1_000, 1_005), Ok(1_060));
        assert_eq!(valid_until(1_000, 1_029), Ok(1_060));
        assert!(valid_until(1_000, 1_030).is_err());
        let behind = valid_until(1_000, 1_120).unwrap_err();
        assert!(!behind.maybe_sent());
        assert!(behind.to_string().contains("проверьте время"), "{behind}");
        assert!(behind.to_string().contains("120"), "{behind}");
    }

    /// A balance short of the messages and the wallet fee stops the send
    /// before anything is signed or written: nothing left the launcher.
    #[test]
    fn a_short_balance_sends_nothing_and_writes_no_journal() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("pending.json");
        let short = reserved_transfer(
            &path,
            "0:own",
            &proven(7, 100),
            crate::core::wallet_commands::GRAM,
            160,
            || panic!("signed without the balance"),
            |_| panic!("sent without the balance"),
        )
        .unwrap_err();
        assert!(!short.maybe_sent());
        assert!(
            short.to_string().starts_with("Недостаточно GRAM"),
            "{short}"
        );
        assert!(!path.exists());
    }

    #[test]
    fn pending_seqno_survives_unknown_send_and_restart_until_proven_resolution() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("pending.json");
        let first = reserved_transfer(
            &path,
            "0:own",
            &proven(7, 100),
            0,
            160,
            || Ok(vec![1]),
            |_| Err("connection lost after write".into()),
        );
        let first = first.unwrap_err();
        assert!(first.maybe_sent() && first.to_string().contains("не подтверждён"));
        let saved: PendingTransfer =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!((saved.seqno, saved.valid_until), (7, 160));
        // Each invocation reloads disk, just as a restarted process does.
        for (seqno, shard_time) in [(7, 100), (7, 160), (6, 1000)] {
            assert!(reserved_transfer(
                &path,
                "0:own",
                &proven(seqno, shard_time),
                0,
                1060,
                || panic!("pending sequence number signed again"),
                |_| panic!("sent again")
            )
            .is_err());
        }
        // The old message can no longer land at this proven shard time.
        assert_eq!(
            reserved_transfer(
                &path,
                "0:own",
                &proven(7, 161),
                0,
                221,
                || Ok(vec![2]),
                |_| Ok("second".into())
            )
            .unwrap(),
            "second"
        );
        // Seqno advancement resolves pending even before its expiry.
        assert_eq!(
            reserved_transfer(
                &path,
                "0:own",
                &proven(8, 170),
                0,
                230,
                || Ok(vec![3]),
                |_| Ok("third".into())
            )
            .unwrap(),
            "third"
        );
    }

    #[test]
    fn pending_is_committed_before_broadcast_and_invalid_journal_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("pending.json");
        reserved_transfer(
            &path,
            "own",
            &proven(0, 1),
            0,
            61,
            || Ok(vec![1]),
            |_| {
                let pending: PendingTransfer =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                assert_eq!((pending.seqno, pending.valid_until), (0, 61));
                Ok("sent".into())
            },
        )
        .unwrap();
        assert!(reserved_transfer(
            &path,
            "another",
            &proven(2, 100),
            0,
            160,
            || panic!("wrong account"),
            |_| panic!("wrong account")
        )
        .is_err());
        std::fs::write(&path, b"broken journal").unwrap();
        assert!(reserved_transfer(
            &path,
            "own",
            &proven(1, 100),
            0,
            160,
            || panic!("corrupt pending must not be discarded"),
            |_| panic!("send")
        )
        .is_err());
        let invalid = root.path().join("missing-parent/pending.json");
        assert!(reserved_transfer(
            &invalid,
            "own",
            &proven(0, 1),
            0,
            61,
            || Ok(vec![1]),
            |_| panic!("broadcast before durable reservation")
        )
        .is_err());
    }

    /// A message to the UsdRate that went, or may have gone, asks for the
    /// extra `Flush` pass; one surely not sent, or to another address, not.
    #[test]
    fn a_quote_that_may_have_gone_asks_for_a_flush() {
        let usd_rate = tonlib_core::TonAddress::new(0, tonlib_core::TonHash::from([0x71; 32]));
        let other = tonlib_core::TonAddress::new(0, tonlib_core::TonHash::from([0x72; 32]));
        let to = |a: &tonlib_core::TonAddress| Outgoing {
            dest: a.clone(),
            value_nanoton: 1,
            body: std::sync::Arc::new(tonlib_core::cell::CellBuilder::new().build().unwrap()),
            init: None,
            bounce: true,
        };
        let quote = [to(&other), to(&usd_rate)];
        let went: Result<String, SendError> = Ok("hash".into());
        let maybe = Err(SendError::Unconfirmed("lost".into()));
        assert!(quoted(&quote, &usd_rate, &went));
        assert!(quoted(&quote, &usd_rate, &maybe));
        let unsent = Err(SendError::Send("no".into()));
        assert!(!quoted(&quote, &usd_rate, &unsent));
        assert!(!quoted(&[to(&other)], &usd_rate, &went));
    }

    /// `Window::Direct` skips the native window and proceeds straight to the
    /// wallet; `Window::Question` appends `transfers` and confirms in one click.
    #[test]
    fn direct_sends_without_a_window_and_questions_confirm_in_one_click() {
        use crate::core::wallet_commands::{parse_gram, GRAM};
        let to = |value_nanoton| Outgoing {
            dest: tonlib_core::TonAddress::new(0, tonlib_core::TonHash::from([0x42; 32])),
            value_nanoton,
            body: std::sync::Arc::new(tonlib_core::cell::CellBuilder::new().build().unwrap()),
            init: None,
            bounce: false,
        };
        let asked = question("Отправить?", &[to(3 * GRAM)]);
        assert!(
            asked.starts_with("Отправить?\n\nОтправка: 3 GRAM → "),
            "{asked}"
        );
        // `Window::Direct` never opens a native window.
        TEST_ANSWER.set(Some(Box::new(|_| panic!("direct send opened a window"))));
        let no_wallet = send_after_window(Window::Direct, || Ok(vec![to(GRAM / 20)]));
        assert!(
            no_wallet.unwrap_err().to_string().contains("Кошелёк"),
            "direct send reaches wallet lookup directly"
        );
        // `Window::Question`: refusal sends nothing.
        TEST_ANSWER.set(Some(Box::new(|_| None)));
        let refused = send_after_window(Window::Question("Отправить?"), || {
            Ok(vec![to(GRAM / 20)])
        });
        assert!(matches!(refused, Ok(None)));
        for (entered, nano) in [
            ("2", Some(2 * GRAM)),
            (" 0.25 ", Some(GRAM / 4)),
            ("0,25", Some(GRAM / 4)),
            (".5", Some(GRAM / 2)),
            ("2.000000001", Some(2 * GRAM + 1)),
            ("2.0000000001", None),
            ("1e9", None),
            ("-1", None),
            ("", None),
            (".", None),
            ("1 GRAM", None),
        ] {
            assert_eq!(parse_gram(entered), nano, "{entered:?}");
        }
    }

    #[test]
    fn transfers_formats_destinations_for_the_build_network() {
        let addr = tonlib_core::TonAddress::new(0, tonlib_core::TonHash::from([0x42; 32]));
        let line = transfers(&[Outgoing {
            dest: addr.clone(),
            value_nanoton: 50_000_000,
            body: std::sync::Arc::new(tonlib_core::cell::CellBuilder::new().build().unwrap()),
            init: None,
            bounce: true,
        }]);
        assert_eq!(
            line,
            format!("Отправка: 0,05 GRAM → {}", address_shown(&addr, true))
        );
    }
}
