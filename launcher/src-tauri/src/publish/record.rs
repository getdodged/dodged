//! The record in TON: the terms the developer types, the `Register` and
//! `Publish` messages with their questions, and the one way a message leaves —
//! by a link or through `send_after_window`. A change of an existing record
//! is in `change`.

use super::draft::Registering;
use crate::core::{
    address_shown, dollars, grams, parse_dollars, send_after_window, Outgoing, Sent, Window,
};
use crate::releases;
use crate::ton_reads::TESTNET;
use anyhow::{anyhow, ensure, Context, Result};
use dodged_package::Hash;
use dodged_sdk_proto::ids::GameKey;
use dodged_ton::body::{self, Keys};
use dodged_ton::read::GameMutable;
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use tonlib_core::cell::ArcCell;
use tonlib_core::TonAddress;

/// Records after the count read before a `Register` that are looked at to
/// find the new one: others may register at the same time.
const FIND_WINDOW: u64 = 64;

/// The terms of a new record, as the developer types them: a key left empty
/// is the launcher's wallet.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeysForm {
    pub publisher: String,
    pub guardian: String,
    pub payout: String,
    /// The price in dollars, decimal; empty or 0 — free.
    #[serde(default)]
    pub price_usd: String,
    /// 64 hex digits; empty — invoices off.
    #[serde(default)]
    pub invoice_key: String,
}

/// Parsed terms of a `Register`.
#[derive(Clone, Debug)]
pub(super) struct Terms {
    pub(super) keys: Keys,
    /// The fallback price in GRAM ([`fallback`]); 0 — free.
    pub(super) price: BigUint,
    /// micro-USD₮; 0 — free.
    pub(super) price_usd: BigUint,
    pub(super) invoice_key: BigUint,
}

pub(super) fn address(what: &str, text: &str) -> Result<TonAddress> {
    let address =
        dodged_ton::parse_address(text.trim()).with_context(|| format!("{what}: не адрес TON"))?;
    ensure!(
        address.workchain == 0,
        "{what}: адрес в цепи 0 (EQ…/UQ…)"
    );
    Ok(address)
}

/// A price in dollars as typed (`4,99`, `5`; empty — 0) in micro-USD₮.
pub(super) fn micro_usd(text: &str) -> Result<BigUint> {
    if text.trim().is_empty() {
        return Ok(BigUint::ZERO);
    }
    parse_dollars(text, 6)
        .map(BigUint::from)
        .context("цена — число долларов, например 0 или 4,99")
}

/// The fallback price in GRAM of `usd` micro-USD₮ (protocol §3.14): the
/// dollars at `rate` (`lastRate` of the UsdRate, read with proofs), rounded
/// up as `usdToGram` rounds; 0 for a free record. `rate` is read only for a
/// price above 0.
pub(super) fn fallback(usd: &BigUint, rate: impl FnOnce() -> Result<BigUint>) -> Result<BigUint> {
    if *usd == BigUint::ZERO {
        return Ok(BigUint::ZERO);
    }
    dodged_ton::usd_rate::gram_at(usd, &rate()?)
        .context("курс сети ещё не известен: цену в долларах задать нельзя, попробуйте позже")
}

/// A price as the native windows say it: «5 $; без курса сети — 1,7 GRAM»,
/// a price in GRAM only, or «бесплатно».
pub(super) fn priced(usd: &BigUint, price: &BigUint) -> String {
    match (*usd == BigUint::ZERO, *price == BigUint::ZERO) {
        (true, true) => "бесплатно".to_owned(),
        (true, false) => format!("{} GRAM", grams(price)),
        (false, _) => format!("{} $; без курса сети — {} GRAM", dollars(usd), grams(price)),
    }
}

