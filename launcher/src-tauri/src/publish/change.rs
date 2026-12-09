//! One change of an existing record (policy §8; protocol §3.7, §3.8): the
//! publisher's `SetPrice`, the guardian's `Guard` that takes the record off
//! sale and back or switches its invoice key, or the `SetPayout` of the
//! payout address itself. A pure function of a
//! proven read: what the contract would refuse, and a change that changes
//! nothing, is refused here, before anything is signed. The facts of a
//! change are its native question and the text next to its link.

use super::record::{
    address, fallback, invoice_key, micro_usd, off_rate, priced, service, Message,
};
use crate::core::{address_shown, gram};
use crate::releases::{duration, Read};
use anyhow::{ensure, Result};
use dodged_sdk_proto::ids::{self, GameKey};
use dodged_ton::body;
use dodged_ton::read::PendingPrice;
use num_bigint::BigUint;
use serde::{Deserialize, Serialize};
use tonlib_core::TonAddress;

/// What a developer changes in a record.
#[derive(Clone, Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Change {
    /// The publisher's `SetPrice`: dollars, decimal; 0 — free. The fallback
    /// price in GRAM is counted anew at `lastRate`, so the same dollars
    /// again refresh it.
    #[serde(rename_all = "camelCase")]
    Price { price_usd: String },
    /// The guardian's `Guard{listed}`: on sale or off.
    Listed { listed: bool },
    /// The guardian's `Guard{invoiceKey}`: 64 hex digits; empty — invoices off.
    InvoiceKey { key: String },
    /// `SetPayout` of the payout address itself: the next payout address.
    Payout { address: String },
}

/// The one line of a payout change nobody may miss: it is in the native
/// question, next to the link and under the field of the form.
pub(super) const PAYOUT_WARNING: &str =
    "После смены выручка пойдёт на новый адрес; вернуть прежний сможет только новый адрес.";

impl Change {
    /// The next payout address of a `Payout` change, as [`plan`] reads it.
    pub(super) fn payout(&self) -> Option<Result<TonAddress>> {
        match self {
            Change::Payout { address: text } => Some(address("Новый адрес выплат", text)),
            _ => None,
        }
    }
}

/// The key of a record that signs a change.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Signer {
    Publisher,
    Guardian,
    /// The payout address of the record.
    Payout,
}

/// A change ready to sign.
pub(super) struct Planned {
    pub(super) message: Message,
    pub(super) signer: Signer,
    /// The address of that key in the record.
    pub(super) key: TonAddress,
    /// What the change does, line by line.
    pub(super) facts: Vec<String>,
}

impl Planned {
    /// The launcher's wallet signs only as the key of the record.
    pub(super) fn signed_by(&self, wallet: Option<&TonAddress>) -> Result<()> {
        let (who, whose) = match self.signer {
            Signer::Publisher => ("издатель", "издателя"),
            Signer::Guardian => ("запасной кошелёк", "запасного кошелька"),
            Signer::Payout => ("адрес выплат", "адреса выплат"),
        };
        ensure!(
            wallet == Some(&self.key),
            "Это сообщение подписывает {who} записи ({}), а кошелёк этого лаунчера — не он. Подпишите на устройстве {whose} по ссылке (QR): «Подписать на другом устройстве».",
            address_shown(&self.key, true)
        );
        Ok(())
    }
}

/// The pending price of a read that has not started: the contract moves a
/// started one into `price` before every message (§3.7). A pending price
/// equal to the price in force, its UsdRate too, is what a cancelled change
/// leaves: it changes nothing and is not shown.
fn waiting(read: &Read) -> Option<&PendingPrice> {
    let (r, pending) = (&read.record, read.record.pending_price.as_ref());
    pending.filter(|p| {
        let now = (&r.price, &r.price_usd, &r.usd_rate);
        read.at < p.activation_at && (&p.price, &p.price_usd, &p.usd_rate) != now
    })
}

/// «24 ч» for whole hours, else as [`duration`].
fn delay(seconds: u32) -> String {
    if seconds % 3600 == 0 {
        format!("{} ч", seconds / 3600)
    } else {
        duration(seconds)
    }
}

/// An invoice key as people see it.
fn invoices(key: &BigUint) -> String {
    if *key == BigUint::ZERO {
        "выключены".to_owned()
    } else {
        format!("ключ {key:064x}")
    }
}

fn sale(listed: bool) -> &'static str {
    if listed {
        "в продаже"
    } else {
        "снята с продажи"
    }
}

