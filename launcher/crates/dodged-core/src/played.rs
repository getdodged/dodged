//! How long the player played each game (`state/played.json`): seconds by
//! GameKey and by minute. «VIP» reads it to say which games were played and
//! for how long. The time is the launcher's own count of a running game
//! process.

use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

const FILE: &str = "played.json";
const MINUTE: u64 = 60;
const DAY: u64 = 86_400;
const MINUTES_PER_DAY: u64 = DAY / MINUTE;

/// Days kept: twice what «VIP» looks back at.
const KEEP_DAYS: u64 = 60;
/// Games kept at most: the one played longest ago gives way.
const MAX_GAMES: usize = 256;
/// Seconds of one day that count for one game: a process that never exits
/// does not take the share of the games that were really played.
const DAY_CAP: u64 = 4 * 3_600;

/// Seconds played by unix minute (`now / 60`) of each game.
type Played = BTreeMap<String, BTreeMap<u64, u64>>;

#[derive(Default)]
struct Stored(Played);

impl Serialize for Stored {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct View<'a> {
            minutes: &'a Played,
        }
        View { minutes: &self.0 }.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Stored {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        use serde::de::Error;
        let top = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let parse_slots = |obj: &serde_json::Map<String, serde_json::Value>, scale: u64| {
            let mut slots = BTreeMap::new();
            for (k, v) in obj {
                let key = k.parse::<u64>().map_err(D::Error::custom)?;
                let secs = v.as_u64().ok_or_else(|| D::Error::custom("seconds must be u64"))?;
                slots.insert(key.saturating_mul(scale), secs);
            }
            Ok(slots)
        };
        if top.len() == 1 {
            if let Some(serde_json::Value::Object(games)) = top.get("minutes") {
                if games.values().all(|v| v.is_object()) {
                    let mut played = Played::new();
                    for (game, v) in games {
                        let obj = v.as_object().ok_or_else(|| D::Error::custom("game entry must be object"))?;
                        played.insert(game.clone(), parse_slots(obj, 1)?);
                    }
                    return Ok(Self(played));
                }
            }
        }
        let mut played = Played::new();
        for (game, v) in &top {
            let obj = v.as_object().ok_or_else(|| D::Error::custom("legacy game entry must be object"))?;
            played.insert(game.clone(), parse_slots(obj, MINUTES_PER_DAY)?);
        }
        Ok(Self(played))
    }
}

fn load_minutes(path: &Path) -> Played {
    crate::load_json::<Stored>(path)
        .map(|s| s.0)
        .unwrap_or_default()
}

/// The game `game` (a GameKey, 64 hex digits) ran `seconds` more at `now`.
/// Writes are bounded only by physical wall time per UTC day (`DAY = 86 400 s`);
/// the [`DAY_CAP`] (4 h/day) is enforced on read per queried window so playing
/// earlier on the same day before `BuyVip` never drops afternoon VIP playtime.
/// Slots older than [`KEEP_DAYS`] are dropped.
pub fn add(state: &Path, game: &str, now: u64, seconds: u64) -> Result<()> {
    if seconds == 0 {
        return Ok(());
    }
    crate::update_json(&state.join(FILE), |Stored(played): &mut Stored| {
        let minute = now / MINUTE;
        let today = minute / MINUTES_PER_DAY;
        let day_start = today * MINUTES_PER_DAY;
        let slots = played.entry(game.to_owned()).or_default();
        let used: u64 = slots
            .range(day_start..day_start + MINUTES_PER_DAY)
            .fold(0u64, |acc, (_, &s)| acc.saturating_add(s));
        let added = seconds.min(DAY.saturating_sub(used));
        if added > 0 {
            let entry = slots.entry(minute).or_default();
            *entry = entry.saturating_add(added);
        }
        for slots in played.values_mut() {
            slots.retain(|&slot, _| (slot / MINUTES_PER_DAY) + KEEP_DAYS > today);
        }
        played.retain(|_, slots| !slots.is_empty());
        while played.len() > MAX_GAMES {
            let last = |slots: &BTreeMap<u64, u64>| slots.keys().next_back().copied();
            let oldest = played.iter().min_by_key(|(_, slots)| last(slots));
            let Some(oldest) = oldest.map(|(key, _)| key.clone()) else {
                break;
            };
            played.remove(&oldest);
        }
        Ok(())
    })
}

/// The seconds each game was played from the minute of `from` on, the longest
/// played first; each UTC day is counted up to [`DAY_CAP`]. Hours played
/// earlier on the same day before `from` (before `BuyVip` or in the previous
/// period) are not counted.
pub fn since(state: &Path, from: u64) -> Vec<(String, u64)> {
    in_range(state, from / MINUTE, None)
}

/// The seconds each game was played during `[from, to)` (by half-open minute
/// slots `from / 60 .. to / 60`, exact 43 200 slots for a 30-day period with
/// zero overlap between consecutive periods), the longest played first, with
/// each UTC day capped at [`DAY_CAP`].
pub fn between(state: &Path, from: u64, to: u64) -> Vec<(String, u64)> {
    if to <= from {
        return Vec::new();
    }
    let from_minute = from / MINUTE;
    let to_minute = to / MINUTE;
    in_range(state, from_minute, Some(to_minute))
}

