//! Keys, brain keys and wallet key encryption.
//!
//! Ports the key helpers of `wallet.cpp` and `wallet_sign.cpp`:
//! `normalize_brain_key`, `derive_private_key`, `address_to_shorthash`,
//! `plain_keys` and `encrypt_keys`. Signing itself uses the native
//! `platform_crypto::secp256k1` implementation.

use std::collections::BTreeMap;

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use fc_io::raw_fwd::{Pack, Unpack};
use platform_crypto::aes::Aes;
use platform_crypto::bigint::BigInt;
use platform_crypto::ripemd160::Ripemd160;
use platform_crypto::secp256k1::{PublicKey, SecretKey};
use platform_crypto::sha256::Sha256;
use platform_crypto::sha512::Sha512;
use protocol::types::address::Address;
use protocol::types::public_key::PublicKeyType;
use util_misc::key_conversion::{key_to_wif, wif_to_key};
use util_strings::word_access::{word, word_count};

use crate::error::{WalletError, WalletResult};

/// `BRAIN_KEY_WORD_COUNT`.
pub const BRAIN_KEY_WORD_COUNT: usize = 16;
/// `graphene::words::word_list_size`.
pub const BRAIN_KEY_WORD_LIST_SIZE: u32 = 49_744;

/// `fc::sha512::hash`.
pub fn sha512(data: &[u8]) -> [u8; 64] {
    Sha512::digest(data)
}

/// `fc::sha256::hash`.
pub fn sha256(data: &[u8]) -> [u8; 32] {
    Sha256::digest(data)
}

/// `graphene::wallet::detail::normalize_brain_key`: upper-case the words and
/// collapse runs of whitespace into single spaces.
pub fn normalize_brain_key(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut preceded_by_whitespace = false;
    let mut non_empty = false;
    for byte in text.bytes() {
        let character = match byte {
            b' ' | b'\t' | b'\r' | b'\n' | 0x0b | 0x0c => {
                preceded_by_whitespace = true;
                continue;
            }
            b'a'..=b'z' => byte - b'a' + b'A',
            other => other,
        };
        if preceded_by_whitespace && non_empty {
            result.push(' ');
        }
        result.push(character as char);
        preceded_by_whitespace = false;
        non_empty = true;
    }
    result
}

/// `graphene::wallet::detail::derive_private_key`: the `sequence_number`-th
/// key of a brain key, SHA-512 over `prefix sequence` narrowed by SHA-256.
pub fn derive_private_key(prefix_string: &str, sequence_number: i32) -> WalletResult<SecretKey> {
    let sequence_string = sequence_number.to_string();
    let seed = format!("{prefix_string} {sequence_string}");
    let hash = Sha512::digest(seed.as_bytes());
    let secret = Sha256::digest(&hash);
    SecretKey::from_bytes(&secret).ok_or_else(|| {
        WalletError::Crypto(format!(
            "derived key {sequence_number} is not a valid secp256k1 secret"
        ))
    })
}

/// The public key of a secret, as a protocol public key.
pub fn public_key_from_secret(secret: &SecretKey) -> PublicKeyType {
    use fc_crypto::ecc::PublicKeyData;
    PublicKeyType::new(PublicKeyData::new(secret.public_key().to_compressed()))
}

/// A WIF private key decoded to a secret.
pub fn private_key_from_wif(wif: &str) -> WalletResult<SecretKey> {
    let bytes = wif_to_key(wif).ok_or(WalletError::InvalidPrivateKey)?;
    SecretKey::from_bytes(&bytes).ok_or(WalletError::InvalidPrivateKey)
}

/// A secret encoded as WIF.
pub fn private_key_to_wif(secret: &SecretKey) -> String {
    key_to_wif(&secret.to_bytes())
}

/// `graphene::wallet::detail::address_to_shorthash`: the first 32-bit word of
/// the address hash as eight hex digits.
pub fn address_to_shorthash(address: &Address) -> String {
    let word = u32::from_le_bytes([
        address.addr[0],
        address.addr[1],
        address.addr[2],
        address.addr[3],
    ]);
    format!("{word:08x}")
}

