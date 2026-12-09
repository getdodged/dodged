//! The rate of GRAM in US dollars, for the «≈ $» next to a price. A display
//! and nothing else: no payment, no limit and no decision reads it.
//!
//! The window may not reach the network (its security policy forbids it), so
//! main reads the rate from open price sources that need no key. Sources are
//! asked three at a time, in the order of [`SOURCES`], until at least two
//! have answered; the rate is the median of the answers. One source that is
//! down is passed by; one that is wrong (a frozen exchange pair, a coin of
//! the same name) is outvoted. The request carries nothing of the player: a
//! plain GET with a generic client name.
//!
//! The last rate is kept in `state/rate.json` and in memory for ten minutes,
//! so the window may ask as often as it likes. When every source is down the
//! last rate is shown for a day, then none.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How long a rate is read again for no reason, and how long an old one is
/// still better than none, seconds.
const FRESH: u64 = 10 * 60;
const STALE: u64 = 24 * 60 * 60;
/// Sources asked together.
const BATCH: usize = 3;
const TIMEOUT: Duration = Duration::from_secs(8);
/// Two answers further apart than this are not trusted without a third.
const DISAGREE: f64 = 0.15;
const FILE: &str = "rate.json";

/// One open price source: its address and how to read its answer.
struct Source {
    name: &'static str,
    url: &'static str,
    read: fn(&Value) -> Option<f64>,
}

/// In the order they are asked. The coin is named GRAM (before: Toncoin) by
/// the exchanges since 2026; a pair under the old name may be frozen, which
/// is why one answer alone is never taken when another can be had.
const SOURCES: [Source; 9] = [
    Source {
        name: "coingecko",
        url: "https://api.coingecko.com/api/v3/simple/price?ids=the-open-network&vs_currencies=usd",
        read: |v| number(&v["the-open-network"]["usd"]),
    },
    Source {
        name: "coinpaprika",
        url: "https://api.coinpaprika.com/v1/tickers/toncoin-the-open-network",
        read: |v| number(&v["quotes"]["USD"]["price"]),
    },
    Source {
        name: "coinbase",
        url: "https://api.coinbase.com/v2/prices/GRAM-USD/spot",
        read: |v| number(&v["data"]["amount"]),
    },
    Source {
        name: "binance",
        url: "https://api.binance.com/api/v3/ticker/price?symbol=GRAMUSDT",
        read: |v| number(&v["price"]),
    },
    Source {
        name: "okx",
        url: "https://www.okx.com/api/v5/market/ticker?instId=GRAM-USDT",
        read: |v| number(&v["data"][0]["last"]),
    },
    Source {
        name: "kucoin",
        url: "https://api.kucoin.com/api/v1/market/orderbook/level1?symbol=GRAM-USDT",
        read: |v| number(&v["data"]["price"]),
    },
    Source {
        name: "bybit",
        url: "https://api.bybit.com/v5/market/tickers?category=spot&symbol=GRAMUSDT",
        read: |v| number(&v["result"]["list"][0]["lastPrice"]),
    },
    Source {
        name: "mexc",
        url: "https://api.mexc.com/api/v3/ticker/price?symbol=GRAMUSDT",
        read: |v| number(&v["price"]),
    },
    Source {
        name: "gate",
        url: "https://api.gateio.ws/api/v4/spot/tickers?currency_pair=GRAM_USDT",
        read: |v| number(&v[0]["last"]),
    },
];

/// A positive finite price from a JSON number or a text of digits.
fn number(value: &Value) -> Option<f64> {
    let price = match value {
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse().ok()?,
        _ => return None,
    };
    (price.is_finite() && price > 0.0 && price < 1_000_000.0).then_some(price)
}

/// The middle of the answers (the mean of the two middle ones).
fn median(mut prices: Vec<f64>) -> Option<f64> {
    prices.sort_by(f64::total_cmp);
    let n = prices.len();
    match n {
        0 => None,
        _ if n % 2 == 1 => Some(prices[n / 2]),
        _ => Some((prices[n / 2 - 1] + prices[n / 2]) / 2.0),
    }
}

/// The answers are enough: at least two, and when there are only two they
/// are near each other.
fn settled(prices: &[f64]) -> bool {
    match prices {
        [] | [_] => false,
        [a, b] => (a - b).abs() / a.max(*b) <= DISAGREE,
        _ => true,
    }
}

