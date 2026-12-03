//! Ed25519 signatures for credit messages and ledger entries
//!
//! A `NodeId` is the node's Ed25519 public key (see `dol/core.dol` NodeId),
//! so every signature is verified against the `NodeId` that claims to have
//! produced it. An empty (all-zero) or wrong-length signature never verifies.

use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::core::NodeId;

/// Ed25519 signature bytes.
/// Uses Vec<u8> for serde compatibility with large arrays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signature(pub Vec<u8>);

/// Why a signature failed to verify
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum SignatureError {
    #[error("signature is empty (unsigned)")]
    Empty,
    #[error("signature is not 64 bytes")]
    Malformed,
    #[error("signer NodeId is not a valid Ed25519 public key")]
    InvalidPublicKey,
    #[error("signature does not verify for this signer and message")]
    Mismatch,
}

impl Signature {
    /// An all-zero placeholder. It never verifies; it marks an unsigned message.
    pub fn empty() -> Self {
        Self(vec![0u8; 64])
    }

    /// Create a signature from bytes
    pub fn from_bytes(bytes: [u8; 64]) -> Self {
        Self(bytes.to_vec())
    }

    /// Get signature bytes (returns None if wrong size)
    pub fn as_bytes(&self) -> Option<[u8; 64]> {
        if self.0.len() == 64 {
            let mut arr = [0u8; 64];
            arr.copy_from_slice(&self.0);
            Some(arr)
        } else {
            None
        }
    }

    /// Check if signature is empty
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|&b| b == 0)
    }

    /// Sign `message` with `key`
    pub fn sign(key: &SigningKey, message: &[u8]) -> Self {
        Self::from_bytes(key.sign(message).to_bytes())
    }

    /// Verify this signature over `message` against `signer`'s public key.
    /// Uses strict verification (rejects weak keys and malleable signatures).
    pub fn verify(&self, signer: &NodeId, message: &[u8]) -> Result<(), SignatureError> {
        if self.is_empty() {
            return Err(SignatureError::Empty);
        }
        let bytes = self.as_bytes().ok_or(SignatureError::Malformed)?;
        let key =
            VerifyingKey::from_bytes(&signer.0).map_err(|_| SignatureError::InvalidPublicKey)?;
        key.verify_strict(message, &ed25519_dalek::Signature::from_bytes(&bytes))
            .map_err(|_| SignatureError::Mismatch)
    }
}

impl Default for Signature {
    fn default() -> Self {
        Self::empty()
    }
}

/// The NodeId (Ed25519 public key) belonging to a signing key
pub fn node_id_for(key: &SigningKey) -> NodeId {
    NodeId::from_bytes(key.verifying_key().to_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    #[test]
    fn test_sign_verify_roundtrip() {
        let k = key(7);
        let sig = Signature::sign(&k, b"settle");
        assert!(!sig.is_empty());
        assert_eq!(sig.verify(&node_id_for(&k), b"settle"), Ok(()));
    }

    #[test]
    fn test_empty_signature_never_verifies() {
        let k = key(7);
        assert_eq!(
            Signature::empty().verify(&node_id_for(&k), b"settle"),
            Err(SignatureError::Empty)
        );
    }

    #[test]
    fn test_tampered_message_rejected() {
        let k = key(7);
        let sig = Signature::sign(&k, b"settle 100");
        assert_eq!(
            sig.verify(&node_id_for(&k), b"settle 999"),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn test_wrong_signer_rejected() {
        let sig = Signature::sign(&key(7), b"settle");
        assert_eq!(
            sig.verify(&node_id_for(&key(8)), b"settle"),
            Err(SignatureError::Mismatch)
        );
    }

    #[test]
    fn test_malformed_signature_rejected() {
        let k = key(7);
        assert_eq!(
            Signature(vec![1u8; 10]).verify(&node_id_for(&k), b"settle"),
            Err(SignatureError::Malformed)
        );
    }
}
