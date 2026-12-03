//! Signed, conserved summon settlement (W0 Bootstrap Oracle O6 + O8)
//!
//! When a Spirit is summoned, the summoner (payer) pays three legs in ONE
//! Ed25519-signed ledger entry:
//!
//! - `creator_amount` to the Spirit's creator,
//! - `host_amount` to the node that ran it,
//! - `entropy_cost` to the [`RevivalPool`] (credited as entropy tax, never burned).
//!
//! The [`SettlementLedger`] refuses an entry unless its signature verifies against
//! the payer's `NodeId` (an Ed25519 public key). An empty signature is a refusal,
//! not a TODO. It also refuses replays of an already-applied `(payer, nonce)`, and
//! commits only if total supply still equals `GENESIS + minted - burned`
//! ([`CreditConservation`]).
//!
//! ## Spec status (D3 is OPEN)
//!
//! The ledger spec (decision D3 in the Bootstrap Oracle contract) is not settled.
//! This module does not pick a creator/host split or an entropy price: the caller
//! supplies all three amounts, and the payer's signature covers them. It also does
//! not decide the fiat-bridge vs "Saints non-convertible" question. The only rules
//! enforced are spec-neutral: signed, no replay, no overdraft, conserved, and
//! entropy pooled.

use std::collections::{HashMap, HashSet};

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};

use crate::core::{
    node_id_for, CreditConservation, Credits, NodeId, Signature, SignatureError, Timestamp,
};
use crate::revival::RevivalPool;

const SETTLEMENT_DOMAIN: &[u8] = b"univrs-enr/summon-settlement/v1";

/// One summon's credit move: payer -> creator + host + revival pool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettlementEntry {
    /// Content hash of the summoned Spirit
    pub spirit_hash: [u8; 32],
    /// Summoner; signs the entry and is debited the total
    pub payer: NodeId,
    pub creator: NodeId,
    pub host: NodeId,
    pub creator_amount: Credits,
    pub host_amount: Credits,
    /// Credited to the RevivalPool
    pub entropy_cost: Credits,
    /// Per-payer replay guard
    pub nonce: u64,
    pub timestamp: Timestamp,
    /// Payer's Ed25519 signature over [`SettlementEntry::signing_bytes`]
    pub signature: Signature,
}

impl SettlementEntry {
    /// Build an entry and sign it with the payer's key. The payer is the key's NodeId.
    #[allow(clippy::too_many_arguments)]
    pub fn new_signed(
        payer_key: &SigningKey,
        spirit_hash: [u8; 32],
        creator: NodeId,
        host: NodeId,
        creator_amount: Credits,
        host_amount: Credits,
        entropy_cost: Credits,
        nonce: u64,
    ) -> Self {
        let mut entry = Self {
            spirit_hash,
            payer: node_id_for(payer_key),
            creator,
            host,
            creator_amount,
            host_amount,
            entropy_cost,
            nonce,
            timestamp: Timestamp::now(),
            signature: Signature::empty(),
        };
        entry.signature = Signature::sign(payer_key, &entry.signing_bytes());
        entry
    }

    /// Canonical bytes covered by the signature: a domain tag plus every field
    /// except the signature, in fixed order, fixed width, little-endian.
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut b = Vec::with_capacity(SETTLEMENT_DOMAIN.len() + 32 * 4 + 8 * 5);
        b.extend_from_slice(SETTLEMENT_DOMAIN);
        b.extend_from_slice(&self.spirit_hash);
        b.extend_from_slice(&self.payer.0);
        b.extend_from_slice(&self.creator.0);
        b.extend_from_slice(&self.host.0);
        b.extend_from_slice(&self.creator_amount.amount.to_le_bytes());
        b.extend_from_slice(&self.host_amount.amount.to_le_bytes());
        b.extend_from_slice(&self.entropy_cost.amount.to_le_bytes());
        b.extend_from_slice(&self.nonce.to_le_bytes());
        b.extend_from_slice(&self.timestamp.millis.to_le_bytes());
        b
    }

    /// Verify the payer's signature
    pub fn verify(&self) -> Result<(), SignatureError> {
        self.signature.verify(&self.payer, &self.signing_bytes())
    }

    /// Total debited from the payer (`None` on overflow)
    pub fn total(&self) -> Option<Credits> {
        self.creator_amount
            .checked_add(self.host_amount)?
            .checked_add(self.entropy_cost)
    }
}

/// Why an entry was refused. A refused entry changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettlementError {
    #[error("settlement signature rejected: {0}")]
    Signature(#[from] SignatureError),
    #[error("settlement (payer, nonce) already applied")]
    Replay,
    #[error("insufficient credits: required {required}, available {available}")]
    InsufficientCredits {
        required: Credits,
        available: Credits,
    },
    #[error("credit amount overflow")]
    Overflow,
    #[error("credit conservation violated: expected {expected}, actual {actual}")]
    Conservation { expected: Credits, actual: Credits },
}

