//! What the payment window shows and what is sent for it: the facts of one
//! payment, the text, and the `Purchase` message built for exactly these
//! facts.

use crate::core::sign::Outgoing;
use crate::core::wallet_commands::{address_shown, dollars, fallback_line, grams, rate_line};
use crate::work::text;
use dodged_ton::body::{self, Delivery, Refs, What};
use dodged_ton::fees::PurchaseValue;
use dodged_ton::invoice::Invoice;
use dodged_ton::{split, Constants};
use num_bigint::BigUint;
use tonlib_core::cell::ArcCell;
use tonlib_core::TonAddress;

/// What is paid for.
pub(crate) enum Pay {
    /// The license (receipt key 0) at the record's effective price.
    License,
    /// A developer invoice: the signed `Invoice` cell, its signature and the
    /// nonce of the payment (`Purchase.queryId`: the game's, or a new one).
    Invoice {
        cell: ArcCell,
        signature: [u8; 64],
        query_id: u64,
    },
}

#[derive(Clone, Debug)]
pub(crate) enum Goods {
    License,
    Invoice(Invoice),
}

/// Everything the window and the message need, from proven reads.
#[derive(Clone, Debug)]
pub(crate) struct Facts {
    pub game_id: u64,
    pub sale: TonAddress,
    /// The launcher's wallet: it pays and is never a line of the report.
    pub payer: TonAddress,
    pub publisher: TonAddress,
    pub payout: TonAddress,
    pub goods: Goods,
    /// `Purchase.what`'s inputs: the invoice cell and signature, or none.
    pub invoice: Option<(ArcCell, [u8; 64])>,
    /// The amount, its gas and the rent ahead of the record (§3.9); of a
    /// price in dollars the amount is the estimate at `lastRate` (the window
    /// and the split show it).
    pub value: PurchaseValue,
    /// A license priced in dollars: the `Purchase` goes as the body of a
    /// `Quote` to the UsdRate (§3.14); none for a price in GRAM only.
    pub usd: Option<Usd>,
    /// The smallest payout to a curator or a seeder at the prices `value`
    /// was counted with (`Prices::min_payout`).
    pub min_payout: BigUint,
    pub query_id: u64,
    /// The receipt key the payment creates.
    pub key: BigUint,
    /// The curators of this payment (`Refs.curators`): subscribed curators
    /// whose lists pick the game, each paid (`split::curators`).
    pub curators: Vec<Curator>,
    /// The download report: the seeders of the game and their verified
    /// bytes, chosen for this payment (`report::report`).
    pub report: Vec<Delivery>,
}

/// A license priced in dollars, from proven reads of the record and the
/// UsdRate: the record charges `usdToGram` at the rate the pool gives at the
/// moment of payment, never above `cap` (`expectedPrice`, else 409 and the
/// money comes back).
#[derive(Clone, Debug)]
pub(crate) struct Usd {
    /// The price, micro-USD₮.
    pub price_usd: BigUint,
    /// The price in GRAM without a rate (the pool did not answer).
    pub fallback: BigUint,
    /// The ceiling: the least of twice the fallback and the estimate + 10 %.
    pub cap: BigUint,
    /// What the `Quote` leaves on the UsdRate: `rateFees()`, its own
    /// forwarding once more and the rent the UsdRate owes
    /// (`dodged_ton::fees::quote_fees`).
    pub fees: BigUint,
    pub usd_rate: TonAddress,
    /// `lastAt` of the rate when it is old (`freshness::old_rate`): the
    /// window names its date.
    pub old_rate: Option<u32>,
}

impl Facts {
    /// What the message carries: the amount with its gas and the rent ahead
    /// of the record (`PurchaseValue::margin`), or for a price in dollars the
    /// ceiling, that margin and what the Quote leaves on the UsdRate.
    pub(crate) fn sent(&self) -> BigUint {
        match &self.usd {
            None => self.value.total(),
            Some(usd) => &usd.cap + self.value.margin() + &usd.fees,
        }
    }

