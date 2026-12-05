//! W0 Bootstrap Oracle — O6 (conserved) + O8 (signed, conserved settlement), local-first.
//!
//! A simulated summon: summoner S pays creator A + host H + the RevivalPool in one
//! Ed25519-signed ledger entry. Ledger spec D3 is OPEN: split amounts are test
//! inputs, not a spec decision.

use ed25519_dalek::SigningKey;
use univrs_enr::core::{node_id_for, Credits, NodeId, Signature, SignatureError};
use univrs_enr::settlement::{SettlementEntry, SettlementError, SettlementLedger};

const SPIRIT_HASH: [u8; 32] = [0x5A; 32];
const GENESIS_SUMMONER: u64 = 1_000;
const GENESIS_HOST: u64 = 500;
const CREATOR_AMOUNT: u64 = 60;
const HOST_AMOUNT: u64 = 30;
const ENTROPY_COST: u64 = 10;

struct World {
    summoner: SigningKey,
    creator: NodeId,
    host: NodeId,
    ledger: SettlementLedger,
}

fn world() -> World {
    let summoner = SigningKey::from_bytes(&[0x51; 32]);
    let creator = node_id_for(&SigningKey::from_bytes(&[0xA1; 32]));
    let host = node_id_for(&SigningKey::from_bytes(&[0x41; 32]));
    let ledger = SettlementLedger::genesis([
        (node_id_for(&summoner), Credits::new(GENESIS_SUMMONER)),
        (host, Credits::new(GENESIS_HOST)),
    ])
    .unwrap();
    World {
        summoner,
        creator,
        host,
        ledger,
    }
}

fn summon_entry(w: &World, nonce: u64) -> SettlementEntry {
    SettlementEntry::new_signed(
        &w.summoner,
        SPIRIT_HASH,
        w.creator,
        w.host,
        Credits::new(CREATOR_AMOUNT),
        Credits::new(HOST_AMOUNT),
        Credits::new(ENTROPY_COST),
        nonce,
    )
}

#[test]
fn o8_o6_summon_settles_signed_conserved_entry_to_creator_host_pool() {
    let mut w = world();
    let summoner_id = node_id_for(&w.summoner);

    let supply_before = w.ledger.total_supply();
    let pool_before = w.ledger.revival_pool().total_balance();
    let tax_before = w.ledger.revival_pool().entropy_tax_collected;
    assert_eq!(supply_before, Credits::new(GENESIS_SUMMONER + GENESIS_HOST));
    assert_eq!(w.ledger.check_conservation(), Ok(()));

    let entry = summon_entry(&w, 1);
    // O8: real Ed25519 signature, not Signature::empty()
    assert_ne!(entry.signature, Signature::empty());
    assert_eq!(entry.verify(), Ok(()));

    w.ledger.apply(entry).unwrap();

    // O8: the recorded entry is signed and still verifies; three legs paid.
    let recorded = &w.ledger.entries()[0];
    assert_eq!(recorded.verify(), Ok(()));
    assert_eq!(recorded.payer, summoner_id);
    assert_eq!(recorded.spirit_hash, SPIRIT_HASH);
    assert_eq!(w.ledger.balance(&w.creator), Credits::new(CREATOR_AMOUNT));
    assert_eq!(
        w.ledger.balance(&w.host),
        Credits::new(GENESIS_HOST + HOST_AMOUNT)
    );
    assert_eq!(
        w.ledger.balance(&summoner_id),
        Credits::new(GENESIS_SUMMONER - CREATOR_AMOUNT - HOST_AMOUNT - ENTROPY_COST)
    );

    // O6: entropy credited to the RevivalPool (delta == entropy_cost), not burned.
    let pool = w.ledger.revival_pool();
    assert_eq!(
        pool.entropy_tax_collected,
        tax_before + Credits::new(ENTROPY_COST)
    );
    assert_eq!(
        pool.total_balance(),
        pool_before + Credits::new(ENTROPY_COST)
    );

    // O6: total Saints before == after == GENESIS + minted - burned.
    assert_eq!(w.ledger.total_supply(), supply_before);
    assert_eq!(w.ledger.expected_supply(), supply_before);
    assert_eq!(w.ledger.check_conservation(), Ok(()));
}

fn assert_untouched(w: &World) {
    assert!(w.ledger.entries().is_empty());
    assert_eq!(w.ledger.balance(&w.creator), Credits::ZERO);
    assert_eq!(w.ledger.balance(&w.host), Credits::new(GENESIS_HOST));
    assert_eq!(
        w.ledger.balance(&node_id_for(&w.summoner)),
        Credits::new(GENESIS_SUMMONER)
    );
    assert_eq!(w.ledger.revival_pool().total_balance(), Credits::ZERO);
    assert_eq!(w.ledger.check_conservation(), Ok(()));
}

#[test]
fn o8_negative_empty_signature_is_refused() {
    let mut w = world();
    let mut entry = summon_entry(&w, 1);
    entry.signature = Signature::empty();
    assert_eq!(
        w.ledger.apply(entry),
        Err(SettlementError::Signature(SignatureError::Empty))
    );
    assert_untouched(&w);
}

#[test]
fn o8_negative_tampered_split_is_refused() {
    let mut w = world();
    let mut entry = summon_entry(&w, 1);
    // Host inflates its leg and zeroes the pool leg after the summoner signed.
    entry.host_amount = Credits::new(HOST_AMOUNT + ENTROPY_COST);
    entry.entropy_cost = Credits::ZERO;
    assert_eq!(
        w.ledger.apply(entry),
        Err(SettlementError::Signature(SignatureError::Mismatch))
    );
    assert_untouched(&w);
}

#[test]
fn o8_negative_entry_signed_by_non_payer_is_refused() {
    let mut w = world();
    let mut entry = summon_entry(&w, 1);
    // Host signs a debit of the summoner's credits.
    let host_key = SigningKey::from_bytes(&[0x41; 32]);
    entry.signature = Signature::sign(&host_key, &entry.signing_bytes());
    assert_eq!(
        w.ledger.apply(entry),
        Err(SettlementError::Signature(SignatureError::Mismatch))
    );
    assert_untouched(&w);
}

#[test]
fn o8_negative_replayed_entry_is_refused() {
    let mut w = world();
    let entry = summon_entry(&w, 7);
    w.ledger.apply(entry.clone()).unwrap();
    let snapshot = w.ledger.total_supply();
    assert_eq!(w.ledger.apply(entry), Err(SettlementError::Replay));
    assert_eq!(w.ledger.entries().len(), 1);
    assert_eq!(w.ledger.balance(&w.creator), Credits::new(CREATOR_AMOUNT));
    assert_eq!(w.ledger.total_supply(), snapshot);
}

#[test]
fn o6_negative_overdraft_is_refused_and_conserved() {
    let mut w = world();
    let entry = SettlementEntry::new_signed(
        &w.summoner,
        SPIRIT_HASH,
        w.creator,
        w.host,
        Credits::new(GENESIS_SUMMONER),
        Credits::new(1),
        Credits::new(0),
        1,
    );
    assert_eq!(
        w.ledger.apply(entry),
        Err(SettlementError::InsufficientCredits {
            required: Credits::new(GENESIS_SUMMONER + 1),
            available: Credits::new(GENESIS_SUMMONER),
        })
    );
    assert_untouched(&w);
}