/// The fallback price in GRAM fell behind `rate`: the dollars `usd` are out
/// of the corridor of `usdToGram` (a payment pays the bound, not the
/// dollars), or `price` is above the ceiling of a payment at `rate` (without
/// a rate of the network the payment is refused, 409). Never for a price in
/// GRAM only or without a rate.
pub(super) fn off_rate(usd: &BigUint, price: &BigUint, rate: &BigUint) -> bool {
    use dodged_ton::usd_rate::{ceiling, gram_at, usd_to_gram};
    if *usd == BigUint::ZERO {
        return false;
    }
    match gram_at(usd, rate) {
        Some(by_rate) => {
            let est = usd_to_gram(usd, price, rate);
            est != by_rate || *price > ceiling(&est, price)
        }
        None => false,
    }
}

/// The terms of `form`; `wallet` — the launcher's wallet: it is every key
/// the form leaves empty. `rate` — `lastRate` of the UsdRate, read only for a
/// price above 0.
pub(super) fn terms(
    form: &KeysForm,
    wallet: Option<&TonAddress>,
    rate: impl FnOnce() -> Result<BigUint>,
) -> Result<Terms> {
    let key = |what: &str, text: &str| match (text.trim(), wallet) {
        ("", Some(wallet)) => Ok(wallet.clone()),
        ("", None) => Err(anyhow!(
            "{what}: войдите в аккаунт или укажите адрес в «Другие кошельки»"
        )),
        (text, _) => address(what, text),
    };
    let keys = Keys {
        publisher: key("Издатель", &form.publisher)?,
        guardian: key("Запасной кошелёк", &form.guardian)?,
        seller_payout: key("Адрес выплат", &form.payout)?,
    };
    let price_usd = micro_usd(&form.price_usd)?;
    let price = fallback(&price_usd, rate)?;
    Ok(Terms {
        keys,
        price,
        price_usd,
        invoice_key: invoice_key(&form.invoice_key)?,
    })
}

/// The key of developer invoices as typed: 64 hex digits; empty — 0,
/// invoices off.
pub(super) fn invoice_key(text: &str) -> Result<BigUint> {
    match text.trim() {
        "" => Ok(BigUint::ZERO),
        hex32 => {
            let bytes = hex::decode(hex32)
                .ok()
                .filter(|b| b.len() == 32)
                .ok_or_else(|| anyhow!("ключ квитанций — 64 hex-цифры"))?;
            Ok(BigUint::from_bytes_be(&bytes))
        }
    }
}

/// Policy §8: the guardian signs on a device that takes no part in
/// publishing; a guardian that is this launcher's wallet (the default) or
/// equal to the publisher is warned about, in one line.
pub(super) fn key_warnings(keys: &Keys, wallet: Option<&TonAddress>) -> Vec<String> {
    let mut warnings = Vec::new();
    if Some(&keys.guardian) == wallet {
        warnings.push("Запасной кошелёк — кошелёк этого лаунчера: если компьютер взломают, он не поможет.".to_owned());
    } else if keys.guardian == keys.publisher {
        warnings.push("Запасной кошелёк совпадает с издателем: кража одного ключа даст вору и публикацию, и заморозку. Заведите запасной кошелёк на отдельном устройстве.".to_owned());
    }
    warnings
}

/// The record a `Register` made: the first record from `from` whose terms
/// are these, with `usd_rate` — the UsdRate of the family the `Register`
/// named (anyone may register a record with the same keys and price and
/// a UsdRate of his own) and without a release: the record of a `Register`
/// not answered yet has none, and a record with the same terms that
/// already has one is another game of the same wallet (made on another
/// computer). `read` gives the configured record of a number.
/// `taken` — records other drafts are bound to: two drafts registered with
/// the same terms before either record showed must not share one record.
pub(super) fn find_record(
    registering: &Registering,
    usd_rate: &TonAddress,
    count: u64,
    taken: &[GameKey],
    read: impl Fn(u64) -> Result<Option<(GameKey, GameMutable)>>,
) -> Result<Option<(u64, GameKey)>> {
    let wanted = [
        &registering.publisher,
        &registering.guardian,
        &registering.payout,
    ];
    for game_id in registering.from..count.min(registering.from + FIND_WINDOW) {
        let Some((game, record)) = read(game_id)? else {
            continue;
        };
        if taken.contains(&game) {
            continue;
        }
        let keys = &record.keys;
        let have = [
            keys.publisher.to_hex(),
            keys.guardian.to_hex(),
            keys.seller_payout.to_hex(),
        ];
        if wanted.iter().zip(&have).all(|(w, h)| *w == h)
            && record.price.to_string() == registering.price
            && record.price_usd.to_string() == registering.price_usd
            && record.invoice_key.to_string() == registering.invoice_key
            && &record.usd_rate == usd_rate
            && record.current.is_none()
        {
            return Ok(Some((game_id, game)));
        }
    }
    Ok(None)
}