    /// Where the message goes: the record, or the UsdRate for a price in dollars.
    pub(crate) fn dest(&self) -> &TonAddress {
        self.usd.as_ref().map_or(&self.sale, |usd| &usd.usd_rate)
    }
}

/// A curator a payment names: its one name as the showcase shows it, the
/// payout address of its record, read with proofs, and its weight.
#[derive(Clone, Debug)]
pub(crate) struct Curator {
    pub name: String,
    pub payout: TonAddress,
    /// `1..=CURATOR_UNIT`: the fewer games its list shows, the heavier.
    pub weight: u64,
}

/// An amount of a contract (nanoGRAM) as `u128`; one that does not fit is
/// the largest `u128`.
pub(super) fn nano(value: &BigUint) -> u128 {
    u128::try_from(value).unwrap_or(u128::MAX)
}

/// The goods line: the developer's signed title, or the item number.
fn goods_line(goods: &Goods) -> String {
    match goods {
        Goods::License => "Товар: лицензия игры".into(),
        Goods::Invoice(Invoice {
            title: Some(title), ..
        }) => format!("Товар: «{title}» (подписано разработчиком)"),
        Goods::Invoice(i) => match u64::try_from(&i.item) {
            Ok(item) => format!("Товар №{item}"),
            Err(_) => format!("Товар №0x{:x}", i.item),
        },
    }
}

/// A short form of an address: its first and last four characters.
fn short(address: &TonAddress) -> String {
    let shown = address_shown(address, false);
    let chars: Vec<char> = shown.chars().collect();
    let tail: String = chars[chars.len().saturating_sub(4)..].iter().collect();
    format!("{}…{tail}", chars.iter().take(4).collect::<String>())
}

/// The text of the payment window (policy §3): the action and its sum, game, publisher and payout
/// address, goods, amount and who gets which part of it — the developer, each
/// curator, the seeders of the report — and the value. `paused`: a game asked
/// for the payment; it is paused and its windows are hidden. The field of
/// the sum typed by hand is `sign`'s, for every window that signs.
pub(crate) fn prompt(f: &Facts, c: &Constants, paused: bool) -> String {
    let sizes: Vec<u64> = f.report.iter().map(|line| line.size).collect();
    let weights: Vec<u64> = f.curators.iter().map(|curator| curator.weight).collect();
    let s = split::split(c, &f.min_payout, &f.value.amount, &weights, &sizes);
    let zero = BigUint::ZERO;
    // A price in dollars is an estimate until the pool gives the rate.
    let about = if f.usd.is_some() { "≈ " } else { "" };
    let mut lines = vec![
        match &f.usd {
            None => format!("Оплатить {} GRAM", grams(&f.value.amount)),
            Some(usd) => format!(
                "Оплатить ≈ {} GRAM ({} $)",
                grams(&f.value.amount),
                dollars(&usd.price_usd)
            ),
        },
        "Оплата в сети TON.".to_owned(),
    ];
    lines.extend(f.usd.as_ref().and_then(|usd| usd.old_rate).map(rate_line));
    if paused {
        lines.push("Игра на паузе, её окна скрыты, пока открыто это окно.".into());
    }
    lines.push(String::new());
    lines.push(format!("Игра №{}", f.game_id));
    lines.push(format!("Издатель: {}", address_shown(&f.publisher, false)));
    lines.push(format!("Адрес выплат: {}", address_shown(&f.payout, false)));
    lines.push(goods_line(&f.goods));
    lines.push(format!("Сумма: {about}{} GRAM. Из неё:", grams(&f.value.amount)));
    // With a report its unpaid rest is rounding only and goes to the seller.
    let unknown = f.report.is_empty() && s.seeders > zero;
    let developer = if unknown {
        s.seller.clone()
    } else {
        &s.seller + &s.rest
    };
    lines.push(format!("  • разработчику — {} GRAM", grams(&developer)));
    // Named in `Refs` whenever they are here: the window always says so.
    for (curator, part) in f.curators.iter().zip(&s.curators) {
        lines.push(format!(
            "  • куратору «{}» ({}) — {} GRAM",
            curator.name,
            short(&curator.payout),
            grams(part)
        ));
    }
    if unknown {
        lines.push(format!(
            "  • раздающие этой игры неизвестны — их часть ({} GRAM) получит разработчик",
            grams(&s.seeders)
        ));
    } else if !f.report.is_empty() {
        lines.push(format!(
            "  • раздающим (получателей: {}) — {} GRAM",
            f.report.len(),
            grams(&(&s.seeders - &s.rest))
        ));
        lines.push("Раздающие, получившие долю, смогут связать ваш IP с вашим кошельком.".into());
    }
    match f.curators.len() {
        0 => {}
        1 => lines.push("Куратор увидит ваш кошелёк.".into()),
        _ => lines.push("Кураторы увидят ваш кошелёк.".into()),
    }
    lines.push(String::new());
    match &f.usd {
        None => lines.push(format!(
            "К отправке: {} GRAM — сумма и запас сети {} GRAM (лишнее вернётся). Комиссия кошелька — дополнительно.",
            grams(&f.value.total()),
            grams(&f.value.margin())
        )),
        Some(usd) => {
            lines.push(format!(
                "Спишется по курсу сети в момент оплаты, не больше {} GRAM; лишнее вернётся.",
                grams(&usd.cap)
            ));
            lines.push(fallback_line(&usd.fallback, &usd.cap));
            lines.push(format!(
                "К отправке: {} GRAM — не больше {} GRAM, запас сети {} GRAM и сбор курса сети {} GRAM (лишнее вернётся). Комиссия кошелька — дополнительно.",
                grams(&f.sent()),
                grams(&usd.cap),
                grams(&f.value.margin()),
                grams(&usd.fees)
            ));
        }
    }
    lines.join("\n")
}