/// GameKeys (64 lowercase hex digits) with any recorded playtime in
/// `state/played.json`, so games launched before durable `preferences.launched`
/// tracking existed remain eligible for curator collections.
pub fn known_games(state: &Path) -> BTreeSet<String> {
    load_minutes(&state.join(FILE))
        .into_iter()
        .filter(|(game, slots)| crate::is_hex64(game) && slots.values().any(|&s| s > 0))
        .map(|(game, _)| game)
        .collect()
}

fn in_range(state: &Path, from_minute: u64, to_minute: Option<u64>) -> Vec<(String, u64)> {
    let played = load_minutes(&state.join(FILE));
    let counted = |slots: &BTreeMap<u64, u64>| -> u64 {
        let mut by_day = BTreeMap::<u64, u64>::new();
        let iter: Box<dyn Iterator<Item = (&u64, &u64)>> = match to_minute {
            Some(end) if end > from_minute => Box::new(slots.range(from_minute..end)),
            Some(_) => return 0,
            None => Box::new(slots.range(from_minute..)),
        };
        for (&minute, &seconds) in iter {
            let day = by_day.entry(minute / MINUTES_PER_DAY).or_default();
            *day = day.saturating_add(seconds).min(DAY_CAP);
        }
        by_day.values().sum()
    };
    let mut games: Vec<(String, u64)> = played
        .iter()
        .map(|(game, slots)| (game.clone(), counted(slots)))
        .filter(|(_, seconds)| *seconds > 0)
        .collect();
    games.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    games
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn play_time_is_summed_from_timestamp_and_old_days_are_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        assert!(since(state, 0).is_empty());
        let day = |n: u64| n * DAY + 120;
        add(state, "aa", day(10), 600).unwrap();
        add(state, "aa", day(10) + 600, 300).unwrap();
        add(state, "aa", day(20), 60).unwrap();
        add(state, "bb", day(20), 5_000).unwrap();
        let all = [("bb".to_owned(), 5_000), ("aa".to_owned(), 960)];
        assert_eq!(since(state, 0), all);
        assert_eq!(since(state, day(10)), all);
        assert_eq!(
            since(state, 11 * DAY),
            [("bb".to_owned(), 5_000), ("aa".to_owned(), 60)]
        );
        assert_eq!(since(state, day(20)), since(state, 11 * DAY));
        assert!(since(state, 21 * DAY).is_empty());
        // A later day drops what is older than the kept days.
        add(state, "bb", day(10 + KEEP_DAYS), 1).unwrap();
        assert_eq!(
            since(state, 0),
            [("bb".to_owned(), 5_001), ("aa".to_owned(), 60)]
        );
    }

    #[test]
    fn hours_before_period_start_on_same_day_are_not_counted() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let morning = 50 * DAY + 2 * 3_600;
        let boundary = 50 * DAY + 14 * 3_600;
        let evening = 50 * DAY + 15 * 3_600;
        add(state, "before", morning, 3_600).unwrap();
        add(state, "after", evening, 1_800).unwrap();
        assert_eq!(since(state, boundary), [("after".to_owned(), 1_800)]);
    }

    #[test]
    fn between_bounds_both_ends_of_a_vip_period() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        // Use a non-60-aligned BuyVip timestamp to verify exact half-open minute slicing.
        let start = 100 * DAY + 30;
        let end = start + 30 * DAY;
        add(state, "early", start - 60, 600).unwrap();
        add(state, "inside", start + 3_600, 1_200).unwrap();
        add(state, "late", end, 900).unwrap();
        assert_eq!(between(state, start, end), [("inside".to_owned(), 1_200)]);
        assert!(between(state, end, start).is_empty());
        assert!(between(state, start, start).is_empty());
        // Pre-BuyVip 4h morning play on Day 1 must NOT starve afternoon post-BuyVip play.
        let buy = 200 * DAY + 14 * 3_600 + 17;
        add(state, "same_day", 200 * DAY + 2 * 3_600, DAY_CAP).unwrap();
        add(state, "same_day", buy + 1_800, 3_600).unwrap();
        assert_eq!(
            between(state, buy, buy + 30 * DAY),
            [("same_day".to_owned(), 3_600)]
        );
    }

    #[test]
    fn legacy_day_entries_are_read_and_migrated() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        let legacy: Played = BTreeMap::from([(
            "aa".to_owned(),
            BTreeMap::from([(20_000u64, 1_200u64)]),
        )]);
        crate::atomic_json(&state.join(FILE), &legacy).unwrap();
        assert_eq!(since(state, 20_000 * DAY), [("aa".to_owned(), 1_200)]);
        add(state, "aa", 20_000 * DAY + 600, 300).unwrap();
        assert_eq!(since(state, 20_000 * DAY), [("aa".to_owned(), 1_500)]);
    }

    /// A process that never exits counts no more than the cap of a day.
    #[test]
    fn a_day_counts_up_to_its_cap() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        add(state, "aa", 5 * DAY, 20 * 3_600).unwrap();
        add(state, "aa", 6 * DAY, 3_600).unwrap();
        assert_eq!(since(state, 0), [("aa".to_owned(), DAY_CAP + 3_600)]);
    }

    #[test]
    fn the_game_played_longest_ago_gives_way() {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path();
        add(state, "old", 5 * DAY, 10).unwrap();
        for n in 0..MAX_GAMES as u64 {
            add(state, &format!("{n:04}"), 6 * DAY, 10).unwrap();
        }
        let kept = since(state, 0);
        assert_eq!(kept.len(), MAX_GAMES);
        assert!(kept.iter().all(|(game, _)| game != "old"));
    }
}
