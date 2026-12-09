use super::*;
use dodged_sdk_proto::ids::TESTNET;
use dodged_sdk_proto::ticket::{rights, Delegation, WalletRef, MAX_LIFETIME_SECS, WALLET_V4R2};
use ed25519_dalek::SigningKey;
use std::cell::Cell;

const GAME: GameKey = GameKey([4; 32]);
const NOW: u64 = 1_800_000_000;
const PARENT: Hash = [0xa0; 32];

/// The delegation of wallet `n` (key `n…n`) to device `n ^ 0x80`, from a
/// week ago.
fn delegation(n: u8) -> Delegation {
    delegation_to(n, 1, n ^ 0x80, Vec::new())
}

/// Delegation `seq` of wallet `n` to device key `device…device`, revoking
/// `revoked`.
fn delegation_to(n: u8, seq: u32, device: u8, revoked: Vec<[u8; 32]>) -> Delegation {
    let from = NOW - 7 * 86_400;
    let mut d = Delegation {
        wallet: WalletRef {
            version: WALLET_V4R2,
            wallet_id: 698_983_191,
            public_key: [0; 32],
        },
        network: TESTNET,
        seq,
        not_before: from as u32,
        expires: (from + u64::from(MAX_LIFETIME_SECS)) as u32,
        device_key: device_key(device),
        enc_key: [0; 32],
        rights: rights::PROPOSE,
        revoked,
        signed_at: from,
        signature: [0; 64],
    };
    d.sign(&SigningKey::from_bytes(&[n; 32]));
    d
}

fn device_key(device: u8) -> [u8; 32] {
    SigningKey::from_bytes(&[device; 32])
        .verifying_key()
        .to_bytes()
}

fn wallet(n: u8) -> [u8; 32] {
    delegation(n).wallet.address().unwrap()
}

/// An offer of wallet `n` in `slot`, signed `ago` seconds before [`NOW`],
/// of the tree `tree`.
fn offer(n: u8, slot: u8, ago: u64, tree: u8) -> Vec<u8> {
    signed(delegation(n), n ^ 0x80, slot, ago, [tree; 32])
}

/// An offer under `delegation` signed by device `device…device`.
fn signed(delegation: Delegation, device: u8, slot: u8, ago: u64, tree: Hash) -> Vec<u8> {
    let change = Change {
        game_key: GAME.0,
        slot,
        signed_at: NOW - ago,
        delegation,
        parent: Some(PARENT),
        source: Some(Source {
            blake3: tree,
            size: 100,
        }),
    };
    change.sign(&SigningKey::from_bytes(&[device; 32]))
}

fn found(offer: Vec<u8>, net: &str) -> Found {
    Found {
        offer,
        node: [net.len() as u8; 32],
        net: net.to_owned(),
    }
}

fn id(tree: u8) -> String {
    hex::encode([tree; 32])
}

/// The line of the offer of wallet `n` in `slot` of the tree `tree`.
fn line(n: u8, slot: u8, tree: u8) -> Line {
    Line {
        wallet: raw(n),
        slot,
        id: id(tree),
    }
}

/// A pass at [`NOW`] that finds `found`; answers how many offers were
/// verified.
fn pass_with(
    state: &Path,
    found: &[Found],
    free: bool,
    paid: &dyn Fn(&[u8; 32]) -> Option<bool>,
) -> usize {
    let checked = Cell::new(0);
    let verify = |offer: Unverified| {
        checked.set(checked.get() + 1);
        verified(offer)
    };
    let ask = |game: GameKey, _: &[[u8; 32]]| {
        assert_eq!(game, GAME);
        found.to_vec()
    };
    pass(state, GAME, TESTNET, NOW, free, &ask, paid, &verify).unwrap();
    checked.get()
}

fn unread(_: &[u8; 32]) -> Option<bool> {
    None
}