/// One message to sign: by the launcher's wallet or through a link.
pub(super) struct Message {
    pub(super) to: TonAddress,
    pub(super) value: u128,
    pub(super) body: ArcCell,
}

impl Message {
    fn link(&self) -> Result<String> {
        releases::transfer_link_to(&self.to, self.value, &self.body, TESTNET)
    }

    pub(super) fn outgoing(&self) -> Result<Outgoing> {
        Ok(Outgoing {
            dest: self.to.clone(),
            value_nanoton: self.value,
            body: self.body.clone(),
            init: None,
            // Every message of the wizard goes to a contract.
            bounce: true,
        })
    }
}

/// Who signs a message of the wizard.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq)]
#[serde(rename_all = "camelCase")]
pub enum Sign {
    /// The launcher's wallet, after the native confirmation.
    Wallet,
    /// A wallet on another device: `ton://transfer` and its QR code.
    Link,
}

/// What came of a message: the link to sign elsewhere or the sent message.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Signed {
    pub link: Option<String>,
    pub sent: Option<Sent>,
    pub warnings: Vec<String>,
    /// What a change of a record does, line by line: the text next to its
    /// link (`change::Planned`).
    pub facts: Vec<String>,
}

/// The player answered «Нет» in the native window: nothing was signed or
/// sent.
#[derive(Debug)]
pub(super) struct Declined;

impl std::fmt::Display for Declined {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Отправка отменена: она не подтверждена в окне DODGED.")
    }
}

impl std::error::Error for Declined {}

/// Signs `message` directly without a native confirmation window (service
/// messages: `Register`, `Publish`, record changes) or returns its link.
pub(super) fn deliver_direct(message: &Message, sign: Sign) -> Result<Signed> {
    if sign == Sign::Link {
        return Ok(Signed {
            link: Some(message.link()?),
            ..Signed::default()
        });
    }
    let outgoing = message.outgoing()?;
    // The error stays a `SendError`: `steps::maybe_sent` reads it.
    let sent = send_after_window(Window::Direct, || Ok(vec![outgoing]))
        .map_err(anyhow::Error::new)?;
    let hash = sent.ok_or(Declined)?;
    Ok(Signed {
        sent: Some(Sent { hash }),
        ..Signed::default()
    })
}

/// Signs `message` as asked: a link, or the launcher's wallet after its
/// native window with `question` (`send_after_window`). Used for real-money
/// actions like taking a paid place on the Board.
pub(super) fn deliver(message: &Message, sign: Sign, question: &str) -> Result<Signed> {
    if sign == Sign::Link {
        return Ok(Signed {
            link: Some(message.link()?),
            ..Signed::default()
        });
    }
    let outgoing = message.outgoing()?;
    // The error stays a `SendError`: `steps::maybe_sent` reads it.
    let sent = send_after_window(Window::Question(question), || Ok(vec![outgoing]))
        .map_err(anyhow::Error::new)?;
    let hash = sent.ok_or(Declined)?;
    Ok(Signed {
        sent: Some(Sent { hash }),
        ..Signed::default()
    })
}

