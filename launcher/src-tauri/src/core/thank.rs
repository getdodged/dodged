//! «Поблагодарить» (policy §4): a plain transfer of a sum in dollars from
//! 0,5 to 100 000 $, in GRAM at the network rate, to a curator — the payout address
//! of its record, read with proofs — or to a participant of a record — the
//! wallet of a signed offer the book of the record holds, not its author.
//! No text goes with it: the message has an empty body, and it does not come
//! back — a wallet that has never sent anything has no code, and a returnable
//! transfer to it would bounce. The record itself is never the destination —
//! a transfer to it would top it up and stay there.

use crate::core::payment::{curator_payout, payout_ok, NOT_A_WALLET};
use crate::core::sign::{send_after_window, Outgoing, Sent, Window};
use crate::core::wallet_commands::{
    address_shown, dollars, dollars_within, gram, gram_of_dollars, rate_line, wallet_address,
    MAX_PAYMENT, USD,
};
use crate::ton_reads::{self, Freshness};
use crate::work::text;
use dodged_sdk_proto::ids::GameKey;
use num_bigint::BigUint;
use tonlib_core::TonAddress;

/// From 0,5 $ — the transfer makes sense after its fee. Micro-USD₮.
const MIN_THANK: u128 = USD / 2;

/// «Поблагодарить» with `amount` dollars, from [`MIN_THANK`] to
/// [`MAX_PAYMENT`]: the curator of record `game_key` without `wallet`, else the participant
/// `wallet` (`0:` and 64 hex) of its offers. The sent message; nothing is
/// sent before the native window, which names who, the sum and the address.
#[tauri::command]
pub async fn thank(
    game_key: GameKey,
    wallet: Option<String>,
    amount: String,
) -> Result<Sent, String> {
    crate::work::blocking(move || thank_now(game_key, wallet.as_deref(), offered(&amount)?)).await
}

/// `amount` as typed by the window, micro-USD₮, within the limits.
fn offered(amount: &str) -> Result<u128, String> {
    dollars_within(
        amount,
        MIN_THANK,
        MAX_PAYMENT,
        "Сумма благодарности — от 0,5 $.",
        "Сумма благодарности — до 100 000 $.",
    )
}

fn thank_now(game: GameKey, wallet: Option<&str>, usd: u128) -> Result<Sent, String> {
    let payer = wallet_address().ok_or("Войдите в аккаунт, чтобы поблагодарить.")?;
    let (who, payee) = match wallet {
        None => {
            let (id, payout) = curator_payout(game)?;
            (format!("куратора №{id}"), payout)
        }
        Some(raw) => {
            let payee = participant(game, raw)?;
            (format!("участника {}", address_shown(&payee, false)), payee)
        }
    };
    let (nano, old) = priced(usd)?;
    send(game, &payer, &payee, question(&who, usd, nano, old), nano)
}

const NOT_KNOWN: &str = "Этого участника нет среди предложений записи.";

/// The wallet `raw` of a participant of record `game`: in its book of offers
/// ([`crate::sources::offers::known`]) and not an author of the record.
fn participant(game: GameKey, raw: &str) -> Result<TonAddress, String> {
    let state = dodged_core::Paths::state_dir().map_err(text)?;
    let network = ton_reads::family().network_id;
    let authors = || -> Result<Vec<[u8; 32]>, String> {
        let read = ton_reads::configured(game, Freshness::Action).map_err(text)?;
        Ok(crate::sources::offers::authors(&read))
    };
    participant_in(&state, game, network, crate::freshness::unix_now(), raw, authors)
}

/// [`participant`] over the book in `state` and the `authors` of the record,
/// read only for a wallet the book knows.
fn participant_in(
    state: &std::path::Path,
    game: GameKey,
    network: i32,
    now: u64,
    raw: &str,
    authors: impl FnOnce() -> Result<Vec<[u8; 32]>, String>,
) -> Result<TonAddress, String> {
    let wallet = crate::sources::offers::wallet_of(raw).ok_or(NOT_KNOWN)?;
    if !crate::sources::offers::known(state, game, network, now, &wallet) {
        return Err(NOT_KNOWN.to_owned());
    }
    if authors()?.contains(&wallet) {
        return Err("Это кошелёк автора записи.".to_owned());
    }
    Ok(dodged_ton::chain0(wallet))
}

