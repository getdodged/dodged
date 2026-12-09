//! The rules of the showcase (policy §6), pure and tested: what a curator
//! record is, how the labels of subscribed curators combine, the order of
//! the showcase, the numbers and the term of «Отборочные», and copies.

use anyhow::{anyhow, ensure, Result};
use dodged_package::{CuratorList, Hash, Pick};
use dodged_sdk_proto::ids::{self, GameKey, NotAddress};
use num_bigint::BigUint;
use serde::Serialize;
use std::collections::{BTreeMap, HashMap};

/// Direct subscriptions at most (policy §6).
pub const MAX_CURATORS: usize = 20;
/// «Отборочные»: the last numbers at most, shown by scrolling in pages.
pub const FRESH_WINDOW: u64 = 200;
pub const FRESH_PAGE: u64 = 10;
/// «Отборочные»: a release stays this long after its `activationAt`.
pub const QUALIFYING: u32 = 14 * 86_400;
/// A pick is shown this long after the page of its current release last
/// came from a seeder ([`alive`]).
pub const ALIVE: u64 = 14 * 86_400;
/// The page of a pick is asked from the seeders again this long after it
/// last came from them: half of [`ALIVE`], so a game that is seeded never
/// leaves the showcase.
pub const RECHECK: u64 = 7 * 86_400;
/// The one label of the showcase: unacceptable content.
pub const UNACCEPTABLE: &str = dodged_package::LABELS[0];

/// The enabled list of one subscribed curator.
pub struct Subscribed<'a> {
    pub name: &'a str,
    /// «№gameId · первые 8 hex GameKey»: two curators may share a name.
    pub tag: &'a str,
    pub list: &'a CuratorList,
}

/// A curator that marked a record «flagged».
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Mark {
    pub curator: String,
    pub tag: String,
}

/// What the lists of the subscribed curators say of one release.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Verdict {
    /// The curators that marked it: it goes to the end of the showcase with
    /// the mark. Nothing is hidden and nothing is blocked.
    pub marks: Vec<Mark>,
    /// The curators that picked it.
    pub picked_by: Vec<String>,
}

/// Policy §6: the one label of the showcase, [`UNACCEPTABLE`], of every
/// subscribed curator. A label with `rel` covers that release only; without
/// it, the whole record. Other values say nothing here.
pub fn verdict(game: &Hash, release: Option<&Hash>, lists: &[Subscribed]) -> Verdict {
    let mut verdict = Verdict::default();
    for curator in lists {
        if curator.list.picks.iter().any(|pick| &pick.game == game) {
            verdict.picked_by.push(curator.name.to_owned());
        }
        let marked = curator.list.labels.iter().any(|label| {
            label.val == UNACCEPTABLE
                && &label.target == game
                && label.rel.as_ref().is_none_or(|rel| Some(rel) == release)
        });
        if marked {
            verdict.marks.push(Mark {
                curator: curator.name.to_owned(),
                tag: curator.tag.to_owned(),
            });
        }
    }
    verdict
}

