//! Memo encryption for transfer operations.
//!
//! Ports `memo_data::set_message` and `memo_data::get_message` from
//! `libraries/protocol/memo.cpp`. The protocol crate keeps the wire format and
//! the plain-text path; this module adds the encrypted path on top of the
//! native secp256k1 and AES, since the wallet owns the private keys.
//!
//! The shared secret is `sha512(x)` of the 32-byte x coordinate of
//! `private * public`, exactly as `fc::ecc::private_key::get_shared_secret`.

use platform_crypto::secp256k1::{PublicKey, SecretKey};
use platform_crypto::sha256::Sha256;
use platform_crypto::sha512::Sha512;
use protocol::ops::common::PublicKey as OpPublicKey;
use protocol::ops::memo::{MemoData, MemoMessage};
use protocol::types::public_key::PublicKeyType;

use crate::error::{WalletError, WalletResult};
use crate::keys::{aes_decrypt, aes_encrypt};

/// The 8-byte nonce layout of `memo_data::set_message`.
const HIGH_BITS: u64 = 0xff00_0000_0000_0000;
const LOW_BITS: u64 = 0x00ff_ffff_ffff_ffff;

/// `private_key::get_shared_secret(other)`.
pub fn shared_secret(secret: &SecretKey, other: &PublicKeyType) -> WalletResult<[u8; 64]> {
    let point = PublicKey::from_compressed(&other.key_data.0)
        .ok_or_else(|| WalletError::Crypto("invalid memo public key".to_string()))?;
    let shared = point.point().mul(&secret.scalar());
    let shared = PublicKey::from_point(shared)
        .ok_or_else(|| WalletError::Crypto("shared point is at infinity".to_string()))?;
    let compressed = shared.to_compressed();
    Ok(Sha512::digest(&compressed[1..]))
}

/// `fc::sha512::hash(fc::to_string(nonce) + secret.str())`.
fn nonce_plus_secret(nonce: u64, secret: &[u8; 64]) -> [u8; 64] {
    let text = format!("{nonce}{}", fc_crypto::hex::to_hex(secret));
    Sha512::digest(text.as_bytes())
}

/// `memo_message`'s checksum: the first 32-bit word of the message digest,
/// read little-endian like `fc::sha256::_hash[0].value()`.
fn memo_checksum(text: &str) -> u32 {
    let digest = Sha256::digest(text.as_bytes());
    u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]])
}

/// The nonce `memo_data::set_message` picks: 8 random high bits and the low
/// 56 bits of the current time in microseconds.
pub fn make_nonce() -> u64 {
    let entropy = platform_crypto::rand::rand_u64().unwrap_or(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_micros() as u64)
        .unwrap_or(0);
    ((entropy << 32) & HIGH_BITS) | (now & LOW_BITS)
}

/// `memo_data::set_message(priv, pub, msg, custom_nonce)`.
pub fn set_message(
    memo: &mut MemoData,
    secret: &SecretKey,
    to: &PublicKeyType,
    message: &str,
    custom_nonce: u64,
) -> WalletResult<()> {
    if to.key_data.is_empty() {
        memo.set_plain_message(message);
        return Ok(());
    }
    let from_public = crate::keys::public_key_from_secret(secret);
    memo.from = OpPublicKey::new(from_public.key_data.0);
    memo.to = OpPublicKey::new(to.key_data.0);
    memo.nonce = if custom_nonce == 0 {
        make_nonce()
    } else {
        custom_nonce
    };
    let shared = shared_secret(secret, to)?;
    let key = nonce_plus_secret(memo.nonce, &shared);
    let text = MemoMessage::new(memo_checksum(message), message).serialize();
    memo.message = protocol::ops::common::CharVector::from_bytes(aes_encrypt(&key, &text));
    Ok(())
}

/// `memo_data::get_message(priv, pub)`.
pub fn get_message(
    memo: &MemoData,
    secret: &SecretKey,
    from: &PublicKeyType,
) -> WalletResult<String> {
    if memo.from != OpPublicKey::new([0u8; 33]) {
        let shared = shared_secret(secret, from)?;
        let key = nonce_plus_secret(memo.nonce, &shared);
        let plain = aes_decrypt(&key, &memo.message.0)?;
        let result = MemoMessage::deserialize(&plain)
            .map_err(|error| WalletError::Crypto(error.to_string()))?;
        if result.checksum != memo_checksum(&result.text) {
            return Err(WalletError::Crypto(
                "memo checksum does not match".to_string(),
            ));
        }
        Ok(result.text)
    } else {
        let result = MemoMessage::deserialize(&memo.message.0)
            .map_err(|error| WalletError::Crypto(error.to_string()))?;
        Ok(result.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::{derive_private_key, public_key_from_secret};

    #[test]
    fn encrypted_memo_round_trips() {
        let alice = derive_private_key("ALICE BRAIN", 0).unwrap();
        let bob = derive_private_key("BOB BRAIN", 0).unwrap();
        let alice_pub = public_key_from_secret(&alice);
        let bob_pub = public_key_from_secret(&bob);

        let mut memo = MemoData::default();
        set_message(&mut memo, &alice, &bob_pub, "hello bob", 42).unwrap();
        assert_eq!(get_message(&memo, &bob, &alice_pub).unwrap(), "hello bob");
        assert_eq!(get_message(&memo, &alice, &bob_pub).unwrap(), "hello bob");
        assert!(get_message(&memo, &alice, &alice_pub).is_err());
    }

    #[test]
    fn plain_memo_round_trips_without_keys() {
        let mut memo = MemoData::default();
        set_message(&mut memo, &derive_private_key("X", 0).unwrap(), &PublicKeyType::default(), "plain", 0)
            .unwrap();
        assert_eq!(memo.get_plain_message().unwrap(), "plain");
    }

    #[test]
    fn shared_secret_is_symmetric() {
        let alice = derive_private_key("ALICE", 0).unwrap();
        let bob = derive_private_key("BOB", 0).unwrap();
        let a = shared_secret(&alice, &public_key_from_secret(&bob)).unwrap();
        let b = shared_secret(&bob, &public_key_from_secret(&alice)).unwrap();
        assert_eq!(a, b);
    }
}