/// The window of `f` named `message`: its destination and its exact sum.
pub(crate) fn names(f: &Facts, message: &Outgoing) -> bool {
    message.dest == *f.dest() && message.value_nanoton == nano(&f.sent())
}

/// The message of `f`: its `Purchase` to the record, or for a price in
/// dollars that `Purchase` in a `Quote` to the UsdRate; its exact value.
pub(crate) fn message(f: &Facts, c: &Constants) -> Result<Outgoing, String> {
    let body = purchase(f, c)?;
    let body = match &f.usd {
        None => body,
        Some(_) => dodged_ton::usd_rate::quote(&f.sale, &body).map_err(text)?,
    };
    Ok(Outgoing {
        dest: f.dest().clone(),
        value_nanoton: nano(&f.sent()),
        body,
        init: None,
        bounce: true,
    })
}

/// The `Purchase` of `f`: `Refs` with the download report and the curators
/// of this payment; of a price in dollars `expectedPrice` is the ceiling.
/// What GameSale would refuse with the whole purchase (427, 429) is not built.
pub(crate) fn purchase(f: &Facts, c: &Constants) -> Result<ArcCell, String> {
    let curators = (f.curators.iter())
        .map(|curator| Delivery {
            seeder: curator.payout.clone(),
            size: curator.weight,
        })
        .collect();
    let refs = Refs {
        report: f.report.clone(),
        curators,
    };
    if (refs.report.iter().chain(&refs.curators)).any(|line| line.seeder == f.payer) {
        return Err("Плательщик не может быть куратором или раздающим своей оплаты.".into());
    }
    if refs.report.len() > c.max_seeders || refs.report.iter().any(|line| line.size == 0) {
        return Err("Отчёт о скачке составлен неверно.".into());
    }
    let weight_ok = |line: &Delivery| (1..=c.curator_unit).contains(&line.size);
    if refs.curators.len() > c.max_curators || !refs.curators.iter().all(weight_ok) {
        return Err("Кураторы оплаты составлены неверно.".into());
    }
    let what = match &f.invoice {
        None => What::Access {
            expected_price: f.usd.as_ref().map_or(&f.value.amount, |usd| &usd.cap).clone(),
        },
        Some((invoice, signature)) => What::ByInvoice {
            signature: *signature,
            invoice: invoice.clone(),
        },
    };
    body::purchase(f.query_id, &what, &refs).map_err(text)
}