/// The message of `change` to the record of `read` and what it does. The
/// contract takes `SetPrice` from the publisher (401) of a record that is not
/// frozen (431), and `Guard` from the guardian (401); `Guard` applies only
/// the fields it carries, so one field goes and the keys and the freeze stay.
/// `SetPayout` it takes from the payout address (401), frozen or not, and
/// refuses only the record itself as the next address (427): every address
/// where the money would be locked is refused before the plan, by the one
/// rule `core::payout_ok` (`steps::change`). `rate` gives `lastRate` of the
/// UsdRate, read only for a new price above 0: its fallback price in GRAM.
pub(super) fn plan(
    game: GameKey,
    read: &Read,
    change: &Change,
    rate: impl FnOnce() -> Result<BigUint>,
) -> Result<Planned> {
    let family = crate::ton_reads::family();
    let r = &read.record;
    let query = dodged_ton::new_query_id();
    let at_once = "Действует сразу, как только транзакция пройдёт";
    let (signer, body, lines) = match change {
        Change::Price { price_usd } => {
            ensure!(
                !r.frozen,
                "Запись заморожена запасным кошельком: контракт не принимает смену цены (отказ 431). Цену можно сменить после разморозки."
            );
            // The UsdRate is part of the price: a new one names the family's.
            let usd = micro_usd(price_usd)?;
            let new = (fallback(&usd, rate)?, usd, family.usd_rate.address.clone());
            let now = (
                r.effective_price(read.at).clone(),
                r.effective_price_usd(read.at).clone(),
                r.effective_usd_rate(read.at).clone(),
            );
            let shown = |(price, usd, _): &(BigUint, BigUint, TonAddress)| priced(usd, price);
            let wait = delay(family.constants.terms_delay);
            let mut lines = vec![
                format!("Цена сейчас: {}.", shown(&now)),
                format!("Новая цена: {}.", shown(&new)),
                format!(
                    "Новая цена начнёт действовать через {wait} после транзакции; до этого действует прежняя."
                ),
            ];
            match waiting(read) {
                Some(pending) => {
                    let left = duration(pending.activation_at - read.at);
                    let pending = (
                        pending.price.clone(),
                        pending.price_usd.clone(),
                        pending.usd_rate.clone(),
                    );
                    ensure!(
                        new != pending,
                        "Цена {} уже ожидает и начнёт действовать через {left}: повторное сообщение только начало бы отсчёт заново.",
                        shown(&new)
                    );
                    if new == now {
                        // The price in force is asked for again: nothing
                        // changes for a buyer, only the pending price goes.
                        lines = vec![format!(
                            "Цена остаётся {}: ожидающая цена {} (через {left}) отменяется, если транзакция пройдёт раньше её срока.",
                            shown(&now),
                            shown(&pending)
                        )];
                    } else {
                        lines.push(format!(
                            "Ожидающая цена {} (через {left}) не начнёт действовать, если транзакция пройдёт раньше: это сообщение заменяет её, и отсчёт {wait} начинается заново.",
                            shown(&pending)
                        ));
                    }
                }
                None => {
                    ensure!(
                        new != now,
                        "Цена записи уже {}: менять нечего.",
                        shown(&now)
                    );
                    lines.push(format!(
                        "Ещё одна смена цены до этого срока заменит эту и начнёт отсчёт {wait} заново; заморозка записи запасным кошельком снимает ожидающую цену."
                    ));
                }
            }
            if new.0 == BigUint::ZERO {
                lines.push("Бесплатно: лицензия не продаётся, игру запускает любой; запись принимает только квитанции.".to_owned());
            }
            let body = body::set_price(query, &new.0, &new.1, &new.2)?;
            (Signer::Publisher, body, lines)
        }
        Change::Listed { listed } => {
            ensure!(*listed != r.listed, "Запись уже {}.", sale(r.listed));
            let mut lines = vec![format!(
                "Продажа: сейчас запись {}, станет {}.",
                sale(r.listed),
                sale(*listed)
            )];
            lines.push(if *listed {
                format!("{at_once}: лицензию и квитанции снова можно оплатить.")
            } else {
                format!("{at_once}: покупка лицензии и оплата квитанций отклоняются (отказ 416). Купленные лицензии остаются: их владельцы скачивают и запускают игру.")
            });
            if *listed && r.current.is_none() {
                lines.push(
                    "У записи ещё нет релиза: до первого `Publish` покупки отклоняются.".to_owned(),
                );
            }
            let guard = body::Guard {
                listed: Some(*listed),
                ..Default::default()
            };
            (Signer::Guardian, body::guard(query, &guard)?, lines)
        }
        Change::InvoiceKey { key } => {
            let new = invoice_key(key)?;
            ensure!(
                new != r.invoice_key,
                "Квитанции записи уже такие: {}.",
                invoices(&r.invoice_key)
            );
            let lines = vec![
                format!(
                    "Квитанции: сейчас {}, станет {}.",
                    invoices(&r.invoice_key),
                    invoices(&new)
                ),
                if new == BigUint::ZERO {
                    format!("{at_once}: оплата по квитанциям отклоняется (отказ 418). Оплаченное остаётся.")
                } else {
                    format!("{at_once}: принимаются только квитанции, подписанные новым ключом; подписанные прежним отклоняются (отказ 419). Оплаченное остаётся.")
                },
            ];
            let guard = body::Guard {
                invoice_key: Some(new),
                ..Default::default()
            };
            (Signer::Guardian, body::guard(query, &guard)?, lines)
        }
        Change::Payout { .. } => {
            let new = change.payout().expect("a payout change")?;
            let now = &r.keys.seller_payout;
            ensure!(
                new != *now,
                "Адрес выплат записи уже {}: менять нечего.",
                address_shown(now, true)
            );
            let lines = vec![
                format!(
                    "Адрес выплат: сейчас {}, станет {}.",
                    address_shown(now, true),
                    address_shown(&new, true)
                ),
                format!("{at_once}, и на замороженной записи тоже: следующая продажа платит новому адресу."),
                PAYOUT_WARNING.to_owned(),
            ];
            (Signer::Payout, body::set_payout(query, &new)?, lines)
        }
    };
    let message = service(game, body);
    let (key, who) = match signer {
        Signer::Publisher => (&r.keys.publisher, "издатель"),
        Signer::Guardian => (&r.keys.guardian, "запасной кошелёк"),
        Signer::Payout => (&r.keys.seller_payout, "нынешний адрес выплат"),
    };
    let mut facts = vec![format!(
        "Изменение записи №{} (GameKey {game}) в TON.",
        read.game_id
    )];
    facts.extend(lines);
    facts.push(format!(
        "Подписывает {who} записи: {}.",
        address_shown(key, true)
    ));
    facts.push(format!(
        "Отправить {} GRAM записи (GameSale {}) на газ; лишнее вернётся.",
        gram(message.value),
        address_shown(&message.to, true)
    ));
    Ok(Planned {
        message,
        signer,
        key: key.clone(),
        facts,
    })
}

