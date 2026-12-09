//! Developer invoices (§3.3, §3.6): the one signed cell of the family. A
//! client checks an invoice before it shows the payment window and before any
//! money goes out (`pay_invoice`, §7.3); the checks and their order are those
//! of `GameSale` (`contracts/src/game-sale.tolk`). `tests/parity.rs` runs them
//! on `spec/vectors/ton/invoice.json`.

use anyhow::{ensure, Context, Result};
use ed25519_dalek::{Signature, VerifyingKey};
use num_bigint::BigUint;
use tonlib_core::cell::ArcCell;
use tonlib_core::tlb_types::block::msg_address::{MsgAddress, MsgAddressExt};
use tonlib_core::TonAddress;

use crate::address::repeatable_key;
use crate::body::ops;
use crate::end;

/// The longest `InvoiceMeta.title`, in UTF-8 bytes; the client checks it,
/// the contract does not read `meta` (§3.3).
pub const MAX_TITLE_BYTES: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invoice {
    pub sale: TonAddress,
    /// The goods and their price; never 0: the license is sold at the price
    /// of the record only (428).
    pub item: BigUint,
    pub amount: BigUint,
    /// Only this wallet may pay; `None`: anyone.
    pub payer: Option<TonAddress>,
    pub valid_until: u32,
    pub repeatable: bool,
    /// The only source of the item's name in the payment window (UTF-8 up to
    /// [`MAX_TITLE_BYTES`]; hidden and control characters are rejected by the
    /// launcher payment policy in `core/payment/pay.rs`).
    pub title: Option<String>,
}

impl Invoice {
    /// Key of the receipt this payment creates: `hash{item, queryId}` for a
    /// repeatable invoice, else `item`. `query_id` is the one of `Purchase`.
    pub fn key(&self, query_id: u64) -> Result<BigUint> {
        if self.repeatable {
            repeatable_key(&self.item, query_id)
        } else {
            Ok(self.item.clone())
        }
    }
}

/// The `Invoice` cell of these fields: what the developer's key signs (its
/// hash) and what [`parse`] reads back. A game server builds it
/// (`dodged-serve`); the launcher only reads.
pub fn build(invoice: &Invoice) -> Result<ArcCell> {
    let meta = match &invoice.title {
        Some(title) => {
            ensure!(
                title.len() <= MAX_TITLE_BYTES,
                "invoice title over {MAX_TITLE_BYTES} bytes"
            );
            Some(crate::build(|b| {
                b.store_slice(title.as_bytes())?;
                Ok(())
            })?)
        }
        None => None,
    };
    crate::build(|b| {
        b.store_u32(32, ops().invoice)?;
        b.store_address(&invoice.sale)?;
        b.store_uint(256, &invoice.item)?;
        b.store_coins(&invoice.amount)?;
        b.store_address(invoice.payer.as_ref().unwrap_or(&TonAddress::NULL))?;
        b.store_u32(32, invoice.valid_until)?;
        b.store_bit(invoice.repeatable)?;
        b.store_ref_cell_optional(meta.as_ref())?;
        Ok(())
    })
}

/// Reads an `Invoice` cell to its end.
pub fn parse(cell: &ArcCell) -> Result<Invoice> {
    let mut p = cell.parser();
    ensure!(p.load_u32(32)? == ops().invoice, "not an Invoice cell");
    let sale = p.load_address().context("invoice.sale")?;
    let item = p.load_uint(256).context("invoice.item")?;
    let amount = p.load_coins().context("invoice.amount")?;
    let payer = match p.load_msg_address().context("invoice.payer")? {
        MsgAddress::Ext(MsgAddressExt::None(_)) => None,
        other => Some(TonAddress::from_msg_address(other)?),
    };
    let valid_until = p.load_u32(32).context("invoice.validUntil")?;
    let repeatable = p.load_bit().context("invoice.repeatable")?;
    let title = match p.load_maybe_cell_ref().context("invoice.meta")? {
        Some(meta) => {
            let bytes = meta.parser().load_snake_format_aligned(false)?;
            ensure!(
                bytes.len() <= MAX_TITLE_BYTES,
                "invoice title over {MAX_TITLE_BYTES} bytes"
            );
            Some(String::from_utf8(bytes).context("invoice title is not UTF-8")?)
        }
        None => None,
    };
    end(&mut p, "Invoice")?;
    Ok(Invoice {
        sale,
        item,
        amount,
        payer,
        valid_until,
        repeatable,
        title,
    })
}

/// Why a client does not pay an invoice.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Not a well-formed `Invoice` cell, or its title is too long.
    Malformed(String),
    /// What GameSale would answer (§3.5): 418 invoices off, 419 a bad
    /// signature, 420 another record, 421 expired, 425 another payer, 407
    /// amount 0, 428 item 0 (the license).
    Exit(u16),
}

/// Checks a signed invoice for a payment from `payer` to the record `sale`
/// whose `invoiceKey` was read with proofs, at time `now`.
pub fn check(
    cell: &ArcCell,
    signature: &[u8; 64],
    sale: &TonAddress,
    invoice_key: &BigUint,
    payer: &TonAddress,
    now: u32,
) -> Result<Invoice, Refused> {
    if *invoice_key == BigUint::ZERO {
        return Err(Refused::Exit(418));
    }
    let key = invoice_key.to_bytes_be();
    let mut public = [0u8; 32];
    if key.len() > 32 {
        return Err(Refused::Exit(419));
    }
    public[32 - key.len()..].copy_from_slice(&key);
    let signed = VerifyingKey::from_bytes(&public).and_then(|k| {
        k.verify_strict(
            cell.cell_hash().as_slice(),
            &Signature::from_bytes(signature),
        )
    });
    if signed.is_err() {
        return Err(Refused::Exit(419));
    }
    let invoice = parse(cell).map_err(|e| Refused::Malformed(format!("{e:#}")))?;
    if invoice.sale != *sale {
        return Err(Refused::Exit(420));
    }
    if now > invoice.valid_until {
        return Err(Refused::Exit(421));
    }
    if invoice.payer.as_ref().is_some_and(|p| p != payer) {
        return Err(Refused::Exit(425));
    }
    if invoice.amount == BigUint::ZERO {
        return Err(Refused::Exit(407));
    }
    if invoice.item == BigUint::ZERO {
        return Err(Refused::Exit(428));
    }
    Ok(invoice)
}