/// The rate by `ask` (a source's address → its answer): sources in batches
/// until the answers settle, the median of all that came.
fn collect(ask: &(impl Fn(&Source) -> Option<f64> + Sync)) -> Option<f64> {
    let mut prices = Vec::new();
    for batch in SOURCES.chunks(BATCH) {
        std::thread::scope(|scope| {
            let asked: Vec<_> = batch
                .iter()
                .map(|source| scope.spawn(move || ask(source)))
                .collect();
            prices.extend(asked.into_iter().filter_map(|h| h.join().ok().flatten()));
        });
        if settled(&prices) {
            break;
        }
    }
    median(prices)
}

fn get(url: &str) -> Result<Value> {
    let mut body = String::new();
    crate::work::http()?
        .get(url)
        .timeout(TIMEOUT)
        .send()?
        .error_for_status()?
        .take(1 << 20)
        .read_to_string(&mut body)?;
    serde_json::from_str(&body).context("ответ источника курса")
}

fn from_the_network(source: &Source) -> Option<f64> {
    match get(source.url) {
        Ok(answer) => (source.read)(&answer),
        Err(error) => {
            eprintln!("rate: {} is not read: {error:#}", source.name);
            None
        }
    }
}

/// The rate and when it was read.
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Rate {
    /// US dollars for one GRAM; none while no source has answered and
    /// nothing younger than a day is kept.
    pub usd: Option<f64>,
    /// Unix time it was read.
    pub at: u64,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The kept rate: fresh as it is, else read anew, else the old one while it
/// is younger than a day.
fn rate_at(
    kept: Rate,
    now: u64,
    read: impl FnOnce() -> Option<f64>,
) -> (Rate, bool) {
    let age = now.saturating_sub(kept.at);
    if kept.usd.is_some() && age < FRESH {
        return (kept, false);
    }
    match read() {
        Some(usd) => (Rate { usd: Some(usd), at: now }, true),
        None if kept.usd.is_some() && age < STALE => (kept, false),
        None => (Rate { usd: None, at: kept.at }, false),
    }
}

static KEPT: Mutex<Option<Rate>> = Mutex::new(None);

fn current() -> Rate {
    // One reader at a time: a second window asking meanwhile finds it fresh.
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    let file = dodged_core::Paths::state_dir().ok().map(|dir| dir.join(FILE));
    let known = (*kept)
        .or_else(|| file.as_deref().and_then(dodged_core::load_json))
        .unwrap_or_default();
    let (rate, changed) = rate_at(known, unix_now(), || collect(&from_the_network));
    if changed {
        if let Some(file) = &file {
            let _ = dodged_core::atomic_json(file, &rate);
        }
    }
    *kept = Some(rate);
    rate
}

/// The rate of GRAM in dollars for the figures «≈ $» of the window. Reads
/// the sources only when the kept rate is older than ten minutes.
#[tauri::command]
pub async fn rate_status() -> Result<Rate, String> {
    crate::work::blocking(|| Ok::<_, std::convert::Infallible>(current())).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The answers of the sources as they stood on 12.11.2026.
    #[test]
    fn every_source_is_read_as_it_answers() {
        let answers = [
            ("coingecko", json!({"the-open-network": {"usd": 1.23}}), 1.23),
            ("coinpaprika", json!({"quotes": {"USD": {"price": 1.2366}}}), 1.2366),
            ("coinbase", json!({"data": {"amount": "1.2312", "base": "GRAM"}}), 1.2312),
            ("binance", json!({"symbol": "GRAMUSDT", "price": "1.24000000"}), 1.24),
            ("okx", json!({"code": "0", "data": [{"last": "1.239"}]}), 1.239),
            ("kucoin", json!({"code": "200000", "data": {"price": "1.24"}}), 1.24),
            ("bybit", json!({"result": {"list": [{"lastPrice": "1.239"}]}}), 1.239),
            ("mexc", json!({"symbol": "GRAMUSDT", "price": "1.236"}), 1.236),
            ("gate", json!([{"currency_pair": "GRAM_USDT", "last": "1.2398"}]), 1.2398),
        ];
        assert_eq!(answers.len(), SOURCES.len());
        for (name, answer, price) in answers {
            let source = SOURCES.iter().find(|s| s.name == name).unwrap();
            assert_eq!((source.read)(&answer), Some(price), "{name}");
        }
        // A refusal in the shape of the source gives nothing.
        let refused = json!({"code": "51001", "data": [], "msg": "no instrument"});
        let okx = SOURCES.iter().find(|s| s.name == "okx").unwrap();
        assert_eq!((okx.read)(&refused), None);
        for bad in [json!(0), json!(-1), json!("x"), json!(null), json!("1e12")] {
            assert_eq!(number(&bad), None, "{bad}");
        }
    }

    #[test]
    fn the_rate_is_the_median_so_a_wrong_source_is_outvoted() {
        assert_eq!(median(vec![]), None);
        assert_eq!(median(vec![1.2]), Some(1.2));
        assert!((median(vec![1.2, 1.4]).unwrap() - 1.3).abs() < 1e-9);
        // A frozen pair (1.60) and a coin of the same name (0.0005).
        assert_eq!(median(vec![1.24, 1.60, 1.23]), Some(1.24));
        assert_eq!(median(vec![1.24, 0.0005, 1.23]), Some(1.23));
    }

    #[test]
    fn sources_are_asked_by_three_until_the_answers_settle() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let asked = AtomicUsize::new(0);
        // Everybody agrees: the first three are enough.
        let one = collect(&|_: &Source| {
            asked.fetch_add(1, Ordering::SeqCst);
            Some(1.24)
        });
        assert_eq!((one, asked.load(Ordering::SeqCst)), (Some(1.24), BATCH));

        // The first batch is down but one: the second is asked too.
        asked.store(0, Ordering::SeqCst);
        let two = collect(&|s: &Source| {
            asked.fetch_add(1, Ordering::SeqCst);
            (s.name == "coingecko" || s.name == "binance").then_some(1.2)
        });
        assert_eq!((two, asked.load(Ordering::SeqCst)), (Some(1.2), 2 * BATCH));

        // Two answers far apart are not trusted: the rest is asked.
        let apart = collect(&|s: &Source| match s.name {
            "coingecko" => Some(0.0005),
            "binance" => Some(1.6),
            "okx" | "kucoin" => Some(1.24),
            _ => None,
        });
        assert_eq!(apart, Some(1.24));

        // Nobody answers: no rate, every source tried once.
        asked.store(0, Ordering::SeqCst);
        let none = collect(&|_: &Source| {
            asked.fetch_add(1, Ordering::SeqCst);
            None
        });
        assert_eq!((none, asked.load(Ordering::SeqCst)), (None, SOURCES.len()));
    }

    /// The open sources as they answer now: every one is asked, and the
    /// rate is the median of the batches. Only public prices are read.
    /// `cargo test -p dodged rate::tests::the_open_sources -- --ignored --nocapture`
    #[test]
    #[ignore = "real network: reads the public price sources"]
    fn the_open_sources_answer_with_a_rate() {
        for source in &SOURCES {
            println!("{:12} {:?}", source.name, from_the_network(source));
        }
        let rate = collect(&from_the_network).expect("at least two sources answer");
        println!("rate {rate}");
        assert!(rate > 0.01 && rate < 100_000.0);
    }

    #[test]
    fn a_kept_rate_is_read_again_after_ten_minutes_and_lives_a_day() {
        let kept = Rate { usd: Some(1.2), at: 1_000 };
        // Fresh: the sources are not asked.
        let (rate, changed) = rate_at(kept, 1_000 + FRESH - 1, || panic!("asked"));
        assert_eq!((rate, changed), (kept, false));
        // Old: read anew.
        let (rate, changed) = rate_at(kept, 1_000 + FRESH, || Some(1.3));
        assert_eq!((rate.usd, rate.at, changed), (Some(1.3), 1_000 + FRESH, true));
        // Sources down: the old rate stays for a day, then none.
        let (rate, _) = rate_at(kept, 1_000 + STALE - 1, || None);
        assert_eq!(rate, kept);
        let (rate, changed) = rate_at(kept, 1_000 + STALE, || None);
        assert_eq!((rate.usd, changed), (None, false));
        // Nothing kept, nothing read: none.
        let (rate, _) = rate_at(Rate::default(), 5_000, || None);
        assert_eq!(rate.usd, None);
    }
}