/// The showcase: every picked game once, with its first card, ordered by the
/// number of curators that picked it, then by the order of the lists.
pub fn showcase<'a>(lists: &[Subscribed<'a>]) -> Vec<(&'a Pick, Vec<String>)> {
    let mut picks: Vec<(&'a Pick, Vec<usize>, Vec<String>)> = Vec::new();
    let mut index_by_game: HashMap<Hash, usize> = HashMap::new();
    for (index, curator) in lists.iter().enumerate() {
        for pick in &curator.list.picks {
            if let Some(&pos) = index_by_game.get(&pick.game) {
                let (_, seen, by) = &mut picks[pos];
                if !seen.contains(&index) {
                    seen.push(index);
                    by.push(curator.name.to_owned());
                }
            } else {
                index_by_game.insert(pick.game, picks.len());
                picks.push((pick, vec![index], vec![curator.name.to_owned()]));
            }
        }
    }
    // A stable sort keeps the order of the lists among equals.
    picks.sort_by_key(|(_, _, by)| std::cmp::Reverse(by.len()));
    picks.into_iter().map(|(pick, _, by)| (pick, by)).collect()
}

/// The value given most often; a tie goes to the earliest. `None` — none.
pub fn most_common<T: PartialEq>(votes: impl IntoIterator<Item = T>) -> Option<T> {
    let votes: Vec<T> = votes.into_iter().collect();
    let count = |one: &T| votes.iter().filter(|other| *other == one).count();
    let most = votes.iter().map(count).max()?;
    let first = votes.iter().position(|one| count(one) == most)?;
    votes.into_iter().nth(first)
}

/// Policy §6: a pick is shown, and counts in the size of its curator's list,
/// while a page of it came from the network at most [`ALIVE`] before `now`
/// (`fetched`), the game is installed, the network cannot be reached, or
/// the network has not been asked for its page in this run yet (`missed`:
/// asked, and it did not come).
pub fn alive(fetched: Option<u64>, now: u64, installed: bool, offline: bool, missed: bool) -> bool {
    installed || offline || !missed || fetched.is_some_and(|at| now.saturating_sub(at) <= ALIVE)
}

/// How long after the page of its game last came from a seeder a favorite
/// stays ([`unseeded`]).
pub const FAVORITE_KEPT: u64 = 30 * 86_400;
/// The same for a mark «flagged»: longer, so a game its seeders stop giving
/// for a month does not shed the mark.
pub const MARK_KEPT: u64 = 90 * 86_400;

/// Policy §6: a favorite or a mark «flagged» of a game goes once its page
/// came from a seeder last more than `kept` before `now` (`fetched`), the
/// network was asked for it in this run and did not give it, the first such
/// miss was at least [`RECHECK`] ago (`missed`: its time, given only when
/// it missed in this run — one failure after a long pause is not enough),
/// and the network can be reached. A game the showcase never had a page of
/// keeps both.
pub fn unseeded(
    fetched: Option<u64>,
    now: u64,
    kept: u64,
    offline: bool,
    missed: Option<u64>,
) -> bool {
    let missed = missed.is_some_and(|since| now.saturating_sub(since) >= RECHECK);
    !offline && missed && fetched.is_some_and(|at| now.saturating_sub(at) > kept)
}

/// «Отборочные»: the last `shown` numbers below `game_count`, newest first.
pub fn fresh_numbers(game_count: u64, shown: u64) -> Vec<u64> {
    let shown = shown.min(FRESH_WINDOW);
    (game_count.saturating_sub(shown).max(1)..game_count)
        .rev()
        .collect()
}

/// Policy §6: a record is in «Отборочные» while its current release was
/// published at most [`QUALIFYING`] ago, by the time `at` of the proof block.
/// A record no curator of the player picked by then is shown no more, and
/// nothing of it is kept.
pub fn qualifying(activation_at: u32, at: u32) -> bool {
    at.saturating_sub(activation_at) <= QUALIFYING
}

/// What copy detection needs of a record: its number, the `content` object
/// of its current release and its `sellerPayout`.
pub struct Facts {
    pub game_id: u64,
    pub content: Option<Hash>,
    pub seller: String,
}

/// Policy §6: a record whose `content` object equals that of a record with a
/// lower number and another `sellerPayout` is a copy of the lowest such one.
/// One equal EXE is no sign; roots differ anyway (each holds its `gameKey`).
pub fn copies(records: &BTreeMap<GameKey, Facts>) -> BTreeMap<GameKey, u64> {
    // Per content hash: (lowest game_id, its seller, lowest game_id with a different seller).
    let mut lowest: HashMap<Hash, (u64, &str, Option<u64>)> = HashMap::new();
    for facts in records.values() {
        let Some(content) = facts.content else {
            continue;
        };
        let entry = lowest
            .entry(content)
            .or_insert((facts.game_id, facts.seller.as_str(), None));
        if facts.game_id < entry.0 {
            if facts.seller.as_str() != entry.1 {
                entry.2 = Some(entry.0);
            }
            entry.0 = facts.game_id;
            entry.1 = facts.seller.as_str();
        } else if facts.seller.as_str() != entry.1
            && entry.2.is_none_or(|second| facts.game_id < second)
        {
            entry.2 = Some(facts.game_id);
        }
    }
    let mut out = BTreeMap::new();
    for (game, facts) in records {
        let Some(content) = facts.content else {
            continue;
        };
        let Some(&(first_id, first_seller, second_id)) = lowest.get(&content) else {
            continue;
        };
        let original = if facts.seller.as_str() != first_seller {
            (first_id < facts.game_id).then_some(first_id)
        } else {
            second_id.filter(|&id| id < facts.game_id)
        };
        if let Some(original) = original {
            out.insert(*game, original);
        }
    }
    out
}

/// A curator is a record that sells nothing: price 0 and `invoiceKey` 0
/// (protocol §6) — the terms a curator record is registered with.
pub fn curator_terms(price: &BigUint, invoice_key: &BigUint) -> Result<()> {
    ensure!(
        *price == BigUint::ZERO,
        "это не список куратора: у записи есть цена"
    );
    ensure!(
        *invoice_key == BigUint::ZERO,
        "это не список куратора: у записи включены квитанции"
    );
    Ok(())
}

/// The proven read `read` is of a curator record: [`curator_terms`] of the
/// record, and no price in effect or pending at the block of the read either.
/// Its manifest kind is checked when the root arrives.
pub fn check_curator(read: &crate::releases::Read) -> Result<()> {
    let record = &read.record;
    curator_terms(record.effective_price(read.at), &record.invoice_key)?;
    if let Some(pending) = &record.pending_price {
        curator_terms(&pending.price, &record.invoice_key)?;
    }
    curator_terms(&record.price, &record.invoice_key)
}

/// Why a text is not the address of a game, in words.
fn refusal(why: NotAddress) -> anyhow::Error {
    anyhow!(match why {
        NotAddress::OtherNetwork => "это адрес или ссылка другой сети TON",
        NotAddress::OtherChain => "адрес TON не из цепи 0: записей игр там нет",
        NotAddress::Unknown =>
            "нужен адрес игры: ссылка dodged://, GameKey (64 hex-цифры) или адрес записи в TON",
    })
}

/// The record `text` names for a reader of `network` — the address of a
/// game in any of its forms (`ids::parse_address`), or the refusal in words.
pub fn game_address(text: &str, network: i32) -> Result<GameKey> {
    ids::parse_address(text, network).map_err(refusal)
}

/// Extracts candidate address strings from structured JSON without mistaking
/// object digests (`blake3`, `enabled`, `manifest`, etc.) for curator records.
fn collect_json_tokens<'a>(value: &'a serde_json::Value, out: &mut Vec<&'a str>) {
    const HASH_FIELDS: &[&str] = &[
        "blake3",
        "manifest",
        "content",
        "source",
        "originalAssets",
        "root",
        "rel",
        "enabled",
        "reviewerKeys",
        "publisher",
        "guardian",
    ];
    match value {
        serde_json::Value::String(s) => out.push(s.as_str()),
        serde_json::Value::Array(items) => {
            for item in items {
                collect_json_tokens(item, out);
            }
        }
        serde_json::Value::Object(map) => {
            if map.contains_key("format") && map.contains_key("payload") {
                if map.get("kind").and_then(|v| v.as_str()) == Some("curator-list") {
                    if let Some(key) = map.get("gameKey").and_then(|v| v.as_str()) {
                        out.push(key);
                    }
                }
                return;
            }
            if let Some(curators) = map.get("curators") {
                collect_json_tokens(curators, out);
                return;
            }
            for (k, v) in map {
                if !HASH_FIELDS.contains(&k.as_str()) {
                    collect_json_tokens(v, out);
                }
            }
        }
        _ => {}
    }
}

