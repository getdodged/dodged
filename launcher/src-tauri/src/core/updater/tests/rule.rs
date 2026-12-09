//! The canonical update rule (`offer`): immediate offer (no 24-hour wait),
//! pinned keys, unchanged support file, fresh proofs, sources verified locally,
//! and own-build override.

use super::*;

#[test]
fn canonical_release_is_offered_without_a_24h_hold() {
    assert_eq!(HOLD, 0);
    let dev = developer();
    let decision = offer(
        &read(M, RELEASE, T0, T0),
        &own_facts(&dev, None, u64::from(T0)),
    )
    .unwrap();
    assert_eq!(decision.offer, Offer::Offered);
    assert_eq!(decision.conditions.hold, 0);
    assert_eq!(decision.conditions.left, 0);
    assert!(decision.conditions.keys_ok);
    assert_eq!(decision.conditions.support_ok, Some(true));
    assert!(decision.conditions.sources);
    // An unfreeze sets a new `activationAt`: offered immediately once active.
    let unfrozen = T0 + 10 * DAY;
    let after = offer(
        &read(M, RELEASE, unfrozen, unfrozen),
        &own_facts(&dev, None, u64::from(unfrozen)),
    )
    .unwrap();
    assert_eq!(after.offer, Offer::Offered);
}

#[test]
fn sources_are_checked_before_offering() {
    let dev = developer();
    let checked = std::cell::Cell::new(false);
    let probe = || {
        checked.set(true);
        false
    };
    let at = T0 + 60;
    let facts = Facts {
        sources_here: &probe,
        ..own_facts(&dev, None, u64::from(at))
    };
    let decision = offer(&read(M, RELEASE, T0, at), &facts).unwrap();
    assert_eq!(decision.offer, Offer::NoSources);
    assert!(checked.get(), "sources probe runs before offering");
    assert!(!decision.conditions.sources);
}

#[test]
fn frozen_keys_changed_and_stale_proof_block_updates() {
    let dev = developer();
    let at = T0 + HOLD;

    // Frozen beats everything except stale proof.
    let mut frozen = read(M, RELEASE, T0, at);
    frozen.record.frozen = true;
    assert_eq!(
        offer(&frozen, &own_facts(&dev, None, u64::from(at)))
            .unwrap()
            .offer,
        Offer::Frozen
    );

    // Changed publisher or guardian key hard-blocks updates.
    let mut bad_pub = read(M, RELEASE, T0, at);
    bad_pub.record.keys.publisher = key_of(9);
    assert_eq!(
        offer(&bad_pub, &own_facts(&dev, None, u64::from(at)))
            .unwrap()
            .offer,
        Offer::KeysChanged
    );
    let mut bad_guard = read(M, RELEASE, T0, at);
    bad_guard.record.keys.guardian = key_of(9);
    assert_eq!(
        offer(&bad_guard, &own_facts(&dev, None, u64::from(at)))
            .unwrap()
            .offer,
        Offer::KeysChanged
    );

    // Non-own record or missing embedded keys hard-block updates.
    let not_own = Facts {
        own: false,
        ..own_facts(&dev, None, u64::from(at))
    };
    assert_eq!(
        offer(&read(M, RELEASE, T0, at), &not_own).unwrap().offer,
        Offer::KeysChanged
    );
    let no_dev = Facts {
        developer: None,
        ..own_facts(&dev, None, u64::from(at))
    };
    assert_eq!(
        offer(&read(M, RELEASE, T0, at), &no_dev).unwrap().offer,
        Offer::KeysChanged
    );

    // 10 minutes old — still fresh; a second more — nothing is decided.
    let now = u64::from(at) + LAUNCHER_PROOF;
    let fresh = |now| {
        offer(&read(M, RELEASE, T0, at), &own_facts(&dev, None, now))
            .unwrap()
            .offer
    };
    assert_eq!(fresh(now), Offer::Offered);
    assert_eq!(fresh(now + 1), Offer::Stale);
}

#[test]
fn support_change_and_missing_sources_block_updates() {
    let dev = developer();
    let at = T0 + HOLD;
    let read = read(M, RELEASE, T0, at);

    let changed = Facts {
        listing: &other_listing,
        ..own_facts(&dev, None, u64::from(at))
    };
    assert_eq!(offer(&read, &changed).unwrap().offer, Offer::SupportChanged);

    let unlisted = Facts {
        listing: &no_listing,
        ..own_facts(&dev, None, u64::from(at))
    };
    assert_eq!(offer(&read, &unlisted).unwrap().offer, Offer::NoSources);

    let missing = Facts {
        sources_here: &none_here,
        ..own_facts(&dev, None, u64::from(at))
    };
    assert_eq!(offer(&read, &missing).unwrap().offer, Offer::NoSources);
}

/// A release is placed against the running version: within one record by
/// `releaseId`, the installer's build by the version of its file; the rule
/// says «not newer» and «did not start here» before anything else counts.
#[test]
fn release_ids_are_compared_within_the_own_record_only() {
    let running = |record: Option<GameKey>, release_id| Version {
        record,
        game_id: None,
        release_id,
        manifest: String::new(),
        version: String::new(),
        entrypoint: "dodged.exe".into(),
        source: None,
        files: Vec::new(),
        signature: None,
        parent: None,
        author: None,
        activation_at: None,
    };
    let (same, ahead) = (running(Some(R), RELEASE), running(Some(R), RELEASE + 1));
    assert!(not_newer(&ahead, &R, RELEASE, None, None));
    assert!(!not_newer(&same, &R, RELEASE, None, None));
    assert!(!not_newer(&running(Some(R), 1), &R, RELEASE, None, None));
    assert!(!not_newer(&same, &GameKey([9; 32]), 1, None, None));
    // The installer's build: by the version of its file, for the own record.
    let file = running(None, 0);
    let own = Some("0.1.22");
    assert!(not_newer(&file, &R, 9, Some("0.1.22"), own));
    assert!(not_newer(&file, &R, 9, Some("0.1.9"), own));
    assert!(!not_newer(&file, &R, 9, Some("0.1.23"), own));
    assert!(!not_newer(&file, &R, 9, Some("тест"), own));
    assert!(!not_newer(&file, &R, 9, None, own));
    assert!(!not_newer(&file, &R, 9, Some("0.1.9"), None));

    let dev = developer();
    let at = T0 + HOLD;
    let check = |older, failed| {
        let facts = Facts {
            older,
            failed,
            ..own_facts(&dev, None, u64::from(at))
        };
        offer(&read(M, RELEASE, T0, at), &facts).unwrap().offer
    };
    assert_eq!(check(false, false), Offer::Offered);
    assert_eq!(check(true, false), Offer::Older);
    assert_eq!(check(false, true), Offer::Failed);
    assert_eq!(check(true, true), Offer::Older);

    // Only the own record is ever a candidate.
    assert_eq!(candidates(Some(R)), vec![R]);
    assert!(candidates(None).is_empty());
}
