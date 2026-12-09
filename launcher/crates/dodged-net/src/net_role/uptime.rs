//! The uptime of the DHT contacts (policy §5): for each Mainline contact the
//! time it was first seen and the days it answered, and the networks this
//! host had in any session, kept between sessions in
//! `state/net/dht-uptime.json`, and the one rule that picks from them the
//! nodes the holder of a place on the Board writes there. Nothing here is
//! sent anywhere: main asks (`BoardNodes`), checks again and signs.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::candidates::network;
use crate::is_global_unicast;

/// The file next to `dht-contacts.json`.
pub(super) const FILE: &str = "dht-uptime.json";
/// Contacts the book keeps; the one that answered longest ago gives way.
const MAX_SEEN: usize = 1024;
/// Own networks the book keeps; the one seen first gives way.
const MAX_OWN: usize = 1024;
const DAY: u64 = 86_400;
/// A candidate was first seen this long ago, answered on this many days,
/// and answered within the last [`FRESH`] seconds.
const MIN_SEEN: u64 = 3 * DAY;
const MIN_DAYS: u32 = 3;
const FRESH: u64 = 10 * 60;
/// A written node that did not answer within this many seconds is silent.
const SILENT_AFTER: u64 = 3_600;

/// What the book knows of one contact; unix seconds.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Seen {
    /// First seen in the routing table.
    pub first: u64,
    /// Its last answer to a query of this node; 0: none yet.
    pub last: u64,
    /// The days (UTC) it answered on.
    pub days: u32,
}

/// What the book keeps between sessions.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Book {
    pub contacts: BTreeMap<SocketAddr, Seen>,
    /// The IPv4 /24 and IPv6 /48 of the global addresses this host had in
    /// any session, the first seen first: never a node of a place.
    pub own: Vec<IpAddr>,
}