fn shelves_of(state: &Path, free: bool) -> Shelves {
    shelves(state, GAME, TESTNET, NOW, free, Some(&PARENT), &[], &|_| {
        None
    })
}

fn wallets(rows: &[Row]) -> Vec<String> {
    rows.iter().map(|row| row.wallet.clone()).collect()
}

fn raw(n: u8) -> String {
    format!("0:{}", hex::encode(wallet(n)))
}

/// A hidden wallet is dropped before its signatures are checked (§9а.11),
/// and an offer held already is not checked again.
#[test]
fn a_hidden_wallet_is_not_checked() {
    let state = tempfile::tempdir().unwrap();
    let first = [found(offer(1, 0, 600, 1), "net-a")];
    assert_eq!(pass_with(state.path(), &first, true, &unread), 1);
    mark(
        state.path(),
        GAME,
        TESTNET,
        NOW,
        &line(1, 0, 1),
        Mark::HideWallet,
    )
    .unwrap();
    let next = [
        found(offer(1, 0, 60, 2), "net-a"),
        found(offer(1, 1, 60, 3), "net-a"),
        found(offer(2, 0, 60, 4), "net-b"),
    ];
    assert_eq!(pass_with(state.path(), &next, true, &unread), 1);
    // The same bytes again: only where they came from.
    let again = [found(offer(2, 0, 60, 4), "net-c")];
    assert_eq!(pass_with(state.path(), &again, true, &unread), 0);
    let shelves = shelves_of(state.path(), true);
    assert_eq!(wallets(&shelves.others), [raw(2)]);
    assert!(shelves.paid.is_none(), "a free record has no «Оплатившие»");
    // A forged signature is not taken.
    let mut forged = offer(3, 0, 60, 5);
    let last = forged.len() - 1;
    forged[last] ^= 1;
    pass_with(state.path(), &[found(forged, "net-d")], true, &unread);
    assert_eq!(shelves_of(state.path(), true).others.len(), 1);
}

/// Of two offers of one wallet and slot the later stays; a wallet is one
/// row of «Прочие», its newest offer.
#[test]
fn the_later_offer_of_a_slot_stays() {
    let state = tempfile::tempdir().unwrap();
    let both = [
        found(offer(1, 0, 100, 1), "net-a"),
        found(offer(1, 0, 50, 2), "net-a"),
    ];
    pass_with(state.path(), &both, true, &unread);
    let older = [found(offer(1, 0, 100, 1), "net-a")];
    assert_eq!(pass_with(state.path(), &older, true, &unread), 0);
    let rows = shelves_of(state.path(), true).others;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].id.clone(), rows[0].signed_at), (id(2), NOW - 50));
    assert!(rows[0].current && rows[0].parent == hex::encode(PARENT));
    // The wallet as people copy it: main makes it, non-bounceable.
    let shown = tonlib_core::TonAddress::new(0, tonlib_core::TonHash::from(wallet(1)));
    assert_eq!(
        rows[0].wallet_shown,
        shown.to_base64_url_flags(true, crate::ton_reads::TESTNET)
    );
    // Another slot of the same wallet: still one row, the newest.
    pass_with(
        state.path(),
        &[found(offer(1, 3, 10, 3), "net-a")],
        true,
        &unread,
    );
    let rows = shelves_of(state.path(), true).others;
    assert_eq!((rows.len(), rows[0].id.clone()), (1, id(3)));
    assert_eq!(
        find(state.path(), GAME, TESTNET, NOW, &line(1, 0, 2))
            .unwrap()
            .slot,
        0
    );
}