/// Node balances + the RevivalPool, under the conservation invariant.
#[derive(Debug, Clone)]
pub struct SettlementLedger {
    balances: HashMap<NodeId, Credits>,
    revival_pool: RevivalPool,
    conservation: CreditConservation,
    applied: HashSet<(NodeId, u64)>,
    entries: Vec<SettlementEntry>,
}

impl SettlementLedger {
    /// Start a ledger from genesis allocations. GENESIS_AMOUNT = their sum.
    pub fn genesis(
        allocations: impl IntoIterator<Item = (NodeId, Credits)>,
    ) -> Result<Self, SettlementError> {
        let mut balances: HashMap<NodeId, Credits> = HashMap::new();
        let mut genesis = Credits::ZERO;
        for (node, amount) in allocations {
            genesis = genesis
                .checked_add(amount)
                .ok_or(SettlementError::Overflow)?;
            let bal = balances.entry(node).or_insert(Credits::ZERO);
            *bal = bal.checked_add(amount).ok_or(SettlementError::Overflow)?;
        }
        Ok(Self {
            balances,
            revival_pool: RevivalPool::new(),
            conservation: CreditConservation::new(genesis),
            applied: HashSet::new(),
            entries: Vec::new(),
        })
    }

    pub fn balance(&self, node: &NodeId) -> Credits {
        self.balances.get(node).copied().unwrap_or(Credits::ZERO)
    }

    pub fn revival_pool(&self) -> &RevivalPool {
        &self.revival_pool
    }

    /// Applied entries, in order
    pub fn entries(&self) -> &[SettlementEntry] {
        &self.entries
    }

    /// GENESIS + minted - burned
    pub fn expected_supply(&self) -> Credits {
        self.conservation.expected_total()
    }

    /// Sum of every node balance plus every RevivalPool bucket
    pub fn total_supply(&self) -> Credits {
        Self::supply_of(&self.balances, &self.revival_pool)
    }

    fn supply_of(balances: &HashMap<NodeId, Credits>, pool: &RevivalPool) -> Credits {
        let nodes: u64 = balances.values().map(|c| c.amount).sum();
        Credits::new(nodes + pool.total_balance().amount)
    }

    /// O6: total supply == GENESIS + minted - burned
    pub fn check_conservation(&self) -> Result<(), SettlementError> {
        let actual = self.total_supply();
        if self.conservation.check(actual) {
            Ok(())
        } else {
            Err(SettlementError::Conservation {
                expected: self.conservation.expected_total(),
                actual,
            })
        }
    }

    /// Apply a signed summon settlement atomically. On any error nothing changes.
    pub fn apply(&mut self, entry: SettlementEntry) -> Result<(), SettlementError> {
        entry.verify()?;
        if self.applied.contains(&(entry.payer, entry.nonce)) {
            return Err(SettlementError::Replay);
        }
        let total = entry.total().ok_or(SettlementError::Overflow)?;
        let available = self.balance(&entry.payer);
        if available < total {
            return Err(SettlementError::InsufficientCredits {
                required: total,
                available,
            });
        }

        // Stage on copies so a failure part-way leaves the ledger untouched.
        let mut balances = self.balances.clone();
        let mut pool = self.revival_pool.clone();

        balances.insert(entry.payer, available - total);
        for (to, amount) in [
            (entry.creator, entry.creator_amount),
            (entry.host, entry.host_amount),
        ] {
            let bal = balances.entry(to).or_insert(Credits::ZERO);
            *bal = bal.checked_add(amount).ok_or(SettlementError::Overflow)?;
        }
        // Entropy is pooled as entropy tax, not burned.
        pool.entropy_tax_collected = pool
            .entropy_tax_collected
            .checked_add(entry.entropy_cost)
            .ok_or(SettlementError::Overflow)?;

        let actual = Self::supply_of(&balances, &pool);
        if !self.conservation.check(actual) {
            return Err(SettlementError::Conservation {
                expected: self.conservation.expected_total(),
                actual,
            });
        }

        self.balances = balances;
        self.revival_pool = pool;
        self.applied.insert((entry.payer, entry.nonce));
        self.entries.push(entry);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    #[test]
    fn test_conservation_check_detects_lost_credits() {
        let payer = key(1);
        let mut ledger =
            SettlementLedger::genesis([(node_id_for(&payer), Credits::new(1000))]).unwrap();
        let entry = SettlementEntry::new_signed(
            &payer,
            [0xAB; 32],
            node_id_for(&key(2)),
            node_id_for(&key(3)),
            Credits::new(60),
            Credits::new(30),
            Credits::new(10),
            1,
        );
        ledger.apply(entry).unwrap();
        assert_eq!(ledger.check_conservation(), Ok(()));

        // Burn the pooled entropy behind the ledger's back: conservation must fail.
        ledger.revival_pool.entropy_tax_collected = Credits::ZERO;
        assert_eq!(
            ledger.check_conservation(),
            Err(SettlementError::Conservation {
                expected: Credits::new(1000),
                actual: Credits::new(990),
            })
        );
    }
}