/// `address(const public_key_type& pub)`: RIPEMD-160 of SHA-512 of the
/// compressed key.
pub fn public_key_address(key: &PublicKeyType) -> Address {
    Address::from_hash(Ripemd160::digest(&sha512(&key.key_data.0)))
}

/// `pts_address(pub, compressed, version)` converted to a graphene
/// [`Address`] by `address(const pts_address&)`.
///
/// A PTS address is `version || ripemd160(sha256(pub)) || checksum`, where the
/// checksum is the first four bytes of `sha256(sha256(version || hash))`. The
/// graphene address then hashes those 25 bytes once more.
pub fn pts_address(
    key: &PublicKeyType,
    compressed: bool,
    version: u8,
) -> WalletResult<Address> {
    let serialized: Vec<u8> = if compressed {
        key.key_data.0.to_vec()
    } else {
        let point = PublicKey::from_compressed(&key.key_data.0)
            .ok_or_else(|| WalletError::Crypto("invalid public key".to_string()))?;
        point.to_uncompressed().to_vec()
    };
    let sha = Sha256::digest(&serialized);
    let rep = Ripemd160::digest(&sha);
    let mut addr = [0u8; 25];
    addr[0] = version;
    addr[1..21].copy_from_slice(&rep);
    let check = Sha256::digest(&Sha256::digest(&addr[..21]));
    addr[21..].copy_from_slice(&check[..4]);
    Ok(Address::from_hash(Ripemd160::digest(&addr)))
}

/// `brain_key_info`: a brain key, its first private key and public key.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BrainKeyInfo {
    /// The normalized brain key.
    pub brain_priv_key: String,
    /// The WIF private key derived at sequence 0.
    pub wif_priv_key: String,
    /// The matching public key.
    pub pub_key: PublicKeyType,
}

impl ToVariant for BrainKeyInfo {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.set("brain_priv_key", Variant::string(self.brain_priv_key.clone()));
        object.set("wif_priv_key", Variant::string(self.wif_priv_key.clone()));
        object.set("pub_key", Variant::string(self.pub_key.to_base58()));
        Ok(Variant::Object(object.into()))
    }
}

impl FromVariant for BrainKeyInfo {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let text = |key: &str| -> Result<String, VariantError> {
            object
                .get(key)
                .ok_or_else(|| VariantError::KeyNotFound {
                    key: key.to_string(),
                })?
                .as_string()
        };
        let pub_key = object
            .get("pub_key")
            .ok_or_else(|| VariantError::KeyNotFound {
                key: "pub_key".to_string(),
            })?
            .as_string()?;
        Ok(BrainKeyInfo {
            brain_priv_key: text("brain_priv_key")?,
            wif_priv_key: text("wif_priv_key")?,
            pub_key: PublicKeyType::from_base58(&pub_key).map_err(|_| VariantError::BadCast {
                from: fc_base::variant::VariantType::String,
                to: "public_key_type",
            })?,
        })
    }
}

/// `graphene::wallet::utility::derive_owner_keys_from_brain_key`: derive
/// `number_of_desired_keys` possible owner keys.
pub fn derive_owner_keys_from_brain_key(
    brain_key: &str,
    number_of_desired_keys: u32,
) -> WalletResult<Vec<BrainKeyInfo>> {
    if number_of_desired_keys < 1 {
        return Err(WalletError::Assert(
            "number_of_desired_keys should be at least 1".to_string(),
        ));
    }
    let mut results = Vec::new();
    let mut index = 0;
    while index < number_of_desired_keys {
        let secret = derive_private_key(brain_key, index as i32)?;
        results.push(BrainKeyInfo {
            brain_priv_key: brain_key.to_string(),
            wif_priv_key: private_key_to_wif(&secret),
            pub_key: public_key_from_secret(&secret),
        });
        index += 1;
    }
    Ok(results)
}