/// 256 offers signed an hour ahead fill the book past [`MAX_HELD`]: an
/// offer from the future stands behind every present one, so the honest
/// offer stays, and it is given away first.
#[test]
fn offers_from_the_future_push_out_no_present_one() {
    let state = tempfile::tempdir().unwrap();
    let honest = [found(offer(1, 0, 60, 1), "net-a")];
    pass_with(state.path(), &honest, true, &unread);
    let ahead = |n: u8, slot: u8| {
        let change = Change {
            game_key: GAME.0,
            slot,
            signed_at: NOW + 3600,
            delegation: delegation(n),
            parent: Some(PARENT),
            source: Some(Source {
                blake3: [n; 32],
                size: 100,
            }),
        };
        let device = SigningKey::from_bytes(&[n ^ 0x80; 32]);
        found(change.sign(&device), "net-b")
    };
    let future: Vec<Found> = (2..=33)
        .flat_map(|n| (0..8).map(move |slot| ahead(n, slot)))
        .collect();
    assert_eq!(future.len(), MAX_HELD);
    assert_eq!(pass_with(state.path(), &future, true, &unread), MAX_HELD);
    assert_eq!(record(state.path(), GAME).found.len(), MAX_HELD);
    let honest_line = line(1, 0, 1);
    assert!(find(state.path(), GAME, TESTNET, NOW, &honest_line).is_ok());
    let objects = BTreeSet::from([[7; 32]]);
    for line in [line(2, 0, 2), honest_line] {
        opened(state.path(), GAME, TESTNET, NOW, &line, &objects);
    }
    assert_eq!(given(state.path(), GAME, TESTNET, NOW)[0], honest[0].offer);
}

/// 320 fresh offers of one network fill the book past [`MAX_HELD`]: an
/// older offer of another network, whose license is not read yet, stays —
/// the strangers are kept one of each network in turn.
#[test]
fn one_network_pushes_out_no_offer_of_another() {
    let state = tempfile::tempdir().unwrap();
    let honest = [found(offer(1, 0, 600, 1), "net-a")];
    pass_with(state.path(), &honest, true, &unread);
    let crowd: Vec<Found> = (2..=41u8)
        .flat_map(|n| (0..8).map(move |slot| found(offer(n, slot, 10, n), "net-b")))
        .collect();
    assert!(crowd.len() > MAX_HELD);
    pass_with(state.path(), &crowd, true, &unread);
    assert_eq!(record(state.path(), GAME).found.len(), MAX_HELD);
    assert!(find(state.path(), GAME, TESTNET, NOW, &line(1, 0, 1)).is_ok());
}

/// Five wallets of one network: four rows, the newest left out (§9а.3).
#[test]
fn one_network_gives_four_rows() {
    let state = tempfile::tempdir().unwrap();
    let five: Vec<Found> = (1..=5u8)
        .map(|n| found(offer(n, 0, 10 * u64::from(n), n), "198.51.100.0/24"))
        .collect();
    pass_with(state.path(), &five, true, &unread);
    let others = wallets(&shelves_of(state.path(), true).others);
    assert_eq!(others, [raw(2), raw(3), raw(4), raw(5)]);
    // A wallet also seen in a quieter network counts there.
    pass_with(
        state.path(),
        &[found(offer(1, 0, 10, 1), "203.0.113.0/24")],
        true,
        &unread,
    );
    assert_eq!(shelves_of(state.path(), true).others.len(), 5);
}

/// At most 16 licenses a pass, one of each network in turn; «да» is kept
/// for ever, «нет» until the wallet signs another offer.
#[test]
fn licenses_are_read_sixteen_a_pass() {
    let state = tempfile::tempdir().unwrap();
    let many: Vec<Found> = (1..=20u8)
        .map(|n| found(offer(n, 0, 1000 - u64::from(n), n), &format!("net{n:02}")))
        .collect();
    let asked = Cell::new(0);
    let paid = |w: &[u8; 32]| {
        asked.set(asked.get() + 1);
        Some(*w == wallet(1))
    };
    pass_with(state.path(), &many, false, &paid);
    assert_eq!(asked.get(), CHECKS);
    pass_with(state.path(), &many, false, &paid);
    assert_eq!(asked.get(), 20, "the four left");
    pass_with(state.path(), &many, false, &paid);
    assert_eq!(asked.get(), 20, "nothing new");
    let shelves = shelves_of(state.path(), false);
    assert_eq!(wallets(shelves.paid.as_ref().unwrap()), [raw(1)]);
    assert_eq!(shelves.others.len(), 19);
    // A new offer of wallet 2: its license is read again.
    pass_with(
        state.path(),
        &[found(offer(2, 0, 1, 99), "net02")],
        false,
        &paid,
    );
    assert_eq!(asked.get(), 21);
}

