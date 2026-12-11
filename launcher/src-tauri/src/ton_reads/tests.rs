//! Tests of the TON reads: the identity of a game and the `#[ignore]` stands
//! on the deployed testnet family, with the helpers other stands share.

use super::*;

/// A developer's testnet build is another launcher than the mainnet one:
/// another value of the start with Windows, another instance.
#[test]
fn the_testnet_launcher_is_another_instance() {
    assert_eq!(instance(false), "DODGED");
    assert_eq!(instance(true), "DODGED-testnet");
    assert_eq!(INSTANCE, instance(TESTNET));
}

/// Games of the launcher are records of the embedded open-1 testnet family:
/// the GameKey of `gameId` 1 names the GameSale of
/// `spec/vectors/ton/addresses.json`, under this network's StoreRoot.
#[test]
fn game_identity_is_the_open_1_game_sale() {
    let vectors: Value =
        serde_json::from_str(include_str!("../../../../spec/vectors/ton/addresses.json")).unwrap();
    let testnet = &vectors["networks"]["testnet"];
    let game = game_key_by_id(1).unwrap();
    let identity = game_identity(game);
    assert_eq!(identity.network, "ton-testnet");
    assert_eq!(identity.store_root, testnet["storeRoot"].as_str().unwrap());
    assert_eq!(
        identity.game_sale,
        testnet["gameSales"][0]["address"].as_str().unwrap()
    );
    assert_eq!(testnet["gameSales"][0]["gameId"], "1");
    assert_eq!(identity.game_key().unwrap(), game.0);
    assert_eq!(sale(game).to_hex(), identity.game_sale);
}

#[test]
fn ton_reads_gate_prioritizes_interactive_over_background() {
    use std::sync::{Arc, Mutex};
    let gate = Arc::new(Gate::new());
    let order = Arc::new(Mutex::new(Vec::<&'static str>::new()));
    let hold = gate.enter(Priority::Background);

    let g1 = gate.clone();
    let o1 = order.clone();
    let bg = std::thread::spawn(move || {
        let _guard = g1.enter(Priority::Background);
        o1.lock().unwrap().push("bg");
    });

    // Wait until bg is waiting on the gate, then queue an interactive waiter.
    std::thread::sleep(Duration::from_millis(30));
    let g2 = gate.clone();
    let o2 = order.clone();
    let fg = std::thread::spawn(move || {
        let _guard = g2.enter(Priority::Interactive);
        o2.lock().unwrap().push("fg");
    });
    while gate.state.lock().unwrap().interactive_waiting == 0 {
        std::thread::sleep(Duration::from_millis(5));
    }

    drop(hold);
    fg.join().unwrap();
    bg.join().unwrap();
    assert_eq!(*order.lock().unwrap(), vec!["fg", "bg"]);

    // Thread-local `in_background` scope switches `default_priority()` and restores on exit.
    assert_eq!(default_priority(), Priority::Interactive);
    in_background(|| assert_eq!(default_priority(), Priority::Background));
    assert_eq!(default_priority(), Priority::Interactive);

    // Offline circuit breaker: arms on mark_offline and resets on clear_offline.
    assert!(!gate.is_offline_now());
    gate.mark_offline(Duration::from_secs(20));
    assert!(gate.is_offline_now());
    gate.clear_offline();
    assert!(!gate.is_offline_now());
    assert!(is_offline_error(&anyhow::anyhow!(ReadError::Offline).context("wrapped")));
    assert!(!is_offline_error(&anyhow::anyhow!("contract error")));
}

#[test]
fn ton_reads_user_liteservers_allow_local_and_ignore_broken() {
    let state = tempfile::tempdir().unwrap();
    assert!(user_servers(state.path()).is_empty());
    let file = state.path().join(USER_LITESERVERS_FILE);
    let key = "n4VDnSCUuSpjnCyUk9e3QOOd6o0ItSWYbTnW3Wnn8wk=";
    // 127.0.0.1 = 2130706433
    let cfg = format!(
        r#"{{"liteservers":[{{"ip":2130706433,"port":4924,"id":{{"@type":"pub.ed25519","key":"{key}"}}}}],"validator":"ignored"}}"#
    );
    std::fs::write(&file, cfg).unwrap();
    let list = user_servers(state.path());
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].addr.to_string(), "127.0.0.1:4924");

    std::fs::write(&file, "not valid json").unwrap();
    assert!(user_servers(state.path()).is_empty());
}