/// `graphene::wallet::utility::suggest_brain_key`.
///
/// Two 32-byte secrets form one 512-bit integer; 16 words are drawn from it by
/// repeated division by the word-list size, exactly as in the C++.
pub fn suggest_brain_key() -> WalletResult<BrainKeyInfo> {
    let entropy1 = platform_crypto::rand::rand_bytes(32).map_err(|error| WalletError::Io {
        kind: error.kind(),
        message: error.to_string(),
    })?;
    let entropy2 = platform_crypto::rand::rand_bytes(32).map_err(|error| WalletError::Io {
        kind: error.kind(),
        message: error.to_string(),
    })?;

    let mut entropy = BigInt::from_bytes_be(&entropy1);
    entropy = entropy.shl(8 * 32);
    entropy = entropy.add(&BigInt::from_bytes_be(&entropy2));

    let base = BigInt::from_u64(word_count() as u64);
    let mut brain_key = String::new();
    let mut i = 0;
    while i < BRAIN_KEY_WORD_COUNT {
        let (quotient, choice) = entropy.div_rem(&base);
        entropy = quotient;
        if i > 0 {
            brain_key.push(' ');
        }
        brain_key.push_str(word(choice.to_i64() as usize));
        i += 1;
    }

    let brain_key = normalize_brain_key(&brain_key);
    let secret = derive_private_key(&brain_key, 0)?;
    Ok(BrainKeyInfo {
        brain_priv_key: brain_key,
        wif_priv_key: private_key_to_wif(&secret),
        pub_key: public_key_from_secret(&secret),
    })
}

/// `plain_keys`: the wallet's key map and password checksum, as encrypted in
/// the wallet file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlainKeys {
    /// WIF private keys by public key.
    pub keys: BTreeMap<PublicKeyType, String>,
    /// `sha512(password)`.
    pub checksum: [u8; 64],
}

impl Default for PlainKeys {
    fn default() -> Self {
        PlainKeys {
            keys: BTreeMap::new(),
            checksum: [0u8; 64],
        }
    }
}

impl PlainKeys {
    /// `fc::raw::pack(plain_keys)`: the map, then the 64-byte checksum.
    pub fn pack(&self) -> WalletResult<Vec<u8>> {
        let mut out = Vec::new();
        self.keys
            .pack(&mut out, crate::objects::MAX_DEPTH)
            .map_err(|error| WalletError::Crypto(error.to_string()))?;
        out.extend_from_slice(&self.checksum);
        Ok(out)
    }

    /// `fc::raw::unpack<plain_keys>`.
    pub fn unpack(bytes: &[u8]) -> WalletResult<Self> {
        let mut cursor = bytes;
        let keys = BTreeMap::<PublicKeyType, String>::unpack(&mut cursor, crate::objects::MAX_DEPTH)
            .map_err(|error| WalletError::Crypto(error.to_string()))?;
        if cursor.len() < 64 {
            return Err(WalletError::Crypto(
                "plain_keys is truncated: missing the checksum".to_string(),
            ));
        }
        let mut checksum = [0u8; 64];
        checksum.copy_from_slice(&cursor[..64]);
        Ok(PlainKeys { keys, checksum })
    }

    /// `fc::aes_encrypt(checksum, packed)`: AES-256-CBC with the first half of
    /// the checksum as key, the second half as IV, and PKCS#7 padding.
    pub fn encrypt(&self) -> WalletResult<Vec<u8>> {
        let plain = self.pack()?;
        Ok(aes_encrypt(&self.checksum, &plain))
    }

    /// `fc::aes_decrypt(password, cipher)` followed by the checksum check of
    /// `wallet_api::unlock`.
    pub fn decrypt(password_hash: &[u8; 64], cipher_text: &[u8]) -> WalletResult<Self> {
        let plain = aes_decrypt(password_hash, cipher_text)?;
        let result = PlainKeys::unpack(&plain)?;
        if result.checksum != *password_hash {
            return Err(WalletError::Assert("Invalid password".to_string()));
        }
        Ok(result)
    }
}

/// `fc::aes_encrypt(const sha512&, const vector<char>&)`.
pub fn aes_encrypt(key: &[u8; 64], plain_text: &[u8]) -> Vec<u8> {
    let cipher = Aes::new(&key[..32]);
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&key[32..48]);
    cipher.cbc_encrypt_pkcs7(&iv, plain_text)
}