/// «В участники» and back; «Скрыть» hides one offer.
#[test]
fn marks_move_and_hide_rows() {
    let state = tempfile::tempdir().unwrap();
    let two = [
        found(offer(1, 0, 60, 1), "net-a"),
        found(offer(1, 1, 30, 2), "net-a"),
        found(offer(2, 0, 60, 3), "net-b"),
    ];
    pass_with(state.path(), &two, true, &unread);
    mark(
        state.path(),
        GAME,
        TESTNET,
        NOW,
        &line(1, 0, 1),
        Mark::Member,
    )
    .unwrap();
    let shelves = shelves_of(state.path(), true);
    assert_eq!(shelves.members.len(), 2, "every offer of a member");
    assert_eq!(wallets(&shelves.others), [raw(2)]);
    mark(state.path(), GAME, TESTNET, NOW, &line(1, 1, 2), Mark::Hide).unwrap();
    assert_eq!(shelves_of(state.path(), true).members.len(), 1);
    mark(
        state.path(),
        GAME,
        TESTNET,
        NOW,
        &line(1, 0, 1),
        Mark::Unmember,
    )
    .unwrap();
    let shelves = shelves_of(state.path(), true);
    assert!(shelves.members.is_empty());
    assert_eq!(shelves.others.len(), 2);
    let none = Line {
        id: "00000000".into(),
        ..line(1, 0, 1)
    };
    assert!(mark(state.path(), GAME, TESTNET, NOW, &none, Mark::Hide).is_err());
    let other_slot = line(1, 2, 1);
    assert!(mark(state.path(), GAME, TESTNET, NOW, &other_slot, Mark::Hide).is_err());
}

/// Two offers whose keys share the first 8 hex the page shows: each is
/// found, hidden and kept by its full key.
#[test]
fn offers_of_one_prefix_are_two() {
    let state = tempfile::tempdir().unwrap();
    let (first, mut second) = ([7; 32], [7; 32]);
    second[31] = 8;
    let both = [
        found(signed(delegation(1), 1 ^ 0x80, 0, 60, first), "net-a"),
        found(signed(delegation(1), 1 ^ 0x80, 1, 30, second), "net-a"),
    ];
    pass_with(state.path(), &both, true, &unread);
    let line_of = |slot: u8, tree: Hash| Line {
        wallet: raw(1),
        slot,
        id: hex::encode(tree),
    };
    let short = Line {
        id: hex::encode(&first[..4]),
        ..line_of(0, first)
    };
    assert!(find(state.path(), GAME, TESTNET, NOW, &short).is_err());
    let got = find(state.path(), GAME, TESTNET, NOW, &line_of(1, second)).unwrap();
    assert_eq!(got.source.unwrap().blake3, second);
    let hidden = line_of(1, second);
    mark(state.path(), GAME, TESTNET, NOW, &hidden, Mark::Hide).unwrap();
    let rows = shelves_of(state.path(), true).others;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, hex::encode(first));
}