/// The book of `root`; a missing or broken file is an empty book.
pub(super) fn load(root: &Path) -> Book {
    std::fs::read(root.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub(super) fn save(root: &Path, book: &Book) -> anyhow::Result<()> {
    std::fs::create_dir_all(root)?;
    dodged_package::replace_file(&root.join(FILE), &serde_json::to_vec(book)?)
}

/// Writes into `book` what the routing table shows at `now`: each contact
/// `(address, when it last answered)`. A new contact is first seen now; an
/// answer on a later day than the last one adds a day.
pub(super) fn observe(book: &mut Book, contacts: &[(SocketAddr, Option<u64>)], now: u64) {
    let book = &mut book.contacts;
    for (addr, answered) in contacts {
        let seen = book.entry(*addr).or_insert(Seen {
            first: now,
            ..Seen::default()
        });
        if let Some(at) = answered.filter(|at| *at > seen.last) {
            if seen.last == 0 || seen.last / DAY != at / DAY {
                seen.days += 1;
            }
            seen.last = at;
        }
    }
    while book.len() > MAX_SEEN {
        let stale = book.iter().min_by_key(|(_, seen)| (seen.last, seen.first));
        let Some(stale) = stale.map(|(addr, _)| *addr) else {
            break;
        };
        book.remove(&stale);
    }
}

/// Remembers in `book` the networks of `mine`, the addresses this session
/// has, that are global: no address of them is a node of a place, in this
/// session or a later one. Whether this session knows its public address —
/// one of `mine` is global.
pub(super) fn remember_own(book: &mut Book, mine: &[IpAddr]) -> bool {
    let mut public = false;
    for ip in mine
        .iter()
        .filter(|ip| is_global_unicast(ip.to_canonical()))
    {
        public = true;
        let net = network(*ip);
        if !book.own.contains(&net) {
            book.own.push(net);
        }
    }
    let over = book.own.len().saturating_sub(MAX_OWN);
    book.own.drain(..over);
    public
}

/// The nodes for a place on the Board at `now`, at most `count`; none while
/// this session does not know its public address (`mine`, its addresses,
/// has no global one), so as never to write it. Of the contacts first seen
/// at least 3 days ago that answered on at least 3 days and within the last
/// 10 minutes, none of this host (`own`: an address of its interfaces) or
/// of a network it had in any session; the longest seen first, then the
/// most days, by [`place_nodes`].
pub(super) fn candidates(
    book: &mut Book,
    now: u64,
    mine: &[IpAddr],
    own: impl Fn(IpAddr) -> bool,
    count: usize,
) -> Vec<SocketAddr> {
    if !remember_own(book, mine) {
        return Vec::new();
    }
    let mut fit: Vec<(&SocketAddr, &Seen)> = (book.contacts.iter())
        .filter(|(addr, seen)| {
            !own(addr.ip())
                && !book.own.contains(&network(addr.ip()))
                && now.saturating_sub(seen.first) >= MIN_SEEN
                && seen.days >= MIN_DAYS
                && seen.last != 0
                && now.saturating_sub(seen.last) <= FRESH
        })
        .collect();
    fit.sort_by_key(|(addr, seen)| (seen.first, std::cmp::Reverse(seen.days), **addr));
    place_nodes(fit.into_iter().map(|(addr, _)| *addr), count)
}

/// The nodes a place on the Board may name, of `addrs` in their order:
/// global unicast with a port, one per IPv4 /24 or IPv6 /48, at most
/// `count`. The role picks by it, and main checks by it again what the
/// role named before the node key signs.
pub fn place_nodes(addrs: impl IntoIterator<Item = SocketAddr>, count: usize) -> Vec<SocketAddr> {
    let mut chosen: Vec<SocketAddr> = Vec::new();
    for addr in addrs {
        if chosen.len() == count {
            break;
        }
        if addr.port() != 0
            && is_global_unicast(addr.ip())
            && chosen.iter().all(|c| network(c.ip()) != network(addr.ip()))
        {
            chosen.push(addr);
        }
    }
    chosen
}

/// How many of `written` did not answer within the last hour at `now`.
pub(super) fn silent(book: &Book, written: &[SocketAddr], now: u64) -> usize {
    let book = &book.contacts;
    let answered = |addr: &SocketAddr| {
        let canonical = SocketAddr::new(addr.ip().to_canonical(), addr.port());
        (book.get(addr).or_else(|| book.get(&canonical)))
            .is_some_and(|seen| seen.last != 0 && now.saturating_sub(seen.last) <= SILENT_AFTER)
    };
    written.iter().filter(|addr| !answered(addr)).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_900_000_000;

    fn addr(s: &str) -> SocketAddr {
        s.parse().unwrap()
    }

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    fn seen(first_days_ago: u64, days: u32, last_secs_ago: u64) -> Seen {
        Seen {
            first: NOW - first_days_ago * DAY,
            last: NOW - last_secs_ago,
            days,
        }
    }

    fn none(_: IpAddr) -> bool {
        false
    }

    /// A session that knows its public address, in a network no contact has.
    const PUBLIC: &str = "45.33.0.1";

    fn book_of(contacts: &[(SocketAddr, Seen)]) -> Book {
        Book {
            contacts: contacts.iter().copied().collect(),
            own: Vec::new(),
        }
    }

    /// A contact is first seen once; each later day it answered adds a day,
    /// answers of one day add one; the book keeps the ones that answered
    /// last.
    #[test]
    fn the_book_counts_days_and_keeps_the_latest() {
        let (a, b) = (addr("8.8.8.8:6881"), addr("[2a00:1450::1]:6881"));
        let mut book = Book::default();
        observe(&mut book, &[(a, None), (b, Some(NOW - 30))], NOW);
        assert_eq!(
            book.contacts[&a],
            Seen {
                first: NOW,
                last: 0,
                days: 0
            }
        );
        assert_eq!(
            book.contacts[&b],
            Seen {
                first: NOW,
                last: NOW - 30,
                days: 1
            }
        );
        // Later the same day, then the next day, then an old answer again.
        observe(
            &mut book,
            &[(a, Some(NOW + 60)), (b, Some(NOW + 60))],
            NOW + 300,
        );
        observe(&mut book, &[(b, Some(NOW + DAY))], NOW + DAY);
        observe(&mut book, &[(b, Some(NOW + 10))], NOW + DAY + 300);
        assert_eq!(
            book.contacts[&a],
            Seen {
                first: NOW,
                last: NOW + 60,
                days: 1
            }
        );
        assert_eq!(
            book.contacts[&b],
            Seen {
                first: NOW,
                last: NOW + DAY,
                days: 2
            }
        );

        let many: Vec<(SocketAddr, Option<u64>)> = (0..MAX_SEEN as u32 + 2)
            .map(|i| {
                let answered = NOW + 2 * DAY + u64::from(i);
                (SocketAddr::new(IpAddr::V4(i.into()), 1), Some(answered))
            })
            .collect();
        observe(&mut book, &many, NOW + 2 * DAY);
        assert_eq!(book.contacts.len(), MAX_SEEN);
        assert!(
            !book.contacts.contains_key(&a) && !book.contacts.contains_key(&b),
            "they answered first"
        );
        assert!(book.contacts.contains_key(&many.last().unwrap().0));
    }

    /// The rule: global, seen 3 days, answered on 3 days and within 10
    /// minutes, the longest seen first, then the most days, one per /24 or
    /// /48, never this host's own addresses or networks, at most four.
    #[test]
    fn candidates_are_the_longest_seen_global_answering_ones() {
        let mut book = book_of(&[
            (addr("1.1.1.1:6881"), seen(30, 20, 60)),
            (addr("1.1.1.2:6881"), seen(40, 30, 60)), // the same /24, seen longer
            (addr("9.9.9.9:6881"), seen(10, 3, 600)),
            (addr("[2a00:1450:4001::1]:6881"), seen(10, 9, 0)),
            (addr("[2a00:1450:4001:1::2]:6881"), seen(20, 9, 0)), // the same /48
            (addr("[2a01:4f8::1]:6881"), seen(10, 5, 0)),
            (addr("4.4.4.4:6881"), seen(50, 50, 601)), // silent for more than 10 minutes
            (addr("5.5.5.5:6881"), seen(2, 3, 0)),     // seen less than 3 days
            (addr("6.6.6.6:6881"), seen(50, 2, 0)),    // answered on 2 days
            (addr("7.7.7.7:0"), seen(50, 50, 0)),      // no port
            (addr("192.168.1.10:6881"), seen(50, 50, 0)), // a private address
            (addr("100.64.0.1:6881"), seen(50, 50, 0)), // CGNAT
            (addr("127.0.0.1:6881"), seen(50, 50, 0)),
            (addr("[fe80::1]:6881"), seen(50, 50, 0)),
            (addr("203.0.113.5:6881"), seen(50, 50, 0)), // documentation
            (addr("11.0.0.1:6881"), seen(60, 60, 0)),    // this host's network
            (addr("12.0.0.1:6881"), seen(60, 60, 0)),    // an address of this host
        ]);
        let mine = [ip(PUBLIC), ip("11.0.0.9")];
        let own = |ip: IpAddr| ip == "12.0.0.1".parse::<IpAddr>().unwrap();
        assert_eq!(
            candidates(&mut book, NOW, &mine, own, 4),
            [
                addr("1.1.1.2:6881"),
                addr("[2a00:1450:4001:1::2]:6881"),
                addr("[2a01:4f8::1]:6881"),
                addr("9.9.9.9:6881"),
            ]
        );
        // Without the own rules their networks are the longest seen.
        let mut fresh = book_of(&book.contacts.clone().into_iter().collect::<Vec<_>>());
        let top = candidates(&mut fresh, NOW, &[ip(PUBLIC)], none, 1);
        assert_eq!(top, [addr("11.0.0.1:6881")]);
        assert_eq!(candidates(&mut fresh, NOW, &[ip(PUBLIC)], none, 9).len(), 6);
        assert!(candidates(&mut Book::default(), NOW, &[ip(PUBLIC)], none, 4).is_empty());
    }

    /// Policy §5, «свой адрес не пишется никогда»: the networks of every
    /// session are remembered in the book and kept out in later sessions
    /// too; a session that knows no public address of its own names none.
    #[test]
    fn the_own_networks_of_every_session_are_never_candidates() {
        let root = tempfile::tempdir().unwrap();
        let contacts = [
            (addr("31.0.0.7:6881"), seen(30, 20, 0)), // the network of session 1
            (addr("[2a02:6b8:1::5]:6881"), seen(25, 20, 0)), // the network of session 2
            (addr("8.8.8.8:6881"), seen(20, 20, 0)),
        ];
        // Session 1: its public address is in 31.0.0.0/24.
        let mut book = book_of(&contacts);
        let first = candidates(
            &mut book,
            NOW,
            &[ip("31.0.0.1"), ip("192.168.1.2")],
            none,
            4,
        );
        assert_eq!(first, [addr("[2a02:6b8:1::5]:6881"), addr("8.8.8.8:6881")]);
        assert_eq!(book.own, [ip("31.0.0.0")], "only the global network");
        save(root.path(), &book).unwrap();
        // Session 2, another address: the network of session 1 stays out.
        let mut book = load(root.path());
        let second = candidates(&mut book, NOW, &[ip("2a02:6b8:1:0:1::9")], none, 4);
        assert_eq!(second, [addr("8.8.8.8:6881")]);
        assert_eq!(book.own, [ip("31.0.0.0"), ip("2a02:6b8:1::")]);
        // A session that knows only private addresses: no candidates, nothing new remembered.
        let before = book.clone();
        assert!(
            candidates(&mut book, NOW, &[ip("192.168.1.2"), ip("fe80::1")], none, 4).is_empty()
        );
        assert!(candidates(&mut book, NOW, &[], none, 4).is_empty());
        assert_eq!(book, before);
        // remember_own alone (each saved contact list) says whether the public address is known.
        assert!(remember_own(&mut book, &[ip("8.8.8.4")]));
        assert!(!remember_own(&mut book, &[ip("10.0.0.1")]));
        assert!(
            candidates(&mut book, NOW, &[ip(PUBLIC)], none, 4).is_empty(),
            "8.8.8.0/24 is own now"
        );
        // The book keeps at most MAX_OWN networks; the first seen gives way.
        let many: Vec<IpAddr> = (0..MAX_OWN as u32 + 3)
            .map(|i| IpAddr::V4((0x2000_0000 + (i << 8)).into()))
            .collect();
        remember_own(&mut book, &many);
        assert_eq!(book.own.len(), MAX_OWN);
        assert_eq!(book.own.last(), Some(&network(*many.last().unwrap())));
    }

    /// Main checks what the role names by the same rule: global unicast with
    /// a port, one per /24 or /48, in the order named, at most `count`.
    #[test]
    fn place_nodes_keep_global_ones_with_a_port_one_per_network() {
        let named = [
            addr("192.168.1.1:1"),
            addr("8.8.8.8:1"),
            addr("8.8.8.9:1"),
            addr("9.9.9.9:0"),
            addr("[::ffff:1.1.1.1]:1"),
            addr("[2a00:1450::1]:1"),
            addr("1.0.0.1:1"),
            addr("4.4.4.4:1"),
        ];
        assert_eq!(
            place_nodes(named, 3),
            [
                addr("8.8.8.8:1"),
                addr("[2a00:1450::1]:1"),
                addr("1.0.0.1:1")
            ]
        );
        assert!(place_nodes([addr("127.0.0.1:6881")], 4).is_empty());
    }

    /// Of the first seen at the same time, more days first.
    #[test]
    fn of_the_same_age_more_days_go_first() {
        let mut book = book_of(&[
            (addr("1.1.1.1:1"), seen(10, 4, 0)),
            (addr("2.2.2.2:1"), seen(10, 7, 0)),
        ]);
        assert_eq!(
            candidates(&mut book, NOW, &[ip(PUBLIC)], none, 4),
            [addr("2.2.2.2:1"), addr("1.1.1.1:1")]
        );
    }

    /// A written node is silent unless it answered within the hour.
    #[test]
    fn written_nodes_that_did_not_answer_within_the_hour_are_silent() {
        let book = book_of(&[
            (addr("1.1.1.1:1"), seen(10, 4, 3_600)),
            (addr("2.2.2.2:1"), seen(10, 4, 3_601)),
            (addr("3.3.3.3:1"), seen(10, 0, NOW)),
        ]);
        let written = [
            addr("1.1.1.1:1"),
            addr("[::ffff:1.1.1.1]:1"),
            addr("2.2.2.2:1"),
            addr("3.3.3.3:1"),
            addr("4.4.4.4:1"),
        ];
        assert_eq!(silent(&book, &written, NOW), 3);
        assert_eq!(silent(&book, &[], NOW), 0);
    }

    /// The book reads back as written; a broken file is an empty book.
    #[test]
    fn the_book_is_kept_in_its_file() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(load(root.path()), Book::default());
        let mut book = book_of(&[(addr("[2a00:1450::1]:6881"), seen(3, 3, 0))]);
        book.own.push(ip("31.0.0.0"));
        save(root.path(), &book).unwrap();
        assert_eq!(load(root.path()), book);
        std::fs::write(root.path().join(FILE), b"[1,").unwrap();
        assert_eq!(load(root.path()), Book::default());
    }
}
