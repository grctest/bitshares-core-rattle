//! Memo payloads, ported from `libraries/protocol/include/graphene/protocol/memo.hpp`
//! and `libraries/protocol/memo.cpp`.
//!
//! [`MemoData`] is the serialized envelope that transfer-like operations carry:
//! two public keys, a 64-bit nonce and the encrypted message. The encryption is
//! ECDH (`get_shared_secret`) followed by AES-256-CBC with
//! `sha512(nonce_as_decimal || hex(secret))` as key material: its first 32
//! bytes are the key and its next 16 the IV.

use fc_base::exception::Exception;
use platform_crypto::aes::Aes;
use platform_crypto::ecc::{PrivateKey as EccPrivateKey, PublicKey as EccPublicKey};
use platform_crypto::sha224::Sha224;
use platform_crypto::sha256::Sha256;
use platform_crypto::sha512::Sha512;

use crate::ops::common::{CharVector, PublicKey, assert_with};

/// `graphene::protocol::memo_data`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoData {
    pub from: PublicKey,
    pub to: PublicKey,
    /// The 64-bit nonce: 8 bits of entropy and 56 bits of timestamp.
    pub nonce: u64,
    /// The encrypted packed [`MemoMessage`].
    pub message: CharVector,
}

crate::impl_op_codec!(MemoData {
    from,
    to,
    nonce,
    message,
});

impl MemoData {
    /// The plain-text branch of `set_message`: the C++ writes
    /// `memo_message(0, msg).serialize()` when no key is given.
    pub fn set_plain_message(&mut self, msg: &str) {
        let text = MemoMessage {
            checksum: 0,
            text: msg.to_string(),
        }
        .serialize();
        self.message = CharVector::from_bytes(text);
    }

    /// The plain-text branch of `get_message`: only valid when `from` is the
    /// zero key, which is how the C++ marks an unencrypted memo.
    pub fn get_plain_message(&self) -> Result<String, Exception> {
        assert_with(
            self.from == PublicKey::default(),
            "an encrypted memo needs the private key",
        )?;
        Ok(MemoMessage::deserialize(&self.message.0)?.text)
    }

    /// `memo_data::set_message(priv, pub, msg, custom_nonce)`.
    ///
    /// With a zero `custom_nonce` the nonce is 8 random bits in the top byte
    /// and the low 56 bits of the microsecond clock, as the C++ does.
    pub fn set_message(
        &mut self,
        private_key: &EccPrivateKey,
        public_key: &PublicKey,
        msg: &str,
        custom_nonce: u64,
    ) {
        if *public_key == PublicKey::default() {
            self.set_plain_message(msg);
            return;
        }
        self.from = PublicKey::new(private_key.get_public_key().serialize());
        self.to = *public_key;
        self.nonce = if custom_nonce == 0 {
            let random = platform_crypto::rand::rand_bytes(32).unwrap_or_default();
            let entropy = Sha224::digest(&random)[0] as u64;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_micros() as u64;
            ((entropy << 56) & 0xff00_0000_0000_0000) | (now & 0x00ff_ffff_ffff_ffff)
        } else {
            custom_nonce
        };

        let peer = EccPublicKey::from_compressed(&public_key.key_data)
            .expect("a non-zero public key is a valid compressed key");
        let secret = private_key.get_shared_secret(&peer);
        let material = nonce_plus_secret(self.nonce, &secret);

        let digest = Sha256::digest(msg.as_bytes());
        let checksum = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
        let text = MemoMessage::new(checksum, msg).serialize();
        self.message = CharVector::from_bytes(aes_encrypt(&material, &text));
    }

    /// `memo_data::get_message(priv, pub)`.
    pub fn get_message(
        &self,
        private_key: &EccPrivateKey,
        public_key: &PublicKey,
    ) -> Result<String, Exception> {
        if self.from == PublicKey::default() {
            return Ok(MemoMessage::deserialize(&self.message.0)?.text);
        }
        let peer = EccPublicKey::from_compressed(&public_key.key_data).ok_or_else(|| {
            Exception::with_message(fc_base::exception::ExceptionKind::Assert, "invalid public key")
        })?;
        let secret = private_key.get_shared_secret(&peer);
        let material = nonce_plus_secret(self.nonce, &secret);
        let plain = aes_decrypt(&material, &self.message.0).ok_or_else(|| {
            Exception::with_message(
                fc_base::exception::ExceptionKind::Assert,
                "unable to decrypt memo",
            )
        })?;
        let result = MemoMessage::deserialize(&plain)?;
        let digest = Sha256::digest(result.text.as_bytes());
        let checksum = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]);
        assert_with(result.checksum == checksum, "memo checksum mismatch")?;
        Ok(result.text)
    }
}

/// `sha512(to_string(nonce) + secret.str())`: the hex string, as fc's
/// `sha512::str()` returns it.
fn nonce_plus_secret(nonce: u64, secret: &[u8; 64]) -> [u8; 64] {
    let mut material = nonce.to_string().into_bytes();
    material.extend_from_slice(fc_crypto::hex::to_hex(secret).as_bytes());
    Sha512::digest(&material)
}

fn aes_encrypt(material: &[u8; 64], text: &[u8]) -> Vec<u8> {
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&material[32..48]);
    Aes::new(&material[..32]).cbc_encrypt_pkcs7(&iv, text)
}

fn aes_decrypt(material: &[u8; 64], cipher: &[u8]) -> Option<Vec<u8>> {
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&material[32..48]);
    Aes::new(&material[..32]).cbc_decrypt_pkcs7(&iv, cipher)
}