/// A device key revoked by a delegation with a higher `seq` loses its
/// offers, now and later; a renewal on the same device or another device
/// of the wallet takes nothing away (identity §2.4).
#[test]
fn a_revoked_device_key_loses_its_offers() {
    let state = tempfile::tempdir().unwrap();
    let old = [
        found(offer(1, 0, 600, 1), "net-a"),
        found(offer(1, 1, 600, 2), "net-a"),
    ];
    pass_with(state.path(), &old, true, &unread);
    assert_eq!(record(state.path(), GAME).found.len(), 2);
    // A renewal on the same device and a second device: all three act.
    let renewal = delegation_to(1, 2, 1 ^ 0x80, Vec::new());
    let second = delegation_to(1, 1, 0x42, Vec::new());
    let more = [
        found(signed(renewal, 1 ^ 0x80, 2, 300, [5; 32]), "net-a"),
        found(signed(second, 0x42, 3, 300, [6; 32]), "net-a"),
    ];
    assert_eq!(pass_with(state.path(), &more, true, &unread), 2);
    assert_eq!(record(state.path(), GAME).found.len(), 4);
    // The wallet moves to a new device and revokes the old key.
    let newer = delegation_to(1, 3, 0x41, vec![device_key(1 ^ 0x80)]);
    let renewed = [found(signed(newer, 0x41, 0, 60, [3; 32]), "net-a")];
    assert_eq!(pass_with(state.path(), &renewed, true, &unread), 1);
    let held = record(state.path(), GAME).found;
    // Slot 0 renewed by the new device; slots 1 and 2 of the old key left,
    // slot 3 of the second device stays.
    assert_eq!(held.len(), 2, "the revoked key's slots 1 and 2 left");
    // The stolen key signs anew under the old delegation: not even checked.
    let stolen = [found(offer(1, 4, 10, 4), "net-b")];
    assert_eq!(pass_with(state.path(), &stolen, true, &unread), 0);
    let book = record(state.path(), GAME);
    assert_eq!(book.found.len(), 2);
    assert_eq!(
        book.revoked.len(),
        1,
        "the revocation of a held wallet stays"
    );
}

/// The book replaced the offer of a slot while «Принять» showed its window:
/// the merged wallet still becomes a member, and the line gone gives back
/// nothing and fails nothing.
#[test]
fn an_offer_replaced_under_the_window_still_makes_a_member() {
    let state = tempfile::tempdir().unwrap();
    pass_with(
        state.path(),
        &[found(offer(1, 0, 600, 1), "net-a")],
        true,
        &unread,
    );
    let accepting = line(1, 0, 1);
    pass_with(
        state.path(),
        &[found(offer(1, 0, 60, 2), "net-a")],
        true,
        &unread,
    );
    assert!(find(state.path(), GAME, TESTNET, NOW, &accepting).is_err());
    member(state.path(), GAME, &wallet(1)).unwrap();
    assert!(taken(state.path(), GAME, TESTNET, NOW, &accepting).is_empty());
    let shelves = shelves_of(state.path(), true);
    assert_eq!(wallets(&shelves.members), [raw(1)]);
}

/// A revocation stays while the book holds something of its wallet and
/// leaves with the wallet's last offer: strangers cannot grow the book.
#[test]
fn revocations_leave_with_the_wallet() {
    let state = tempfile::tempdir().unwrap();
    let delegation = delegation_to(1, 2, 0x43, vec![device_key(0x44)]);
    let offer = [found(signed(delegation, 0x43, 0, 60, [1; 32]), "net-a")];
    pass_with(state.path(), &offer, true, &unread);
    assert_eq!(record(state.path(), GAME).revoked.len(), 1);
    // A month later the offer is gone, and so is the revocation.
    let later = NOW + 31 * 86_400;
    let ask = |_: GameKey, _: &[[u8; 32]]| Vec::new();
    pass(
        state.path(),
        GAME,
        TESTNET,
        later,
        true,
        &ask,
        &unread,
        &verified,
    )
    .unwrap();
    let book = record(state.path(), GAME);
    assert!(book.found.is_empty());
    assert!(book.revoked.is_empty());
}