/// `Register` of a new record with `terms` and the UsdRate of the family
/// (part of the price: the record takes `Priced` from it only), carrying
/// what StoreRoot owes (`due`, `fees::due_at` of its proven read); the count
/// before it is kept in the draft first, so the record is found whatever
/// happens next.
pub(super) fn register_message(
    terms: &Terms,
    prices: &dodged_ton::fees::Prices,
    due: &BigUint,
) -> Result<Message> {
    let family = crate::ton_reads::family();
    Ok(Message {
        to: family.store_root.clone(),
        value: u128::try_from(&dodged_ton::fees::register_value(family, prices, due))?,
        body: body::register(
            dodged_ton::new_query_id(),
            &terms.price,
            &terms.price_usd,
            &family.usd_rate.address,
            &terms.invoice_key,
            &terms.keys,
        )?,
    })
}

/// A service message to the record of `game`: its GameSale returns the
/// value less gas (protocol §3.2).
pub(super) fn service(game: GameKey, body: ArcCell) -> Message {
    Message {
        to: crate::releases::sale(game),
        value: u128::from(releases::SERVICE_VALUE),
        body,
    }
}

/// `Propose` of record `game` with `node_key`, the key that writes the DHT
/// nodes of the place (`core::nodes_key`), to the Board, as the body of a
/// `Quote` to the UsdRate (a place is priced in dollars, §3.14): the ceiling of the place it
/// takes, as the proven read shows it (`ton_reads::board_price`), the gas
/// budget priced by the network config (with `SERVICE_VALUE` as floor), the
/// rent ahead of a full Board with what it owes (`due`, `fees::due_at` of
/// its proven read; §3.9: the Board keeps what it lacks of its keep) and
/// what the Quote leaves on the UsdRate with the rent the UsdRate owes
/// (`rate_due`, likewise). The Board charges the price at the
/// rate of the moment and returns the rest; a place taken meanwhile by
/// another record or a rate above the ceiling makes it refuse (408), and
/// the money comes back as `Refund`. The only place the value of a
/// `Propose` is computed.
pub(super) fn place_message(
    game: GameKey,
    node_key: &[u8; 32],
    prices: &dodged_ton::fees::Prices,
    price: &crate::ton_reads::PlacePrice,
    due: &BigUint,
    rate_due: &BigUint,
) -> Result<Message> {
    let family = crate::ton_reads::family();
    let board = &family.board;
    let gas = u128::try_from(&prices.budget(&board.propose_budget))?
        .max(u128::from(releases::SERVICE_VALUE));
    let ahead = dodged_ton::fees::rent_ahead(family, prices, &family.rent.board) + due;
    let rent = u128::try_from(&ahead)?;
    let propose = dodged_ton::board::propose(dodged_ton::new_query_id(), &game.0, node_key)?;
    let body = dodged_ton::usd_rate::quote(&board.address, &propose)?;
    let fees = dodged_ton::fees::quote_fees(family, prices, &body, rate_due)?;
    let fees = u128::try_from(&fees)?;
    Ok(Message {
        to: family.usd_rate.address.clone(),
        value: u128::try_from(&price.cap)? + gas + rent + fees,
        body,
    })
}

pub(super) fn place_question(game_id: u64, price: &crate::ton_reads::PlacePrice) -> String {
    let board = &crate::ton_reads::family().board;
    [
        format!(
            "Место подборки №{game_id} на доске кураторов (Board {}) в TON.",
            address_shown(&board.address, true)
        ),
        format!(
            "Место на {} дн. стоит ≈ {} GRAM: не меньше {} $ по курсу сети; лишнее вернётся. Цена места не возвращается: она уходит в казну сети, малая часть — на запись узлов мест.",
            board.proposal_term / 86_400,
            grams(&price.est),
            crate::core::dollars(&board.prices.floor_usd)
        ),
        crate::core::fallback_line(&price.fallback, &price.cap),
        format!(
            "В отправке: не больше {} GRAM за место, запас сети и сбор курса сети; лишнее вернётся.",
            grams(&price.cap)
        ),
        "Доска — список, который видят все лаунчеры. Место не делает подборку проверенной и не подписывает на неё никого.".into(),
        String::new(),
        "Отправить?".into(),
    ]
    .join("\n")
}

pub(super) fn publish_message(game: GameKey, manifest: &Hash) -> Result<Message> {
    let body = body::publish(dodged_ton::new_query_id(), manifest)?;
    Ok(service(game, body))
}
