//! Developer invoices (protocol §3.6, §7.3): the game's server names the
//! goods and the price, signs with the invoice key of the record
//! (`invoiceKey`), and the game passes the two byte strings to `pay_invoice`.
//! The cell is built by `dodged_ton::invoice`, the module the launcher checks
//! an invoice with.
use crate::Error;
use dodged_sdk_proto::ids::GameKey;
use dodged_sdk_proto::text;
use dodged_ton::invoice::MAX_TITLE_BYTES;
use ed25519_dalek::{Signer, SigningKey};
use num_bigint::BigUint;
use tonlib_core::{TonAddress, TonHash};

/// What is sold and for how much.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invoice {
    /// The goods: a 256-bit number, big-endian, never 0. A receipt does not
    /// keep the amount, so one `item` means one price (in GRAM, or in
    /// dollars through [`crate::Server::invoice_usd`]).
    pub item: [u8; 32],
    /// The price in nanoGRAM, above 0.
    pub amount: u64,
    /// The name of the goods in the launcher's payment window: at most 64
    /// UTF-8 bytes, no hidden characters; empty — no name.
    pub title: String,
    /// The only wallet that may pay ([`crate::Wallet::address`] of the
    /// player); `None` — anyone.
    pub payer: Option<[u8; 32]>,
    /// Unix time after which the invoice is not paid.
    pub valid_until: u32,
    /// Can be paid many times, each payment with its own receipt (a
    /// consumable); otherwise once per wallet.
    pub repeatable: bool,
}

impl Invoice {
    /// The key of the receipt a payment with `nonce` creates: `item` for a
    /// one-time invoice, [`crate::receipt_key`] for a repeatable one. Give
    /// the goods once per key ([`crate::Server::paid`]).
    pub fn receipt_key(&self, nonce: u64) -> [u8; 32] {
        if self.repeatable {
            crate::receipt_key(&self.item, nonce)
        } else {
            self.item
        }
    }
}

/// A signed invoice as a game passes it to `pay_invoice`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedInvoice {
    /// The BoC of the `Invoice` cell.
    pub boc: Vec<u8>,
    /// Ed25519 signature of the cell hash by the invoice key.
    pub signature: [u8; 64],
}

/// Signs `invoice` of the game `game` with its invoice key. Works without a
/// [`crate::Server`]: a price list is signed once, away from any server.
pub fn sign_invoice(
    key: &SigningKey,
    game: &GameKey,
    invoice: &Invoice,
) -> Result<SignedInvoice, Error> {
    // What the contract refuses: 428 the license is not sold by invoice, 407.
    if invoice.item == [0; 32] {
        return Err(Error::ItemZero);
    }
    if invoice.amount == 0 {
        return Err(Error::AmountZero);
    }
    let title = &invoice.title;
    if title.len() > MAX_TITLE_BYTES || title.chars().any(text::is_hidden) {
        return Err(Error::BadTitle);
    }
    let account = |id: [u8; 32]| TonAddress::new(0, TonHash::from(id));
    let cell = dodged_ton::invoice::build(&dodged_ton::invoice::Invoice {
        sale: account(game.0),
        item: BigUint::from_bytes_be(&invoice.item),
        amount: BigUint::from(invoice.amount),
        payer: invoice.payer.map(account),
        valid_until: invoice.valid_until,
        repeatable: invoice.repeatable,
        title: (!title.is_empty()).then(|| title.clone()),
    })
    .map_err(dodged_ton::lite::pool::ReadError::from)?;
    Ok(SignedInvoice {
        signature: key.sign(cell.cell_hash().as_slice()).to_bytes(),
        boc: dodged_ton::to_boc(&cell).map_err(dodged_ton::lite::pool::ReadError::from)?,
    })
}