/// nanoGRAM of `usd` at `lastRate` of the network now, and the date of the
/// rate when it is old ([`crate::freshness::old_rate`]).
fn priced(usd: u128) -> Result<(u128, Option<u32>), String> {
    let rate = ton_reads::usd_rate(Freshness::Action).map_err(text)?;
    let old = crate::freshness::old_rate(rate.value.last_at, rate.gen_utime);
    Ok((gram_of_dollars(usd, &rate.value.last_rate)?, old))
}

/// What the native window asks; `send_after_window` adds the sum sent and
/// the address.
fn question(who: &str, usd: u128, nano: u128, old: Option<u32>) -> String {
    let mut lines = vec![format!(
        "Поблагодарить {who}? {} $ ≈ {} GRAM по курсу сети. Перевод без возврата.",
        dollars(&BigUint::from(usd)),
        gram(nano)
    )];
    lines.extend(old.map(rate_line));
    lines.join("\n")
}

/// `nano` from `payer` to `payee` after the window that asks `asked`.
fn send(
    game: GameKey,
    payer: &TonAddress,
    payee: &TonAddress,
    asked: String,
    nano: u128,
) -> Result<Sent, String> {
    let message = transfer(game, payer, payee, nano, ton_reads::payout_allowed)?;
    let hash = send_after_window(Window::Question(&asked), || Ok(vec![message]))?
        .ok_or("Перевод не отправлен: он не подтверждён в окне DODGED.")?;
    Ok(Sent { hash })
}

/// The transfer of `nano` to `payee` with record `game`, or why it is not
/// sent: the payer's own wallet, or an address [`payout_ok`] with `allowed`
/// refuses — the record itself among them.
fn transfer(
    game: GameKey,
    payer: &TonAddress,
    payee: &TonAddress,
    nano: u128,
    allowed: impl FnOnce(&TonAddress) -> anyhow::Result<bool>,
) -> Result<Outgoing, String> {
    if payee == payer {
        return Err("Это ваш кошелёк: перевод себе не отправляется.".into());
    }
    let record = [crate::releases::sale(game)];
    if !payout_ok(payee, Some(payer), &record, allowed).map_err(text)? {
        return Err(NOT_A_WALLET.to_owned());
    }
    plain(payee, nano)
}