/// Wallet 2 signs the listing of wallet 1 again: the same id, two lines.
/// A mark of one line leaves the other alone (§9а.1, §9а.11).
#[test]
fn a_line_is_its_wallet_and_slot() {
    let state = tempfile::tempdir().unwrap();
    let both = [
        found(offer(1, 0, 60, 1), "net-a"),
        found(offer(2, 0, 30, 1), "net-b"),
    ];
    pass_with(state.path(), &both, true, &unread);
    let spam = line(2, 0, 1);
    let found = find(state.path(), GAME, TESTNET, NOW, &spam).unwrap();
    assert_eq!(found.wallet(), Some(wallet(2)));
    mark(state.path(), GAME, TESTNET, NOW, &spam, Mark::Hide).unwrap();
    assert_eq!(wallets(&shelves_of(state.path(), true).others), [raw(1)]);
    mark(state.path(), GAME, TESTNET, NOW, &spam, Mark::HideWallet).unwrap();
    mark(
        state.path(),
        GAME,
        TESTNET,
        NOW,
        &line(1, 0, 1),
        Mark::Member,
    )
    .unwrap();
    let shelves = shelves_of(state.path(), true);
    assert_eq!(wallets(&shelves.members), [raw(1)]);
    assert!(shelves.others.is_empty());
    let record = record(state.path(), GAME);
    assert_eq!(
        record.hidden_wallets,
        BTreeSet::from([hex::encode(wallet(2))])
    );
    assert_eq!(record.members, BTreeSet::from([hex::encode(wallet(1))]));
}

/// The role gives away the offers of others whose objects it keeps, of
/// members first; an offer accepted leaves them.
#[test]
fn opened_offers_are_given_away() {
    let state = tempfile::tempdir().unwrap();
    let three = [
        found(offer(1, 0, 60, 1), "net-a"),
        found(offer(2, 0, 30, 2), "net-b"),
        found(offer(3, 0, 10, 3), "net-c"),
    ];
    pass_with(state.path(), &three, true, &unread);
    let objects = BTreeSet::from([[7; 32]]);
    for (n, tree) in [(1, 1), (2, 2)] {
        opened(
            state.path(),
            GAME,
            TESTNET,
            NOW,
            &line(n, 0, tree),
            &objects,
        );
    }
    let given_now = || given(state.path(), GAME, TESTNET, NOW);
    assert_eq!(given_now(), [offer(2, 0, 30, 2), offer(1, 0, 60, 1)]);
    mark(
        state.path(),
        GAME,
        TESTNET,
        NOW,
        &line(1, 0, 1),
        Mark::Member,
    )
    .unwrap();
    assert_eq!(given_now(), [offer(1, 0, 60, 1), offer(2, 0, 30, 2)]);
    taken(state.path(), GAME, TESTNET, NOW, &line(1, 0, 1));
    assert_eq!(given_now(), [offer(2, 0, 30, 2)]);
    assert_eq!(games(state.path()), [GAME]);
}

/// A revocation takes the slot; what opening put into the store leaves
/// with the offer.
#[test]
fn a_revocation_frees_the_objects_of_its_offer() {
    let state = tempfile::tempdir().unwrap();
    pass_with(
        state.path(),
        &[found(offer(1, 0, 60, 1), "net-a")],
        true,
        &unread,
    );
    opened(
        state.path(),
        GAME,
        TESTNET,
        NOW,
        &line(1, 0, 1),
        &BTreeSet::from([[7; 32]]),
    );
    let revocation = Change {
        game_key: GAME.0,
        slot: 0,
        signed_at: NOW - 10,
        delegation: delegation(1),
        parent: None,
        source: None,
    }
    .sign(&SigningKey::from_bytes(&[0x81; 32]));
    let checked = Cell::new(0);
    let verify = |offer: Unverified| {
        checked.set(checked.get() + 1);
        verified(offer)
    };
    let ask = |_: GameKey, _: &[[u8; 32]]| vec![found(revocation.clone(), "net-a")];
    let gone = pass(
        state.path(),
        GAME,
        TESTNET,
        NOW,
        true,
        &ask,
        &unread,
        &verify,
    )
    .unwrap();
    assert_eq!(gone, [[7; 32]]);
    assert!(shelves_of(state.path(), true).others.is_empty());
    // A month later nothing is left.
    let later = NOW + 31 * 86_400;
    let none = |_: GameKey, _: &[[u8; 32]]| Vec::new();
    pass(
        state.path(),
        GAME,
        TESTNET,
        later,
        true,
        &none,
        &unread,
        &verify,
    )
    .unwrap();
    assert!(record(state.path(), GAME).found.is_empty());
}