/// A record as «Управление записью» shows it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Managed {
    pub game_key: String,
    /// `dodged://<network>/<GameKey>`.
    pub link: String,
    pub game_id: u64,
    pub publisher: String,
    pub guardian: String,
    /// Receives the seller's shares; only this address names the next one.
    pub payout: String,
    /// [`PAYOUT_WARNING`]: the form shows it under the field, always.
    pub payout_warning: &'static str,
    /// The price in force at the block of the read, nanoGRAM: of a price in
    /// dollars the fallback price.
    pub price: String,
    /// The price in force in dollars, micro-USD₮; none for a price in GRAM
    /// only.
    pub price_usd: Option<String>,
    /// A price that has not started.
    pub pending_price: Option<PendingView>,
    /// The last price of the record (the pending one, else the one in force)
    /// is in dollars and its fallback in GRAM fell behind `lastRate`
    /// (`record::off_rate`): the form offers the same dollars again, which
    /// refreshes it.
    pub refresh: bool,
    /// Seconds from a `SetPrice` to its price (`TERMS_DELAY`).
    pub price_delay: u32,
    pub listed: bool,
    pub frozen: bool,
    /// 64 hex digits; `None` — invoices off.
    pub invoice_key: Option<String>,
}

/// A price that waits for its time.
#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingView {
    /// nanoGRAM.
    pub price: String,
    /// micro-USD₮; none for a price in GRAM only.
    pub price_usd: Option<String>,
    /// Unix time it starts at.
    pub starts_at: u32,
}

/// micro-USD₮ as the form gets it: none for 0.
fn usd_shown(usd: &BigUint) -> Option<String> {
    (*usd != BigUint::ZERO).then(|| usd.to_string())
}

/// What «Управление записью» shows of the record of `read`; `rate` —
/// `lastRate` of the UsdRate, 0 when it is not known.
pub(super) fn status(game: GameKey, read: &Read, rate: &BigUint) -> Managed {
    let family = crate::ton_reads::family();
    let r = &read.record;
    let pending = waiting(read);
    let (last, last_usd) = match pending {
        Some(p) => (&p.price, &p.price_usd),
        None => (r.effective_price(read.at), r.effective_price_usd(read.at)),
    };
    Managed {
        game_key: game.to_hex(),
        link: ids::link(family.network_id, &game),
        game_id: read.game_id,
        publisher: address_shown(&r.keys.publisher, true),
        guardian: address_shown(&r.keys.guardian, true),
        payout: address_shown(&r.keys.seller_payout, true),
        payout_warning: PAYOUT_WARNING,
        price: r.effective_price(read.at).to_string(),
        price_usd: usd_shown(r.effective_price_usd(read.at)),
        pending_price: pending.map(|p| PendingView {
            price: p.price.to_string(),
            price_usd: usd_shown(&p.price_usd),
            starts_at: p.activation_at,
        }),
        refresh: off_rate(last_usd, last, rate),
        price_delay: family.constants.terms_delay,
        listed: r.listed,
        frozen: r.frozen,
        invoice_key: (r.invoice_key != BigUint::ZERO).then(|| format!("{:064x}", r.invoice_key)),
    }
}