#[test]
fn ton_reads_fallback_send_is_sequential_and_sanitizes_errors() {
    // TON Center succeeds -> TonAPI is never called.
    let mut second_called = false;
    fallback_send_with(
        "abc",
        |_| Ok(()),
        |_| {
            second_called = true;
            Ok(())
        },
    )
    .unwrap();
    assert!(!second_called);

    // TON Center fails -> TonAPI runs and succeeds.
    fallback_send_with(
        "abc",
        |_| anyhow::bail!("tc 429"),
        |boc| {
            assert_eq!(boc, "abc");
            second_called = true;
            Ok(())
        },
    )
    .unwrap();
    assert!(second_called);

    // Both fail -> combined error mentions both gateways.
    let err = fallback_send_with(
        "abc",
        |_| anyhow::bail!("tc down"),
        |_| anyhow::bail!("ta down"),
    )
    .unwrap_err()
    .to_string();
    assert!(err.contains("TON Center") && err.contains("TonAPI"));

    // Duplicate message detection & error truncation/sanitization.
    assert!(is_duplicate_message(r#"{"error":"Duplicate Message"}"#));
    assert!(!is_duplicate_message(r#"{"error":"cannot apply"}"#));
    let raw_html = format!("<html>\n\t{}</html>", "x".repeat(500));
    let clean = short_gateway_error(&raw_html);
    assert!(!clean.contains('\n') && !clean.contains('\t'));
    assert!(clean.chars().count() <= 161);
}

/// The nodes of the places of a proven read of the Board are saved for the
/// next start of the role, each once, and read back without the places
/// whose term has run out since; a file of another Board, a broken one and
/// none give nothing.
#[test]
fn ton_reads_board_nodes_are_saved_for_the_next_start() {
    use dodged_ton::board::{BoardState, Proposal};
    let state = tempfile::tempdir().unwrap();
    assert!(saved_board_nodes_at(state.path(), 0).is_empty());
    let addr = |text: &str| text.parse::<std::net::SocketAddr>().unwrap();
    let place = |byte: u8, expires_at: u32, nodes: Vec<std::net::SocketAddr>| Proposal {
        record: [byte; 32],
        expires_at,
        paid: BigUint::ZERO,
        node_key: [byte; 32],
        nodes_seq: 1,
        nodes_at: 1,
        nodes,
    };
    let board = |proposals: Vec<Proposal>| BoardState {
        treasury: family().treasury.clone(),
        prices: family().board.prices.clone(),
        proposals,
    };
    // Addresses of the documentation ranges: nothing is routed there.
    // Nothing is judged here: the role drops what it cannot use.
    let all = [
        addr("203.0.113.7:6881"),
        addr("[2001:db8::1]:1"),
        addr("10.0.0.1:0"),
    ];
    let read = board(vec![
        place(1, 2000, vec![all[0]]),
        place(2, 1000, vec![all[1], all[0]]),
        place(3, 3000, vec![all[2]]),
        place(4, 4000, vec![]),
    ]);
    save_board_nodes(state.path(), &read, 500).unwrap();
    assert_eq!(saved_board_nodes_at(state.path(), 500), all);
    assert_eq!(saved_board_nodes_at(state.path(), 999), all);
    assert_eq!(saved_board_nodes_at(state.path(), 1000), [all[0], all[2]]);
    assert_eq!(saved_board_nodes_at(state.path(), 2000), [all[2]]);
    assert!(saved_board_nodes_at(state.path(), 3000).is_empty());
    let file = state.path().join(BOARD_NODES_FILE);
    let saved: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["board"], family().board.address.to_hex());
    assert_eq!(saved["readAt"], 500);

    // More addresses than a Board holds: no more than its places are saved.
    let many = (0..12u8)
        .map(|i| {
            place(
                i,
                2000,
                (0..4)
                    .map(|j| addr(&format!("[2001:db8::{i}:{j}]:1")))
                    .collect(),
            )
        })
        .collect();
    save_board_nodes(state.path(), &board(many), 500).unwrap();
    let kept = saved_board_nodes_at(state.path(), 500);
    assert_eq!(kept.len(), dodged_ipc::MAX_BOARD_NODES);

    // The nodes of another Board (another network, another family).
    let mut other = saved.clone();
    other["board"] = "0:00".into();
    std::fs::write(&file, other.to_string()).unwrap();
    assert!(saved_board_nodes_at(state.path(), 500).is_empty());
    std::fs::write(&file, "not json").unwrap();
    assert!(saved_board_nodes_at(state.path(), 500).is_empty());
    // The role is valid with what is saved, whatever it is.
    let many = (0..12u8)
        .map(|i| {
            place(
                i,
                2000,
                (0..9)
                    .map(|j| addr(&format!("[2001:db8::{i}:{j}]:1")))
                    .collect(),
            )
        })
        .collect();
    save_board_nodes(state.path(), &board(many), 500).unwrap();
    let network = dodged_ipc::NetworkOptions {
        board_nodes: saved_board_nodes_at(state.path(), 500),
        ..Default::default()
    };
    network.validate().unwrap();
}

// ---- the launcher path on the deployed testnet family (`#[ignore]`) ----
// The records of `contracts/.deploy/open-1-testnet.json`: game A (`gameId`
// 1, 0.1 GRAM, a pending price of 0.15 GRAM — `pendingPriceFixture` of
// `tools/testnet-fixtures/`) and game B (`gameId` 2, paid: 3 GRAM, or the
// `DODGED_PRICE_B` the scenario ran with).

use crate::core::{e2e_wallet, pay_in, Pay, TEST_ANSWER};

const GRAM: u128 = 1_000_000_000;
/// The deployer of the family: it owns a license of A and none of B.
const DEPLOYER: &str = "kQCnN83Tg5-r-2oxrQlUR7bnmNy8rekwQGOTS2WA2MGkJUlY";

pub(crate) fn gram(nano: u128) -> String {
    format!("{}.{:09}", nano / GRAM, nano % GRAM)
}

pub(crate) fn friendly(address: &TonAddress) -> String {
    address.to_base64_url_flags(false, true)
}

pub(crate) fn explorer(address: &TonAddress) -> String {
    format!("https://testnet.tonviewer.com/{}", friendly(address))
}

/// Proven balance of any account at a fresh head (`Action`).
pub(crate) fn balance_of(address: &TonAddress) -> Result<u128> {
    let address = address.clone();
    block(async move {
        let mut store = reads()?.lock().await;
        store.reader.forget_head();
        Ok(store
            .reader
            .account(&address, Freshness::Action)
            .await?
            .balance)
    })
}

/// The last proven transactions of an account, newest first: explorer links.
pub(crate) fn last_transactions(address: &TonAddress, count: usize) -> Result<Vec<String>> {
    let address = address.clone();
    block(async move {
        let mut store = reads()?.lock().await;
        store.reader.forget_head();
        let account = store.reader.account(&address, Freshness::Action).await?;
        let (txs, _) =
            providers::history(&mut store.reader, &account, providers::Cursor::default(), count).await?;
        Ok(txs
            .iter()
            .map(|tx| {
                format!(
                    "https://testnet.tonviewer.com/transaction/{}",
                    hex::encode(tx.hash)
                )
            })
            .collect())
    })
}

fn receipt_paid(game: GameKey, owner: &TonAddress, key: u64) -> Result<bool> {
    let owner = owner.clone();
    let sale = sale(game);
    block(async move {
        let mut store = reads()?.lock().await;
        store.reader.forget_head();
        let key = BigUint::from(key);
        let receipt = store
            .receipt(&sale, &owner, &key, Freshness::Action)
            .await?;
        Ok(receipt.value.paid)
    })
}

/// The access rule of the launch and SDK-ticket gates for any wallet
/// address (the gates take the managed wallet).
fn can_play(game: GameKey, owner: &TonAddress) -> Result<bool> {
    Ok(read_access(game, Some(owner.clone()))? != licenses::Access::Closed)
}

/// Polls a proven read until it holds (each try proves a new head): the one
/// wait of every testnet stand.
pub(crate) fn wait_for(what: &str, mut probe: impl FnMut() -> Result<bool>) -> Result<()> {
    let started = std::time::Instant::now();
    while started.elapsed() < Duration::from_secs(240) {
        if probe()? {
            println!("{what}: {:.0} s", started.elapsed().as_secs_f64());
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(4));
    }
    anyhow::bail!("{what}: not proven in 240 s")
}

/// Reads of the deployed records on the launcher path, no money: the
/// records, their effective price by the block time (§3.7), releases,
/// licenses (§3.10) and the access rule of the gates.
/// `cargo test -p dodged testnet_e2e_reads -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: reads the deployed dodged-open-1 records"]
fn testnet_e2e_reads_the_deployed_games() -> Result<()> {
    let count = root_state()?.game_count;
    println!(
        "StoreRoot {} gameCount {count}",
        explorer(&family().store_root)
    );
    assert!(count >= 3, "games A and B are registered");
    let (a, b) = (game_key_by_id(1)?, game_key_by_id(2)?);
    for (game, id) in [(a, 1), (b, 2)] {
        let info = game_info_impl(game)?;
        let release = release_record(game)?.record.current.unwrap();
        println!(
            "gameId {id} {} GameKey {game}: listed {} frozen {} price {} release {} manifest {:064x}",
            explorer(&sale(game)),
            info.listed,
            info.frozen,
            gram(info.price.parse()?),
            release.release_id,
            release.manifest_hash
        );
        println!(
            "  link {}",
            dodged_sdk_proto::ids::link(family().network_id, &game)
        );
        assert_eq!(info.game_id, id);
        assert!(info.configured && info.listed && !info.frozen);
        assert_eq!(info.current, Some(release.release_id));
    }
    // B is not free; its price is the scenario's (DODGED_PRICE_B, 0.5 GRAM on the deployment of 17.11).
    assert!(game_info_impl(b)?.price.parse::<u128>()? > 0, "B is paid");
    // A: the pending price counts from its activation, by the block time.
    let record = game_record(a, Freshness::Action)?;
    let m = record.value.mutable.as_ref().unwrap();
    let pending = m.pending_price.as_ref().expect("a pending price on A");
    let effective = if record.gen_utime >= pending.activation_at {
        &pending.price
    } else {
        &m.price
    };
    println!(
        "A: price {} pending {} from {} (block time {}): effective {}",
        m.price, pending.price, pending.activation_at, record.gen_utime, effective
    );
    assert_eq!(m.effective_price(record.gen_utime), effective);
    assert_eq!(&listed(a, Freshness::Action)?.1, effective);
    // Licenses by proven reads, and the rule of the gates.
    let deployer = parse_addr(DEPLOYER)?;
    assert!(receipt_paid(a, &deployer, 0)? && can_play(a, &deployer)?);
    assert!(!receipt_paid(b, &deployer, 0)? && !can_play(b, &deployer)?);
    assert!(
        !game_access(b, None)?,
        "a paid game without an account stays closed"
    );
    Ok(())
}

/// The incoming `Share` payouts of two wallets of the scenario
/// (`contracts/scripts/e2e-testnet.mjs`), read from their proven history the
/// way the income screen reads them: the seeder `s1` got the one line of the
/// report of a purchase of game A (role 1; the line is the whole `N`), the
/// curator `r2` of a purchase of game B, of full weight, its part (role 4) —
/// as `split` counts them; nothing is read twice after the cursor.
/// `cargo test -p dodged testnet_incoming_shares -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: reads the payouts of the scenario's seeder and curator"]
fn testnet_incoming_shares_are_read_with_proofs() -> Result<()> {
    const S1: &str = "0:18f7dd97d3a83379df4f18d429cc77ccd7d3fccf3fbb4bc3501dee2cc93a035c";
    const R2: &str = "0:a8b7b81793889359a732cebd63c70f1f69e0399a6b36cae0f6cc0f543ca84c9b";
    let c = &family().constants;
    let min = prices()?.min_payout(c);
    // The prices the scenario paid: the price of each record, before a
    // pending one.
    let price = |id: u64| -> Result<BigUint> {
        Ok(listed(game_key_by_id(id)?, Freshness::Action)?.0.price)
    };
    let line = dodged_ton::split::split(c, &min, &price(1)?, &[], &[1]).lines[0].clone();
    let curator = dodged_ton::split::split(c, &min, &price(2)?, &[10_000], &[]).curators[0].clone();
    assert!(line >= min && curator >= min);
    for (wallet, role, game_id, amount) in [(S1, 1, 1, line), (R2, 4, 2, curator)] {
        let wallet = parse_addr(wallet)?;
        let amount = u128::try_from(&amount)?;
        let (newest, shares) = incoming_shares(&wallet, 0, 64)?;
        for share in &shares {
            println!(
                "{} lt {} time {}: game {} role {} amount {}",
                friendly(&wallet),
                share.lt,
                share.time,
                share.game_id,
                share.role,
                gram(share.amount)
            );
        }
        let found = shares
            .iter()
            .find(|s| s.role == role && s.game_id == game_id && s.amount == amount);
        // Both come from the Receipt of the purchase, which pays every part
        // itself; the income screen does not check that sender.
        assert!(found.is_some(), "{} GRAM of role {role} for game {game_id}", gram(amount));
        assert!(shares.iter().all(|s| s.lt <= newest));
        let again = incoming_shares(&wallet, newest, 64)?;
        assert!(again.1.is_empty());
    }
    Ok(())
}

/// Purchase of a paid game on the launcher path: `Purchase(Access)` after
/// the (injected) confirmation, sent through liteservers → Receipt paid by
/// a proven read → the launch and SDK-ticket gates (`ensure_game_access`,
/// `game_access`) open for this wallet → «Мои игры» from the proven wallet
/// history. Balances before and after are proven too. Also run by the
/// install stand (`delivery::tests::testnet_e2e_installs_release_from_public_seed`).
pub(crate) fn e2e_purchase(game: GameKey) -> Result<()> {
    let (record, price) = listed(game, Freshness::Action)?;
    let price = u128::try_from(&price)?;
    let buyer = e2e_wallet(0)?;
    let seller = record.keys.seller_payout;
    let (buyer0, seller0) = (balance_of(&buyer)?, balance_of(&seller)?);
    if receipt_paid(game, &buyer, 0)? {
        println!("game {game}: license already paid, no new purchase");
    } else {
        // The value is the price, the purchase budget and the rent ahead of
        // the record priced by the proven config; unused gas and what the
        // record does not lack come back.
        e2e_wallet(price + GRAM / 10)?;
        assert!(
            !game_access(game, Some(&buyer))?,
            "closed before the purchase"
        );
        // The stand's own payment settings and providers journal; it
        // answers the payment window itself.
        let settings = tempfile::tempdir()?;
        TEST_ANSWER.set(Some(Box::new(|text| {
            println!("payment window:\n{text}");
            Some(Default::default())
        })));
        let bought = pay_in(game, Pay::License, None, settings.path())
            .map_err(|e| anyhow::anyhow!(e.message()))?;
        println!("Purchase(Access) message {}", bought.hash);
        wait_for("Receipt paid", || receipt_paid(game, &buyer, 0))?;
        let (buyer1, seller1) = (balance_of(&buyer)?, balance_of(&seller)?);
        println!(
            "buyer {} -> {} (spent {}), seller {} -> {} (+{})",
            gram(buyer0),
            gram(buyer1),
            gram(buyer0 - buyer1),
            gram(seller0),
            gram(seller1),
            gram(seller1 - seller0)
        );
        // Without a curator and a report the seller gets the whole
        // price: S at once and the undirected network share T (§3.5), less the
        // storage fees (and debt) of its wallet on the two `Share`.
        let c = &family().constants;
        let min = prices()?.min_payout(c);
        let s = dodged_ton::split::split(c, &min, &price.into(), &[], &[]);
        let expected = u128::try_from(&(&s.seller + &s.rest))?;
        assert_eq!(expected, price);
        let got = seller1 - seller0;
        assert!(got <= expected && expected - got < GRAM / 1000);
    }
    for link in last_transactions(&buyer, 3)? {
        println!("buyer transaction {link}");
    }
    let license = family().receipt(&sale(game), &buyer, &BigUint::ZERO)?;
    println!("license {}", explorer(&license));
    assert!(super::license(game, &buyer)?.paid);
    // The gates run before a launch and before every server ticket.
    ensure_game_access(game, Some(&buyer))?;
    assert!(game_access(game, Some(&buyer))?);
    Ok(())
}

/// The purchase of game A (`gameId` 1, the cheapest record) alone: the
/// money of the purchase does not stay on the GameSale, and a game the
/// wallet did not buy (B) stays closed at the gates.
/// `cargo test -p dodged testnet_e2e_purchase -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: spends test GRAM (the price of game A and fees)"]
fn testnet_e2e_purchase_keeps_the_sale_balance() -> Result<()> {
    let game = game_key_by_id(1)?;
    let before = balance_of(&sale(game))?;
    e2e_purchase(game)?;
    let after = balance_of(&sale(game))?;
    println!("GameSale A {} -> {}", gram(before), gram(after));
    // Only the storage rent may go (tens of nanoGRAM).
    assert!(after + 1_000 >= before);
    let wallet = e2e_wallet(0)?;
    let other = game_key_by_id(2)?;
    assert!(!game_access(other, Some(&wallet))?);
    let refused = ensure_game_access(other, Some(&wallet)).unwrap_err();
    println!("B: {refused:#}");
    assert!(refused.to_string().contains("нужна лицензия"));
    Ok(())
}

/// The Board of the testnet family (`spec/families/dodged-open-1/testnet.json`,
/// `board`), read with proofs: its live proposals and nodes at the proven
/// block. Nothing is written or sent.
/// `cargo test -p dodged testnet_board_is_read_with_proofs -- --ignored --nocapture`
#[test]
#[ignore = "real testnet: reads the deployed Board"]
fn testnet_board_is_read_with_proofs() -> Result<()> {
    let board = &family().board;
    println!("Board {}", explorer(&board.address));
    let mut state = board_state(Freshness::Display)?;
    // Every place is read, the run out ones too (their price is needed);
    // what stands on the Board are the live ones.
    let all = state.value.proposals.len();
    state.value = state.value.live(state.gen_utime);
    println!("{all} places of records in the data");
    println!(
        "block {} time {}: {} live proposals, {} live nodes",
        state.seqno,
        state.gen_utime,
        state.value.proposals.len(),
        state.value.nodes().len()
    );
    assert_eq!(state.value.treasury, family().treasury);
    for proposal in &state.value.proposals {
        let record = TonAddress::new(0, tonlib_core::TonHash::from(proposal.record));
        println!(
            "  proposal {} until {}: nodes {:?} (seq {}, at {})",
            friendly(&record),
            proposal.expires_at,
            proposal.nodes,
            proposal.nodes_seq,
            proposal.nodes_at
        );
        assert!(proposal.expires_at > state.gen_utime);
    }
    Ok(())
}
