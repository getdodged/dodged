//! Addresses of the family (§2, §3.1): chain 0, the hash of StateInit = code +
//! the initial data below (`contracts/src/address.tolk`). The launcher never
//! asks a server where a contract lives; `tests/parity.rs` checks every
//! formula against `spec/vectors/ton/addresses.json`.

use anyhow::{Context, Result};
use num_bigint::BigUint;
use tonlib_core::cell::ArcCell;
use tonlib_core::TonAddress;

use crate::{build, Codes, Family};

fn address_of(code: &ArcCell, data: ArcCell) -> Result<TonAddress> {
    TonAddress::derive(0, code.clone(), data).context("derive address")
}

/// Treasury initial data `{owner, pendingOwner: none}`: no successor named.
pub fn treasury_data(owner: &TonAddress) -> Result<ArcCell> {
    build(|b| {
        b.store_address(owner)?;
        b.store_address(&TonAddress::NULL)?;
        Ok(())
    })
}

/// The Treasury of `owner`.
pub fn treasury(codes: &Codes, owner: &TonAddress) -> Result<TonAddress> {
    address_of(&codes.treasury, treasury_data(owner)?)
}

/// StoreRoot initial data `{network, gameCount: 1, treasury, deposit,
/// gameSaleCode, receiptCode}`.
pub fn root_data(
    network_id: i32,
    treasury: &TonAddress,
    deposit: &BigUint,
    codes: &Codes,
) -> Result<ArcCell> {
    build(|b| {
        b.store_i32(32, network_id)?;
        b.store_u64(64, 1)?;
        b.store_address(treasury)?;
        b.store_coins(deposit)?;
        b.store_reference(&codes.game_sale)?;
        b.store_reference(&codes.receipt)?;
        Ok(())
    })
}

/// GameSale initial data `{root, gameId, mutable: none}`.
pub fn game_data(root: &TonAddress, game_id: u64) -> Result<ArcCell> {
    build(|b| {
        b.store_address(root)?;
        b.store_u64(64, game_id)?;
        b.store_bit(false)?;
        Ok(())
    })
}

/// Receipt data `{sale, owner, key, paid, voted}`; it starts with both flags
/// `false`.
pub fn receipt_data(
    sale: &TonAddress,
    owner: &TonAddress,
    key: &BigUint,
    paid: bool,
    voted: bool,
) -> Result<ArcCell> {
    build(|b| {
        b.store_address(sale)?;
        b.store_address(owner)?;
        b.store_uint(256, key)?;
        b.store_bit(paid)?;
        b.store_bit(voted)?;
        Ok(())
    })
}

/// `VipPass` initial data `{network, treasury, wallet, period: null}` (§3.13):
/// standalone companion per-wallet 30-day VIP escrow decoupled from `StoreRoot`.
pub fn vip_pass_data(
    network_id: i32,
    treasury: &TonAddress,
    wallet: &TonAddress,
) -> Result<ArcCell> {
    anyhow::ensure!(
        treasury.workchain == 0 && wallet.workchain == 0,
        "VipPass treasury/wallet must be in basechain 0"
    );
    build(|b| {
        b.store_i32(32, network_id)?;
        // Always write 267-bit addr_std (never 2-bit addr_none for 0:000...000).
        b.store_u8(3, 0b100)?;
        b.store_i8(8, treasury.workchain as i8)?;
        b.store_slice(treasury.hash_part.as_slice())?;
        b.store_u8(3, 0b100)?;
        b.store_i8(8, wallet.workchain as i8)?;
        b.store_slice(wallet.hash_part.as_slice())?;
        b.store_bit(false)?;
        Ok(())
    })
}

/// Receipt key of a repeatable invoice: hash of the cell `{item: uint256, queryId: uint64}` (§3.3).
pub fn repeatable_key(item: &BigUint, query_id: u64) -> Result<BigUint> {
    let cell = build(|b| {
        b.store_uint(256, item)?;
        b.store_u64(64, query_id)?;
        Ok(())
    })?;
    Ok(BigUint::from_bytes_be(cell.cell_hash().as_slice()))
}

impl Codes {
    /// `codesHash`: hash of a cell without data bits referencing the GameSale
    /// and Receipt codes.
    pub fn codes_hash(&self) -> Result<BigUint> {
        let cell = build(|b| {
            b.store_reference(&self.game_sale)?;
            b.store_reference(&self.receipt)?;
            Ok(())
        })?;
        Ok(BigUint::from_bytes_be(cell.cell_hash().as_slice()))
    }
}

impl Family {
    /// The StoreRoot address that follows from the codes, `network`, the
    /// Treasury and the register deposit.
    pub(crate) fn computed_store_root(&self) -> Result<TonAddress> {
        let data = root_data(
            self.network_id,
            &self.treasury,
            &self.register_deposit,
            &self.codes,
        )?;
        address_of(&self.codes.store_root, data)
    }

    /// The single contracts of the family a payout must not go to, deployed
    /// or not (§3.5): StoreRoot, the Treasury, the Board and the UsdRate.
    pub fn singletons(&self) -> [&TonAddress; 4] {
        [
            &self.store_root,
            &self.treasury,
            &self.board.address,
            &self.usd_rate.address,
        ]
    }

    /// GameSale of record `game_id`; its account id is the record's `GameKey`.
    pub fn game_sale(&self, game_id: u64) -> Result<TonAddress> {
        address_of(&self.codes.game_sale, game_data(&self.store_root, game_id)?)
    }

    /// Receipt of one payment `(sale, owner, key)`; key 0 is the game license.
    pub fn receipt(
        &self,
        sale: &TonAddress,
        owner: &TonAddress,
        key: &BigUint,
    ) -> Result<TonAddress> {
        self.receipt_state(sale, owner, key, false, false)
    }

    /// The StateInit hash of a receipt with `paid` and `voted` in its data.
    /// With both `false` it is the receipt's address; with `paid` it is one of
    /// the two state hashes a paid receipt keeps when it is frozen for rent
    /// debt (§3.1): before its vote and after it.
    pub fn receipt_state(
        &self,
        sale: &TonAddress,
        owner: &TonAddress,
        key: &BigUint,
        paid: bool,
        voted: bool,
    ) -> Result<TonAddress> {
        let data = receipt_data(sale, owner, key, paid, voted)?;
        address_of(&self.codes.receipt, data)
    }

    /// `VipPass` of a wallet in this network, bound to the family's Treasury.
    pub fn vip_pass(&self, wallet: &TonAddress) -> Result<TonAddress> {
        address_of(&self.vip.code, self.vip_pass_data(wallet)?)
    }

    fn vip_pass_data(&self, wallet: &TonAddress) -> Result<ArcCell> {
        vip_pass_data(self.network_id, &self.treasury, wallet)
    }

    /// The StateInit of the `VipPass` of a wallet: a `BuyVip` to a pass
    /// that is not deployed yet carries it, or it bounces.
    pub fn vip_pass_init(&self, wallet: &TonAddress) -> Result<ArcCell> {
        let data = self.vip_pass_data(wallet)?;
        build(|b| {
            b.store_u8(2, 0)?; // no split_depth, no special
            b.store_bit(true)?.store_reference(&self.vip.code)?;
            b.store_bit(true)?.store_reference(&data)?;
            b.store_bit(false)?; // no library
            Ok(())
        })
    }
}