/// `fc::aes_decrypt(const sha512&, const vector<char>&)`.
pub fn aes_decrypt(key: &[u8; 64], cipher_text: &[u8]) -> WalletResult<Vec<u8>> {
    let cipher = Aes::new(&key[..32]);
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&key[32..48]);
    cipher
        .cbc_decrypt_pkcs7(&iv, cipher_text)
        .ok_or_else(|| WalletError::Crypto("AES decryption failed: bad padding".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_brain_key_collapses_whitespace_and_uppercases() {
        assert_eq!(
            normalize_brain_key("  some\twords\nGO  here "),
            "SOME WORDS GO HERE"
        );
        assert_eq!(normalize_brain_key(""), "");
    }

    #[test]
    fn derive_owner_keys_are_unique_and_have_the_address_prefix() {
        let keys = derive_owner_keys_from_brain_key("SOME WORDS GO HERE", 3).unwrap();
        assert_eq!(keys.len(), 3);
        let unique: std::collections::BTreeSet<_> =
            keys.iter().map(|info| info.pub_key.clone()).collect();
        assert_eq!(unique.len(), 3);
        for info in &keys {
            assert!(info.pub_key.to_base58().starts_with("BTS"));
            assert_eq!(info.brain_priv_key, "SOME WORDS GO HERE");
            let secret = private_key_from_wif(&info.wif_priv_key).unwrap();
            assert_eq!(public_key_from_secret(&secret), info.pub_key);
        }
    }

    #[test]
    fn derive_owner_keys_rejects_zero() {
        assert!(matches!(
            derive_owner_keys_from_brain_key("X", 0),
            Err(WalletError::Assert(_))
        ));
    }

    #[test]
    fn plain_keys_round_trip_through_aes() {
        let secret = derive_private_key("BRAIN KEY", 0).unwrap();
        let mut keys = BTreeMap::new();
        keys.insert(public_key_from_secret(&secret), private_key_to_wif(&secret));
        let password_hash = sha512(b"password");
        let plain = PlainKeys {
            keys,
            checksum: password_hash,
        };
        let cipher = plain.encrypt().unwrap();
        assert_ne!(cipher, plain.pack().unwrap());
        let recovered = PlainKeys::decrypt(&password_hash, &cipher).unwrap();
        assert_eq!(recovered, plain);
    }

    #[test]
    fn plain_keys_rejects_a_wrong_password() {
        let secret = derive_private_key("BRAIN KEY", 0).unwrap();
        let mut keys = BTreeMap::new();
        keys.insert(public_key_from_secret(&secret), private_key_to_wif(&secret));
        let plain = PlainKeys {
            keys,
            checksum: sha512(b"right"),
        };
        let cipher = plain.encrypt().unwrap();
        let wrong = sha512(b"wrong");
        // Wrong password: unpad or the checksum fails.
        assert!(PlainKeys::decrypt(&wrong, &cipher).is_err());
    }

    #[test]
    fn address_shorthash_is_eight_hex_digits() {
        let address = Address::from_hash([0xAB, 0xCD, 0xEF, 0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(address_to_shorthash(&address), "01efcdab");
    }

    #[test]
    fn suggested_brain_key_is_consistent() {
        let info = suggest_brain_key().unwrap();
        assert_eq!(info.brain_priv_key.split(' ').count(), BRAIN_KEY_WORD_COUNT);
        assert!(info
            .brain_priv_key
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b == b' '));
        let secret = private_key_from_wif(&info.wif_priv_key).unwrap();
        assert_eq!(public_key_from_secret(&secret), info.pub_key);
        let derived = derive_private_key(&info.brain_priv_key, 0).unwrap();
        assert_eq!(private_key_to_wif(&derived), info.wif_priv_key);
        let other = suggest_brain_key().unwrap();
        assert_ne!(info.brain_priv_key, other.brain_priv_key);
    }

    #[test]
    fn brain_key_info_json_round_trip() {
        let info = derive_owner_keys_from_brain_key("SOME WORDS", 1)
            .unwrap()
            .remove(0);
        let variant = info.to_variant(4).unwrap();
        let back = BrainKeyInfo::from_variant(&variant, 4).unwrap();
        assert_eq!(info, back);
    }
}