/// Curator records in a link, a QR text or a file: every word that is the
/// address of a game of this network. Anything else is skipped.
pub fn curator_keys(text: &str, network: i32) -> Result<Vec<GameKey>> {
    let mut keys = Vec::new();
    let mut why = NotAddress::Unknown;
    let mut push_text = |chunk: &str| {
        for token in chunk.split(|c: char| c.is_whitespace() || ",;\"'<>()[]".contains(c)) {
            match ids::parse_address(token, network) {
                Ok(key) if !keys.contains(&key) => keys.push(key),
                Err(NotAddress::OtherNetwork) => why = NotAddress::OtherNetwork,
                _ => {}
            }
        }
    };
    let trimmed = text.trim();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
    {
        if let Ok(json) = serde_json::from_str::<serde_json::Value>(trimmed) {
            let mut strings = Vec::new();
            collect_json_tokens(&json, &mut strings);
            for s in strings {
                push_text(s);
            }
        }
    } else {
        push_text(text);
    }
    if keys.is_empty() {
        return Err(refusal(why).context("в тексте нет адреса куратора"));
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dodged_package::Label;

    fn key(n: u8) -> Hash {
        [n; 32]
    }

    fn pick(n: u8) -> Pick {
        Pick {
            game: key(n),
            note: None,
            title: format!("Игра {n}"),
            cover: None,
        }
    }

    #[test]
    fn the_most_common_wins_and_a_tie_goes_to_the_earliest() {
        let v = |votes: &[&'static str]| most_common(votes.iter().copied());
        assert_eq!(v(&["vc", "junk"]), Some("vc"));
        assert_eq!(v(&["vc", "junk", "vcs", "vcs"]), Some("vcs"));
        assert_eq!(v(&["vc", "junk", "vc", "x"]), Some("vc"));
        assert_eq!(v(&["junk", "x"]), Some("junk"));
        assert_eq!(v(&[]), None);
    }

    fn label(target: u8, rel: Option<u8>, val: &str) -> Label {
        Label {
            target: key(target),
            rel: rel.map(key),
            release: None,
            val: val.to_owned(),
            built: None,
            at: Vec::new(),
        }
    }

    fn list(picks: &[u8], labels: Vec<Label>) -> CuratorList {
        CuratorList {
            picks: picks.iter().map(|&n| pick(n)).collect(),
            labels,
        }
    }

    #[test]
    fn a_mark_names_its_curator_and_rel_covers_one_release() {
        let a = list(&[1, 2], vec![label(2, None, UNACCEPTABLE)]);
        let b = list(
            &[2],
            vec![label(3, Some(9), UNACCEPTABLE), label(1, None, "broken")],
        );
        let lists = [
            Subscribed {
                name: "А",
                tag: "№1",
                list: &a,
            },
            Subscribed {
                name: "Б",
                tag: "№2",
                list: &b,
            },
        ];
        let two = verdict(&key(2), None, &lists);
        assert_eq!(two.picked_by, vec!["А", "Б"]);
        let mark = |curator: &str, tag: &str| Mark {
            curator: curator.into(),
            tag: tag.into(),
        };
        assert_eq!(two.marks, vec![mark("А", "№1")]);
        // Another value says nothing in the showcase.
        assert!(verdict(&key(1), None, &lists).marks.is_empty());
        // `rel`: that release only.
        assert_eq!(
            verdict(&key(3), Some(&key(9)), &lists).marks,
            vec![mark("Б", "№2")]
        );
        assert!(verdict(&key(3), Some(&key(8)), &lists).marks.is_empty());
        assert!(verdict(&key(3), None, &lists).marks.is_empty());
    }

    #[test]
    fn the_showcase_is_ordered_by_the_number_of_curators() {
        let a = list(&[1, 2, 3], vec![]);
        let b = list(&[3, 4], vec![]);
        let c = list(&[3, 2, 3], vec![]);
        let lists = [
            Subscribed {
                name: "А",
                tag: "",
                list: &a,
            },
            Subscribed {
                name: "Б",
                tag: "",
                list: &b,
            },
            Subscribed {
                name: "В",
                tag: "",
                list: &c,
            },
        ];
        let order: Vec<_> = showcase(&lists)
            .iter()
            .map(|(pick, by)| (pick.game[0], by.len()))
            .collect();
        assert_eq!(order, vec![(3, 3), (2, 2), (1, 1), (4, 1)]);
        assert_eq!(showcase(&lists)[0].0.title, "Игра 3");
    }

    #[test]
    fn new_arrivals_are_the_last_numbers() {
        assert_eq!(fresh_numbers(3, 10), vec![2, 1]);
        assert_eq!(fresh_numbers(1, 10), Vec::<u64>::new());
        assert_eq!(fresh_numbers(100, 10), (90..100).rev().collect::<Vec<_>>());
        assert_eq!(fresh_numbers(1000, 500).len() as u64, FRESH_WINDOW);
        assert_eq!(*fresh_numbers(1000, 500).last().unwrap(), 800);
    }

    /// A pick stays while a page of it came from the network at most 14
    /// days ago; an installed game, a showcase without the network and a
    /// pick the network was not asked about in this run stay too.
    #[test]
    fn a_pick_is_live_for_14_days_after_its_page_came() {
        let now = 100 * 86_400;
        // Asked in this run, and the page did not come.
        assert!(alive(Some(now), now, false, false, true));
        assert!(alive(Some(now - ALIVE), now, false, false, true));
        assert!(!alive(Some(now - ALIVE - 1), now, false, false, true));
        assert!(!alive(None, now, false, false, true));
        assert!(alive(None, now, true, false, true), "installed");
        assert!(alive(Some(0), now, false, true, true), "no network: nothing ages");
        // Not asked yet in this run: a long pause hides nothing by itself.
        assert!(alive(Some(0), now, false, false, false));
        assert_eq!(RECHECK * 2, ALIVE);
    }

    /// A favorite goes 30 days, a mark 90 days after the page last came,
    /// once the network was asked in this run and missed it for a week;
    /// never without a known time and never without the network.
    #[test]
    fn a_favorite_outlives_its_last_page_by_30_days_and_a_mark_by_90() {
        let now = 200 * 86_400;
        let week = Some(now - RECHECK);
        for kept in [FAVORITE_KEPT, MARK_KEPT] {
            assert!(!unseeded(Some(now - kept), now, kept, false, week));
            assert!(unseeded(Some(now - kept - 1), now, kept, false, week));
            assert!(!unseeded(Some(0), now, kept, false, None), "not asked yet");
            let pause = Some(now - RECHECK + 1);
            assert!(!unseeded(Some(0), now, kept, false, pause), "a pause");
            assert!(!unseeded(Some(0), now, kept, true, week), "no network");
            assert!(!unseeded(None, now, kept, false, week), "no page ever");
        }
        let month = now - FAVORITE_KEPT - 1;
        assert!(!unseeded(Some(month), now, MARK_KEPT, false, week));
        assert!(FAVORITE_KEPT > ALIVE && MARK_KEPT == 3 * FAVORITE_KEPT);
    }

    #[test]
    fn a_release_qualifies_for_14_days_by_the_block_time() {
        let published = 1_000_000;
        assert!(qualifying(published, published));
        assert!(qualifying(published, published + 14 * 86_400));
        assert!(!qualifying(published, published + 14 * 86_400 + 1));
        // A block time before the publication (an odd proof) is age 0.
        assert!(qualifying(published, published - 1));
    }

    #[test]
    fn a_copy_has_the_content_of_a_lower_record_and_another_seller() {
        let facts = |game_id, content: Option<u8>, seller: &str| Facts {
            game_id,
            content: content.map(key),
            seller: seller.to_owned(),
        };
        let records = BTreeMap::from([
            (GameKey(key(1)), facts(1, Some(7), "dev")),
            (GameKey(key(2)), facts(5, Some(7), "thief")),
            (GameKey(key(3)), facts(7, Some(7), "dev")),
            (GameKey(key(4)), facts(9, Some(7), "other")),
            (GameKey(key(5)), facts(3, Some(8), "thief")),
            (GameKey(key(6)), facts(4, None, "thief")),
        ]);
        let found = copies(&records);
        assert_eq!(found.get(&GameKey(key(2))), Some(&1));
        // The developer's own second record is no copy of the first...
        assert_eq!(found.get(&GameKey(key(3))), Some(&5));
        // ...but it is one of the thief's lower record with the same bytes.
        assert_eq!(found.get(&GameKey(key(4))), Some(&1));
        assert!(!found.contains_key(&GameKey(key(1))));
        assert!(!found.contains_key(&GameKey(key(5))));
        assert!(!found.contains_key(&GameKey(key(6))));
    }

    #[test]
    fn curators_come_from_links_qr_texts_and_files_of_this_network() {
        let a = GameKey(key(0xab));
        let b = GameKey(key(0xcd));
        let text = format!(
            "Мой куратор: dodged://-3/{a}\n{b}, dodged://-3/{a} dodged://-239/{}",
            GameKey(key(1))
        );
        assert_eq!(curator_keys(&text, -3).unwrap(), vec![a, b]);
        let other = format!("dodged://-239/{a}");
        assert!(format!("{:#}", curator_keys(&other, -3).unwrap_err()).contains("другой сети"));
        assert!(curator_keys("просто текст", -3).is_err());
        // The TON address of the curator's record names it as well.
        let raw = format!("0:{b}");
        let friendly = "kQD_xSij3XI7LTyO8hcm7bNxhNXn3Mj0YCpOXPKdXFPxp1-q";
        let found = curator_keys(&format!("{raw} ({friendly})"), -3).unwrap();
        assert_eq!(found[0], b);
        assert_eq!(
            found[1].to_hex(),
            "ffc528a3dd723b2d3c8ef21726edb37184d5e7dcc8f4602a4e5cf29d5c53f1a7"
        );
        assert!(format!("{:#}", curator_keys(friendly, -239).unwrap_err()).contains("другой сети"));
    }

    #[test]
    fn a_refused_address_says_why() {
        let key = GameKey(key(7));
        assert_eq!(game_address(&format!(" {key} "), -3).unwrap(), key);
        let why = |text: &str| game_address(text, -3).unwrap_err().to_string();
        assert!(why(&format!("dodged://-239/{key}")).contains("другой сети"));
        assert!(why(&format!("-1:{key}")).contains("не из цепи 0"));
        assert!(why("Fixture").contains("нужен адрес игры"));
    }

    #[test]
    fn a_curator_sells_nothing() {
        let zero = BigUint::ZERO;
        let one = BigUint::from(1u8);
        assert!(curator_terms(&zero, &zero).is_ok());
        assert!(curator_terms(&one, &zero).is_err());
        assert!(curator_terms(&zero, &one).is_err());
        // A proven read of a record: its price and its invoice key.
        let record = crate::releases::tests::record([0; 32], 1, 0);
        let read = |change: fn(&mut dodged_ton::read::GameMutable)| {
            let mut record = record.clone();
            change(&mut record);
            crate::releases::Read {
                game_id: 1,
                record,
                at: 100,
            }
        };
        assert!(check_curator(&read(|_| {})).is_ok());
        assert!(check_curator(&read(|record| record.price = 1u8.into())).is_err());
        assert!(check_curator(&read(|record| {
            record.pending_price = Some(dodged_ton::read::PendingPrice {
                price: 1u8.into(),
                price_usd: 0u8.into(),
                usd_rate: tonlib_core::TonAddress::NULL,
                activation_at: 500,
            });
        }))
        .is_err());
        assert!(check_curator(&read(|record| record.invoice_key = 1u8.into())).is_err());
    }

    #[test]
    fn curators_sharing_a_name_count_separately_in_the_showcase() {
        let a = list(&[1], vec![]);
        let b = list(&[1], vec![]);
        let c = list(&[2], vec![]);
        let lists = [
            Subscribed {
                name: "Тёзка",
                tag: "№1",
                list: &a,
            },
            Subscribed {
                name: "Тёзка",
                tag: "№2",
                list: &b,
            },
            Subscribed {
                name: "Другой",
                tag: "№3",
                list: &c,
            },
        ];
        let ordered = showcase(&lists);
        assert_eq!(ordered[0].0.game, key(1));
        assert_eq!(ordered[0].1.len(), 2);
        assert_eq!(ordered[1].0.game, key(2));
    }

    #[test]
    fn structured_json_extracts_curators_without_digest_fields_or_game_manifests() {
        let curator = GameKey(key(0x41));
        let digest = GameKey(key(0x77));
        let saved_json = serde_json::json!({
            "curators": [curator.to_hex()],
            "enabled": { curator.to_hex(): digest.to_hex() },
            "reviewerKeys": { curator.to_hex(): { "publisher": digest.to_hex(), "guardian": digest.to_hex() } }
        })
        .to_string();
        assert_eq!(curator_keys(&saved_json, -3).unwrap(), vec![curator]);

        let game_manifest = serde_json::json!({
            "format": 3,
            "kind": "game",
            "gameKey": curator.to_hex(),
            "payload": { "content": { "blake3": digest.to_hex(), "size": 10 } }
        })
        .to_string();
        assert!(curator_keys(&game_manifest, -3).is_err());

        let list_manifest = serde_json::json!({
            "format": 3,
            "kind": "curator-list",
            "gameKey": curator.to_hex(),
            "payload": { "list": { "blake3": digest.to_hex(), "size": 10 }, "objects": [] }
        })
        .to_string();
        assert_eq!(curator_keys(&list_manifest, -3).unwrap(), vec![curator]);
    }
}
