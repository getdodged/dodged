//! A price list for a game without a server: signs one repeatable invoice
//! per item — any payer, valid for ten years — into a JSON file the game
//! ships beside itself and passes to `pay_invoice` as is.
//!
//! `cargo run -p dodged-serve --example price_list -- <GameKey hex> <invoice.key> <out.json> <item>:<nanoGRAM>:<title>...`
//!
//! `<item>` is a number above 0; one item is always one price. The key file
//! is created on the first run: register its public key (printed) as the
//! `invoiceKey` of the record. **Keep the key file off the game's files**:
//! whoever holds it writes himself any price. Only the signed list is shipped.
use dodged_serve::{load_or_create_key, sign_invoice, GameKey, Invoice};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const TEN_YEARS: u64 = 10 * 365 * 86_400;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let usage =
        "usage: price_list <GameKey hex> <invoice.key> <out.json> <item>:<nanoGRAM>:<title>...";
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [game, key_file, out, items @ ..] = &args[..] else {
        return Err(usage.into());
    };
    let game = GameKey::from_hex(game).ok_or(usage)?;
    let key = load_or_create_key(Path::new(key_file))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let valid_until = u32::try_from(now + TEN_YEARS).unwrap_or(u32::MAX);

    let mut list = Vec::new();
    for text in items {
        let mut parts = text.splitn(3, ':');
        let (Some(number), Some(amount), Some(title)) = (parts.next(), parts.next(), parts.next())
        else {
            return Err(usage.into());
        };
        let mut item = [0u8; 32];
        item[16..].copy_from_slice(&number.parse::<u128>()?.to_be_bytes());
        let invoice = Invoice {
            item,
            amount: amount.parse()?,
            title: title.to_owned(),
            payer: None,
            valid_until,
            repeatable: true,
        };
        let signed = sign_invoice(&key, &game, &invoice)?;
        list.push(serde_json::json!({
            "item": hex(&item),
            "amount": amount,
            "title": title,
            "invoice": hex(&signed.boc),
            "signature": hex(&signed.signature),
        }));
    }
    let file = serde_json::json!({
        "gameKey": game.to_hex(),
        "validUntil": valid_until,
        "items": list,
    });
    std::fs::write(out, serde_json::to_string_pretty(&file)?)?;
    println!(
        "invoiceKey of the record: {}",
        hex(key.verifying_key().as_bytes())
    );
    println!("{} invoices in {out}", items.len());
    Ok(())
}