/// A listing of `files`, each an object of its own.
fn listing(files: &[(&str, &str)]) -> Content {
    let files: Vec<String> = (files.iter())
        .map(|(path, text)| {
            format!(
                r#"{{"path":"{path}","size":{},"blake3":"{}"}}"#,
                text.len(),
                blake3::hash(text.as_bytes()).to_hex()
            )
        })
        .collect();
    Content::decode(format!(r#"{{"files":[{}],"packs":[]}}"#, files.join(",")).as_bytes()).unwrap()
}

/// «Принято» by the hashes: every path the offer changed is so in the
/// current release; an empty change is never accepted.
#[test]
fn accepted_is_a_fact_of_the_hashes() {
    let parent = listing(&[("a", "1"), ("b", "1"), ("old", "x")]);
    let offer = listing(&[("a", "2"), ("b", "1"), ("c", "1")]);
    let release = listing(&[("a", "2"), ("b", "3"), ("c", "1"), ("d", "1")]);
    assert!(accepted(&parent, &offer, &release));
    let other = listing(&[("a", "3"), ("b", "1"), ("c", "1")]);
    assert!(!accepted(&parent, &offer, &other), "one file differs");
    let kept = listing(&[("a", "2"), ("c", "1"), ("old", "x")]);
    assert!(
        !accepted(&parent, &offer, &kept),
        "a removed file is still there"
    );
    assert!(!accepted(&parent, &parent, &parent), "an empty change");
}

/// «Принято в релизе №N»: of the chain №7 → №6 → №5, the oldest release of
/// the unbroken run from the current one that holds the offer by the hashes.
#[test]
fn accepted_in_is_the_oldest_of_the_last_run() {
    let parent = listing(&[("a", "1"), ("b", "1")]);
    let offer = listing(&[("a", "2"), ("b", "1")]);
    let with = listing(&[("a", "2"), ("b", "5")]);
    let without = listing(&[("a", "3"), ("b", "1")]);
    // №5, №6, №7 active at 500, 600, 700; the offer signed at 550.
    let chain = [(7, 700, [7; 32]), (6, 600, [6; 32]), (5, 500, [5; 32])];
    let signed_at = |holds: &[u32], signed: u64| {
        let release = |n: u32| match holds.contains(&n) {
            true => &with,
            false => &without,
        };
        let takes = |at: &Hash| Some(accepted(&parent, &offer, release(u32::from(at[0]))));
        oldest_run(&chain, signed, takes)
    };
    let of = |holds: &[u32]| signed_at(holds, 550);
    assert_eq!(of(&[6, 7]), (Some(6), true));
    assert_eq!(of(&[7]), (Some(7), true));
    assert_eq!(of(&[5, 7]), (Some(7), true), "the last run counts");
    assert_eq!(of(&[]), (None, true));
    assert_eq!(
        signed_at(&[5, 6, 7], 400),
        (Some(5), false),
        "the chain ended: not sure"
    );
    // Signed after №7 came out with these files: a copy, never «принято».
    assert_eq!(signed_at(&[6, 7], 750), (None, true));
    assert_eq!(signed_at(&[7], 750), (None, true));
    assert_eq!(signed_at(&[7], 650), (Some(7), true), "signed before №7");
    assert_eq!(
        of(&[5, 6, 7]),
        (None, true),
        "№5 had it before the signature"
    );
    // A release whose listing is not on this disk ends the run, unsure.
    let unread = |at: &Hash| (at[0] == 7).then_some(true);
    assert_eq!(oldest_run(&chain, 550, unread), (Some(7), false));
    let source = Source {
        blake3: [1; 32],
        size: 1,
    };
    assert_eq!(accepted_in(&PARENT, &source, 1, &[]), None, "no chain");
}

/// A participant a thank-you may go to: a member of the book or the wallet
/// of an offer the shelves show; a hidden offer and a hidden wallet are not.
#[test]
fn known_is_a_member_or_a_visible_offer() {
    let state = tempfile::tempdir().unwrap();
    let three = [
        found(offer(1, 0, 60, 1), "net-a"),
        found(offer(2, 0, 60, 2), "net-b"),
        found(offer(3, 0, 60, 3), "net-c"),
    ];
    pass_with(state.path(), &three, true, &unread);
    let known = |n: u8| known(state.path(), GAME, TESTNET, NOW, &wallet(n));
    assert!(known(1) && known(2) && known(3));
    assert!(!known(4), "no offer, no member");
    // The window names the wallet back as the row gave it.
    assert_eq!(wallet_of(&raw(1)), Some(wallet(1)));
    assert_eq!(wallet_of(&hex::encode(wallet(1))), None, "no workchain");
    mark(state.path(), GAME, TESTNET, NOW, &line(2, 0, 2), Mark::Hide).unwrap();
    assert!(!known(2), "its only offer is hidden");
    let hide_wallet = Mark::HideWallet;
    mark(
        state.path(),
        GAME,
        TESTNET,
        NOW,
        &line(3, 0, 3),
        hide_wallet,
    )
    .unwrap();
    assert!(!known(3), "a hidden wallet");
    // A member whose offer left the book is known still.
    member(state.path(), GAME, &wallet(5)).unwrap();
    assert!(known(5));
}

/// The rows of the authors of the record are marked, and the members of the
/// book without a row of their own come once, after the shelves.
#[test]
fn authors_are_marked_and_members_come_once() {
    let state = tempfile::tempdir().unwrap();
    let two = [
        found(offer(1, 0, 60, 1), "net-a"),
        found(offer(2, 0, 30, 2), "net-b"),
    ];
    pass_with(state.path(), &two, true, &unread);
    mark(
        state.path(),
        GAME,
        TESTNET,
        NOW,
        &line(1, 0, 1),
        Mark::Member,
    )
    .unwrap();
    member(state.path(), GAME, &wallet(5)).unwrap();
    member(state.path(), GAME, &wallet(6)).unwrap();
    let hide = Mark::HideWallet;
    // Wallet 6 is a member, then hidden: no longer one.
    pass_with(
        state.path(),
        &[found(offer(6, 0, 20, 6), "net-c")],
        true,
        &unread,
    );
    mark(state.path(), GAME, TESTNET, NOW, &line(6, 0, 6), hide).unwrap();
    let authors = [wallet(2), wallet(5)];
    let shelves = shelves(
        state.path(),
        GAME,
        TESTNET,
        NOW,
        true,
        None,
        &authors,
        &|_| None,
    );
    assert_eq!(wallets(&shelves.members), [raw(1)]);
    assert!(!shelves.members[0].author);
    assert_eq!(wallets(&shelves.others), [raw(2)]);
    assert!(
        shelves.others[0].author,
        "the publisher or the payout address"
    );
    let known: Vec<(String, bool)> = (shelves.known_members.iter())
        .map(|m| (m.wallet.clone(), m.author))
        .collect();
    assert_eq!(
        known,
        [(raw(5), true)],
        "not wallet 1 again, not the hidden 6"
    );
}