/// `graphene::protocol::memo_message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoMessage {
    pub checksum: u32,
    pub text: String,
}

crate::impl_op_codec!(MemoMessage {
    checksum,
    text,
});

impl MemoMessage {
    /// `memo_message(checksum, text)`.
    pub fn new(checksum: u32, text: impl Into<String>) -> Self {
        MemoMessage {
            checksum,
            text: text.into(),
        }
    }

    /// `serialize()`: the little-endian checksum, then the text.
    ///
    /// The C++ returns a `std::string` that holds arbitrary bytes; Rust's
    /// `String` is UTF-8, so the byte vector is returned instead.
    pub fn serialize(&self) -> Vec<u8> {
        let mut bytes = self.checksum.to_le_bytes().to_vec();
        bytes.extend_from_slice(self.text.as_bytes());
        bytes
    }

    /// `deserialize(serial)`: at least four bytes for the checksum.
    ///
    /// The C++ `text` is a byte string; invalid UTF-8 is replaced here, which
    /// is the same limitation as `fc_io::raw`'s `String` unpacking.
    pub fn deserialize(serial: &[u8]) -> Result<MemoMessage, Exception> {
        assert_with(serial.len() >= 4, "memo message is shorter than its checksum")?;
        Ok(MemoMessage {
            checksum: u32::from_le_bytes([serial[0], serial[1], serial[2], serial[3]]),
            text: String::from_utf8_lossy(&serial[4..]).into_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::variant::{FromVariant, ToVariant};
    use fc_io::raw::{pack, unpack};

    fn key(byte: u8) -> PublicKey {
        let mut data = [0u8; 33];
        data[0] = 0x02;
        data[32] = byte;
        PublicKey::new(data)
    }

    #[test]
    fn wire_format_is_keys_then_nonce_then_message() {
        let memo = MemoData {
            from: key(1),
            to: key(2),
            nonce: 0x0102_0304_0506_0708,
            message: CharVector::from_bytes(vec![0xaa, 0xbb]),
        };
        let bytes = pack(&memo).unwrap();
        let mut expected = Vec::new();
        expected.extend_from_slice(&key(1).key_data);
        expected.extend_from_slice(&key(2).key_data);
        expected.extend_from_slice(&0x0102_0304_0506_0708u64.to_le_bytes());
        expected.extend_from_slice(&[2, 0xaa, 0xbb]);
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<MemoData>(&bytes).unwrap(), memo);
    }

    #[test]
    fn variant_round_trips() {
        let memo = MemoData {
            from: key(3),
            to: key(4),
            nonce: 7,
            message: CharVector::from_bytes(vec![1, 2]),
        };
        let variant = memo.to_variant(20).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 4);
        assert_eq!(MemoData::from_variant(&variant, 20).unwrap(), memo);
    }

    #[test]
    fn plain_message_round_trips() {
        let mut memo = MemoData::default();
        memo.set_plain_message("hello");
        assert_eq!(memo.from, PublicKey::default());
        assert_eq!(memo.get_plain_message().unwrap(), "hello");
        // 4 checksum bytes + 5 text bytes.
        assert_eq!(memo.message.len(), 9);
        // The checksum is little-endian zero, then the text.
        assert_eq!(&memo.message.0[..4], &[0, 0, 0, 0]);
        assert_eq!(&memo.message.0[4..], b"hello");

        memo.from = key(1);
        assert!(memo.get_plain_message().is_err());
    }

    #[test]
    fn encrypted_message_round_trips() {
        let alice = EccPrivateKey::from_bytes(&[0x11; 32]).unwrap();
        let bob = EccPrivateKey::from_bytes(&[0x22; 32]).unwrap();
        let alice_pub = PublicKey::new(alice.get_public_key().serialize());
        let bob_pub = PublicKey::new(bob.get_public_key().serialize());

        let mut memo = MemoData::default();
        memo.set_message(&alice, &bob_pub, "secret memo", 42);
        assert_eq!(memo.from, alice_pub);
        assert_eq!(memo.to, bob_pub);
        assert_eq!(memo.nonce, 42);
        // The payload is encrypted, not the plain memo_message text.
        assert_ne!(&memo.message.0[4..], b"secret memo");
        assert_eq!(memo.get_message(&bob, &alice_pub).unwrap(), "secret memo");
        // The wrong private key cannot decrypt or fails the checksum.
        assert!(memo.get_message(&alice, &alice_pub).is_err());
    }

    #[test]
    fn nonce_is_entropy_and_timestamp_when_not_custom() {
        let alice = EccPrivateKey::from_bytes(&[0x33; 32]).unwrap();
        let bob = EccPrivateKey::from_bytes(&[0x44; 32]).unwrap();
        let bob_pub = PublicKey::new(bob.get_public_key().serialize());
        let mut memo = MemoData::default();
        memo.set_message(&alice, &bob_pub, "x", 0);
        assert_ne!(memo.nonce, 0);
        assert_eq!(memo.get_message(&bob, &PublicKey::new(alice.get_public_key().serialize())).unwrap(), "x");
    }

    #[test]
    fn memo_message_serializes_the_checksum_little_endian() {
        let message = MemoMessage::new(0x0102_0304, "text");
        let serial = message.serialize();
        assert_eq!(&serial[..4], &[4, 3, 2, 1]);
        assert_eq!(&serial[4..], b"text");
        assert_eq!(MemoMessage::deserialize(&serial).unwrap(), message);
        assert!(MemoMessage::deserialize(b"abc").is_err());
    }
}