/// A plain transfer of `nano` to the wallet `payee`, without a text.
fn plain(payee: &TonAddress, nano: u128) -> Result<Outgoing, String> {
    let empty = tonlib_core::cell::CellBuilder::new().build();
    let body = empty.map_err(text)?;
    Ok(Outgoing {
        dest: payee.clone(),
        value_nanoton: nano,
        body: std::sync::Arc::new(body),
        init: None,
        // A plain transfer to a wallet: it stays even on a wallet without code.
        bounce: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::wallet_commands::GRAM;

    fn account(byte: u8) -> TonAddress {
        TonAddress::new(0, tonlib_core::TonHash::from([byte; 32]))
    }

    /// Any sum in dollars from 0,5 to 100 000 $, however it is typed.
    #[test]
    fn a_thank_you_is_within_limits() {
        for (typed, micro) in [
            ("0,5", USD / 2),
            ("1", USD),
            ("7,25", 29 * USD / 4),
            ("12.50", 25 * USD / 2),
            ("100000", 100_000 * USD),
        ] {
            assert_eq!(offered(typed), Ok(micro));
        }
        for low in ["0.49", "", "-1", "1 $", "1.001"] {
            assert_eq!(
                offered(low),
                Err("Сумма благодарности — от 0,5 $.".to_owned()),
                "{low}"
            );
        }
        assert_eq!(
            offered("100000.01"),
            Err("Сумма благодарности — до 100 000 $.".to_owned())
        );
    }

    /// The window names who, the sum in dollars and its GRAM; an old rate
    /// adds its date.
    #[test]
    fn the_window_says_dollars_and_gram() {
        let one = question("куратора №3", 5 * USD, 2_310_000_000, None);
        assert_eq!(
            one,
            "Поблагодарить куратора №3? 5 $ ≈ 2,31 GRAM по курсу сети. Перевод без возврата."
        );
        let old = question("участника UQ…", 20 * USD, 9 * GRAM, Some(1_794_830_400));
        let lines: Vec<&str> = old.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("Поблагодарить участника UQ…? 20 $ ≈ 9 GRAM"));
        assert_eq!(lines[1], "Курс сети от 16.11.2026.");
        assert_eq!(
            gram_of_dollars(5 * USD, &BigUint::ZERO),
            Err("Курс сети пока не известен: повторите позже.".to_owned())
        );
    }

    /// The transfer carries the sum to the payee and no text; the payer's
    /// own wallet, the record itself and the contracts of the store are
    /// never its destination.
    #[test]
    fn a_thank_you_goes_to_the_payout_address_without_a_text() {
        let (game, payer, payout) = (GameKey([0xc0; 32]), account(0x44), account(0x33));
        let sent = transfer(game, &payer, &payout, GRAM, |_| Ok(true)).unwrap();
        assert_eq!(sent.value_nanoton, GRAM);
        assert_eq!(sent.dest, payout);
        assert_eq!(sent.init, None);
        assert!(!sent.bounce, "a wallet that never sent keeps the transfer");
        let body = &sent.body;
        assert!(
            body.bit_len() == 0 && body.references().is_empty(),
            "no comment"
        );

        let unread = |_: &TonAddress| -> anyhow::Result<bool> { panic!("read") };
        let own = transfer(game, &payer, &payer, GRAM, unread).unwrap_err();
        assert_eq!(own, "Это ваш кошелёк: перевод себе не отправляется.");
        // The record and the payer's VipPass need no read; the rest of the
        // family is the proven read's (`ton_reads::payout_allowed`).
        let pass = ton_reads::family().vip_pass(&payer).unwrap();
        for contract in [account(0xc0), pass] {
            let refused = transfer(game, &payer, &contract, GRAM, unread);
            assert_eq!(refused.unwrap_err(), NOT_A_WALLET);
        }
        let refused = transfer(game, &payer, &payout, GRAM, |_| Ok(false));
        assert_eq!(refused.unwrap_err(), NOT_A_WALLET);
    }

    /// A participant is a wallet the book of the record knows and not its
    /// author; the authors are read only for a known wallet.
    #[test]
    fn a_participant_is_known_and_not_the_author() {
        let state = tempfile::tempdir().unwrap();
        let game = GameKey([0xc0; 32]);
        let network = ton_reads::family().network_id;
        let (member, author) = ([0x33; 32], [0x55; 32]);
        for wallet in [&member, &author] {
            crate::sources::offers::member(state.path(), game, wallet).unwrap();
        }
        let raw = |wallet: [u8; 32]| format!("0:{}", hex::encode(wallet));
        type Authors = fn() -> Result<Vec<[u8; 32]>, String>;
        let of = |wallet: [u8; 32], authors: Authors| {
            participant_in(state.path(), game, network, 1_800_000_000, &raw(wallet), authors)
        };
        let unread: Authors = || panic!("authors read");
        let read: Authors = || Ok(vec![[0x55; 32]]);
        assert_eq!(of([0x44; 32], unread).unwrap_err(), NOT_KNOWN);
        let typed = participant_in(state.path(), game, network, 0, "33", unread);
        assert_eq!(typed.unwrap_err(), NOT_KNOWN);
        assert_eq!(of(author, read).unwrap_err(), "Это кошелёк автора записи.");
        assert_eq!(of(member, read).unwrap(), account(0x33));
    }

    /// Without a wallet nothing is read or asked, for a curator and for a
    /// participant.
    #[test]
    fn a_thank_you_needs_an_account() {
        crate::core::sign::TEST_ANSWER.set(Some(Box::new(|_| panic!("window"))));
        let participant = format!("0:{}", "33".repeat(32));
        for wallet in [None, Some(participant.as_str())] {
            let refused = thank_now(GameKey([0xc0; 32]), wallet, USD).unwrap_err();
            assert!(refused.contains("Войдите в аккаунт"), "{refused}");
        }
    }

    /// The stand of «Поблагодарить» in testnet: 0.02 test GRAM from the
    /// stand's wallet (`%TEMP%\dodged-e2e-wallet`; the first run names it to
    /// fund) to the payout address of the testnet curator fixture
    /// (`catalog/testnet/manifest.json`), through the same checks, window
    /// (printed and confirmed by the stand) and signature as the command. The
    /// sum is below the offered ones and is not read from the rate on purpose:
    /// the stand calls `send` itself.
    /// `cargo test -p dodged testnet_thanks_the_curator -- --ignored --nocapture`
    #[test]
    #[ignore = "real testnet: sends 0.02 test GRAM to the payout address of the testnet curator fixture"]
    fn testnet_thanks_the_curator() -> anyhow::Result<()> {
        use crate::ton_reads::tests::{balance_of, explorer, wait_for};
        const SUM: u128 = GRAM / 50;
        let fixture: serde_json::Value =
            serde_json::from_slice(include_bytes!("../catalog/testnet/manifest.json"))?;
        let curator = GameKey::from_hex(
            fixture["gameKey"]
                .as_str()
                .ok_or_else(|| anyhow::anyhow!("testnet fixture names no gameKey"))?,
        )
        .ok_or_else(|| anyhow::anyhow!("invalid testnet fixture gameKey"))?;
        let payer = crate::core::wallet_commands::tests::e2e_wallet(SUM + GRAM / 20)?;
        let (id, payout) = curator_payout(curator).map_err(anyhow::Error::msg)?;
        println!("curator №{id} pays out to {}", explorer(&payout));
        let before = balance_of(&payout)?;
        let who = format!("куратора №{id}");
        let opening = format!("Поблагодарить {who}?");
        crate::core::sign::TEST_ANSWER.set(Some(Box::new(move |text| {
            println!("---- window ----\n{text}\n----------------");
            assert!(text.starts_with(&opening));
            assert!(text.contains("Отправка: 0,02 GRAM → "));
            Some(())
        })));
        let asked = question(&who, USD / 20, SUM, None);
        let Sent { hash } =
            send(curator, &payer, &payout, asked, SUM).map_err(anyhow::Error::msg)?;
        println!("thank-you sent: message {hash}");
        // The wallet that takes the transfer pays the gas of taking it.
        wait_for("the thank-you", || Ok(balance_of(&payout)? + GRAM / 1000 >= before + SUM))?;
        let came = crate::core::wallet_commands::gram(balance_of(&payout)?.saturating_sub(before));
        println!("payout address: +{came}");
        println!("payer {}", explorer(&payer));
        Ok(())
    }

    /// A stand's wallet that is done (`DODGED_E2E_WALLET`, as [`e2e_wallet`]
    /// names it) gives what it holds above 0.02 GRAM for the fee back to the
    /// testnet wallet `DODGED_RETURN_TO` (the deployer of the family): one plain
    /// transfer through the same window and signature as any send; a wallet
    /// with less is left as it is. For a deployer short of test GRAM.
    /// `DODGED_E2E_WALLET=<dir> DODGED_RETURN_TO=<address> <tests> testnet_returns_the_rest_of_a_stand_wallet --ignored --nocapture`
    ///
    /// [`e2e_wallet`]: crate::core::wallet_commands::tests::e2e_wallet
    #[test]
    #[ignore = "real testnet: sends the balance of a stand's wallet to DODGED_RETURN_TO"]
    fn testnet_returns_the_rest_of_a_stand_wallet() -> anyhow::Result<()> {
        use crate::ton_reads::tests::{balance_of, explorer, wait_for};
        const KEEP: u128 = GRAM / 50;
        let to = dodged_ton::parse_address(&std::env::var("DODGED_RETURN_TO")?)?;
        let payer = crate::core::wallet_commands::tests::e2e_wallet(0)?;
        let balance = balance_of(&payer)?;
        if balance < KEEP + GRAM / 100 {
            println!("nothing to return: {}", gram(balance));
            return Ok(());
        }
        let sum = balance - KEEP;
        crate::core::sign::TEST_ANSWER.set(Some(Box::new(|text| {
            println!("---- window ----\n{text}\n----------------");
            Some(())
        })));
        let asked = "Вернуть остаток кошелька стенда?";
        let hash = send_after_window(Window::Question(asked), || Ok(vec![plain(&to, sum)?]))
            .map_err(|e| anyhow::anyhow!("{e}"))?
            .ok_or_else(|| anyhow::anyhow!("the transfer was not confirmed"))?;
        println!("returned {} to {}: message {hash}", gram(sum), explorer(&to));
        wait_for("the return", || Ok(balance_of(&payer)? < KEEP))?;
        println!("left on the stand's wallet: {}", gram(balance_of(&payer)?));
        Ok(())
    }
}
