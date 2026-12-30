//! `wallet_data`: the contents of a wallet file.
//!
//! Ports `wallet_structs.hpp`'s `wallet_data`, `key_label`, `plain_keys`'s
//! container and the related `FC_REFLECT`s. The file is JSON with exactly the
//! C++ field names, so a C++ wallet can be read here and the reverse, as long
//! as the encrypted key blob is decrypted with the same password.

use std::collections::{BTreeMap, BTreeSet};

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::{MutableVariantObject, VariantObject};

use crate::error::{WalletError, WalletResult};
use crate::keys::{sha512, PlainKeys};
use crate::objects::{AccountObject, JsonObject, MAX_DEPTH};

/// The default websocket endpoint, `wallet_data::ws_server`'s initializer.
pub const DEFAULT_WS_SERVER: &str = "ws://localhost:8090";

/// One entry of the labeled key index.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyLabel {
    /// The human-readable label.
    pub label: String,
    /// The labeled public key, in base58.
    pub key: String,
}

impl ToVariant for KeyLabel {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object.set("label", Variant::string(self.label.clone()));
        object.set("key", Variant::string(self.key.clone()));
        Ok(object.as_variant())
    }
}

impl FromVariant for KeyLabel {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let label = object.index("label")?.as_string()?;
        let key = object.index("key")?.as_string()?;
        Ok(KeyLabel { label, key })
    }
}

/// The wallet's persistent state, `graphene::wallet::wallet_data`.
#[derive(Clone, Debug, PartialEq)]
pub struct WalletData {
    /// Chain ID this wallet is used with, as a hex digest.
    pub chain_id: String,
    /// Cached account objects of the accounts this wallet knows about.
    pub my_accounts: Vec<AccountObject>,
    /// Encrypted `plain_keys`.
    pub cipher_keys: Vec<u8>,
    /// Extra keys imported for an account, by account id.
    pub extra_keys: BTreeMap<String, BTreeSet<String>>,
    /// Incomplete account registrations: account name to WIF keys.
    pub pending_account_registrations: BTreeMap<String, Vec<String>>,
    /// Incomplete witness registrations: witness name to WIF key.
    pub pending_witness_registrations: BTreeMap<String, String>,
    /// The labeled keys index, ordered by label.
    pub labeled_keys: Vec<KeyLabel>,
    /// Blind receipts, kept in their JSON form.
    pub blind_receipts: Vec<Variant>,
    /// The server websocket endpoint.
    pub ws_server: String,
    /// The server user name.
    pub ws_user: String,
    /// The server password.
    pub ws_password: String,
}

impl Default for WalletData {
    fn default() -> Self {
        WalletData {
            chain_id: String::new(),
            my_accounts: Vec::new(),
            cipher_keys: Vec::new(),
            extra_keys: BTreeMap::new(),
            pending_account_registrations: BTreeMap::new(),
            pending_witness_registrations: BTreeMap::new(),
            labeled_keys: Vec::new(),
            blind_receipts: Vec::new(),
            ws_server: DEFAULT_WS_SERVER.to_string(),
            ws_user: String::new(),
            ws_password: String::new(),
        }
    }
}

/// The instance number of an object id such as `1.2.17`.
fn object_instance(id: &str) -> u64 {
    id.rsplit('.')
        .next()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0)
}

impl WalletData {
    /// `wallet_data::my_account_ids`.
    pub fn my_account_ids(&self) -> Vec<String> {
        self.my_accounts
            .iter()
            .filter_map(|account| account.id().ok())
            .collect()
    }

    /// `wallet_data::update_account`: insert or replace by account id.
    /// Returns true when the account was newly inserted.
    pub fn update_account(&mut self, account: AccountObject) -> WalletResult<bool> {
        let id = account.id()?;
        for existing in self.my_accounts.iter_mut() {
            if existing.id()? == id {
                *existing = account;
                return Ok(false);
            }
        }
        self.my_accounts.push(account);
        self.my_accounts
            .sort_by_key(|entry| object_instance(&entry.id().unwrap_or_default()));
        Ok(true)
    }

    /// Find a cached account by id.
    pub fn account(&self, id: &str) -> Option<&AccountObject> {
        self.my_accounts.iter().find(|a| a.id().as_deref() == Ok(id))
    }

    /// Read the plain keys from `cipher_keys` with the password hash.
    pub fn read_keys(&self, password_hash: &[u8; 64]) -> WalletResult<PlainKeys> {
        if self.cipher_keys.is_empty() {
            return Err(WalletError::WalletLocked);
        }
        PlainKeys::decrypt(password_hash, &self.cipher_keys)
    }
}

fn variant_object(pairs: impl IntoIterator<Item = (String, Variant)>) -> Variant {
    let mut object = MutableVariantObject::new();
    for (key, value) in pairs {
        object.set(key, value);
    }
    object.as_variant()
}

impl ToVariant for WalletData {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let accounts: Vec<Variant> = self
            .my_accounts
            .iter()
            .map(|account| account.to_variant(max_depth.saturating_sub(1)))
            .collect::<Result<_, _>>()?;
        let extra_keys = variant_object(self.extra_keys.iter().map(|(account, keys)| {
            let keys: Vec<Variant> = keys.iter().map(|key| Variant::string(key.clone())).collect();
            (account.clone(), Variant::array(keys))
        }));
        let pending_accounts =
            variant_object(self.pending_account_registrations.iter().map(|(name, keys)| {
                let keys: Vec<Variant> = keys.iter().map(|key| Variant::string(key.clone())).collect();
                (name.clone(), Variant::array(keys))
            }));
        let pending_witnesses = variant_object(
            self.pending_witness_registrations
                .iter()
                .map(|(name, key)| (name.clone(), Variant::string(key.clone()))),
        );
        let labeled: Vec<Variant> = self
            .labeled_keys
            .iter()
            .map(|entry| entry.to_variant(max_depth.saturating_sub(1)))
            .collect::<Result<_, _>>()?;

        let mut object = MutableVariantObject::new();
        object.set("chain_id", Variant::string(self.chain_id.clone()));
        object.set("my_accounts", Variant::array(accounts));
        object.set(
            "cipher_keys",
            Variant::blob(fc_base::variant::Blob::from_bytes(self.cipher_keys.clone())),
        );
        object.set("extra_keys", extra_keys);
        object.set("pending_account_registrations", pending_accounts);
        object.set("pending_witness_registrations", pending_witnesses);
        object.set("labeled_keys", Variant::array(labeled));
        object.set("blind_receipts", Variant::array(self.blind_receipts.clone()));
        object.set("ws_server", Variant::string(self.ws_server.clone()));
        object.set("ws_user", Variant::string(self.ws_user.clone()));
        object.set("ws_password", Variant::string(self.ws_password.clone()));
        Ok(object.as_variant())
    }
}

fn read_string_array(value: &Variant) -> Result<Vec<String>, VariantError> {
    value
        .get_array()?
        .iter()
        .map(|entry| entry.as_string())
        .collect()
}

impl FromVariant for WalletData {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let depth = max_depth.saturating_sub(1);
        let chain_id = match object.get("chain_id") {
            Some(chain) => chain.as_string()?,
            None => String::new(),
        };
        let my_accounts = match object.get("my_accounts") {
            Some(accounts) => accounts
                .get_array()?
                .iter()
                .map(|entry| AccountObject::from_variant(entry))
                .collect::<WalletResult<Vec<_>>>()
                .map_err(|_| VariantError::BadCast {
                    from: fc_base::variant::VariantType::Array,
                    to: "account_multi_index_type",
                })?,
            None => Vec::new(),
        };
        let cipher_keys = match object.get("cipher_keys") {
            Some(keys) => keys.as_blob()?.data,
            None => Vec::new(),
        };
        let extra_keys = match object.get("extra_keys") {
            Some(entries) => {
                let entries = entries.get_object()?;
                let mut result = BTreeMap::new();
                for entry in entries.entries() {
                    result.insert(
                        entry.key().to_string(),
                        read_string_array(entry.value())?.into_iter().collect::<BTreeSet<_>>(),
                    );
                }
                result
            }
            None => BTreeMap::new(),
        };
        let pending_account_registrations = match object.get("pending_account_registrations") {
            Some(entries) => {
                let entries = entries.get_object()?;
                let mut result = BTreeMap::new();
                for entry in entries.entries() {
                    result.insert(entry.key().to_string(), read_string_array(entry.value())?);
                }
                result
            }
            None => BTreeMap::new(),
        };
        let pending_witness_registrations = match object.get("pending_witness_registrations") {
            Some(entries) => {
                let entries = entries.get_object()?;
                let mut result = BTreeMap::new();
                for entry in entries.entries() {
                    result.insert(entry.key().to_string(), entry.value().as_string()?);
                }
                result
            }
            None => BTreeMap::new(),
        };
        let labeled_keys = match object.get("labeled_keys") {
            Some(entries) => entries
                .get_array()?
                .iter()
                .map(|entry| KeyLabel::from_variant(entry, depth))
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
        };
        let blind_receipts = match object.get("blind_receipts") {
            Some(entries) => entries.get_array()?.to_vec(),
            None => Vec::new(),
        };
        let text = |key: &str, default: &str| -> Result<String, VariantError> {
            match object.get(key) {
                Some(value) => value.as_string(),
                None => Ok(default.to_string()),
            }
        };
        Ok(WalletData {
            chain_id,
            my_accounts,
            cipher_keys,
            extra_keys,
            pending_account_registrations,
            pending_witness_registrations,
            labeled_keys,
            blind_receipts,
            ws_server: text("ws_server", DEFAULT_WS_SERVER)?,
            ws_user: text("ws_user", "")?,
            ws_password: text("ws_password", "")?,
        })
    }
}

/// `signed_message_meta`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignedMessageMeta {
    /// The signing account's name.
    pub account: String,
    /// The account's memo key, in base58.
    pub memo_key: String,
    /// The head block number at signing time.
    pub block: u32,
    /// The head block time at signing time, ISO with a trailing `Z`.
    pub time: String,
}

/// `signed_message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SignedMessage {
    /// The signed text.
    pub message: String,
    /// Who signed it and when.
    pub meta: SignedMessageMeta,
    /// The compact signature, in base58.
    pub signature: Option<String>,
}

impl SignedMessage {
    /// `signed_message::digest`.
    pub fn digest(&self) -> [u8; 32] {
        use platform_crypto::sha256::Sha256;
        let text = format!(
            "{}\naccount={}\nmemokey={}\nblock={}\ntimestamp={}",
            self.message, self.meta.account, self.meta.memo_key, self.meta.block, self.meta.time
        );
        Sha256::digest(text.as_bytes())
    }
}

impl ToVariant for SignedMessageMeta {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object.set("account", Variant::string(self.account.clone()));
        object.set("memo_key", Variant::string(self.memo_key.clone()));
        object.set("block", Variant::uint64(self.block as u64));
        object.set("time", Variant::string(self.time.clone()));
        Ok(object.as_variant())
    }
}

impl FromVariant for SignedMessageMeta {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        Ok(SignedMessageMeta {
            account: object.index("account")?.as_string()?,
            memo_key: object.index("memo_key")?.as_string()?,
            block: object.index("block")?.as_uint64()? as u32,
            time: object.index("time")?.as_string()?,
        })
    }
}

impl ToVariant for SignedMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object.set("message", Variant::string(self.message.clone()));
        object.set("meta", self.meta.to_variant(max_depth)?);
        object.set(
            "signature",
            match &self.signature {
                Some(signature) => Variant::string(signature.clone()),
                None => Variant::Null,
            },
        );
        Ok(object.as_variant())
    }
}

impl FromVariant for SignedMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let signature = match object.get("signature") {
            Some(Variant::Null) | None => None,
            Some(other) => Some(other.as_string()?),
        };
        Ok(SignedMessage {
            message: object.index("message")?.as_string()?,
            meta: SignedMessageMeta::from_variant(object.index("meta")?, max_depth)?,
            signature,
        })
    }
}

/// The `exported_account_keys` structure of an account key export.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportedAccountKeys {
    /// The account's name.
    pub account_name: String,
    /// AES-encrypted `private_key_type` blobs.
    pub encrypted_private_keys: Vec<Vec<u8>>,
    /// The account's public keys, in base58.
    pub public_keys: Vec<String>,
}

/// The `exported_keys` structure of an account key export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportedKeys {
    /// `sha512(sha512(password))`.
    pub password_checksum: [u8; 64],
    /// Per-account key bundles.
    pub account_keys: Vec<ExportedAccountKeys>,
}

impl Default for ExportedKeys {
    fn default() -> Self {
        ExportedKeys {
            password_checksum: [0u8; 64],
            account_keys: Vec::new(),
        }
    }
}

/// `sha512(sha512(password))`, the checksum of an exported key file.
pub fn export_password_checksum(password: &str) -> [u8; 64] {
    let first = sha512(password.as_bytes());
    sha512(&first)
}

impl ToVariant for ExportedAccountKeys {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object.set("account_name", Variant::string(self.account_name.clone()));
        object.set(
            "encrypted_private_keys",
            Variant::array(
                self.encrypted_private_keys
                    .iter()
                    .map(|key| Variant::blob(fc_base::variant::Blob::from_bytes(key.clone())))
                    .collect(),
            ),
        );
        object.set(
            "public_keys",
            Variant::array(
                self.public_keys
                    .iter()
                    .map(|key| Variant::string(key.clone()))
                    .collect(),
            ),
        );
        Ok(object.as_variant())
    }
}

impl FromVariant for ExportedAccountKeys {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let encrypted = object
            .index("encrypted_private_keys")?
            .get_array()?
            .iter()
            .map(|entry| Ok(entry.as_blob()?.data))
            .collect::<Result<Vec<_>, VariantError>>()?;
        let public_keys = object
            .index("public_keys")?
            .get_array()?
            .iter()
            .map(|entry| entry.as_string())
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ExportedAccountKeys {
            account_name: object.index("account_name")?.as_string()?,
            encrypted_private_keys: encrypted,
            public_keys,
        })
    }
}

impl ToVariant for ExportedKeys {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object.set(
            "password_checksum",
            Variant::blob(fc_base::variant::Blob::from_bytes(self.password_checksum.to_vec())),
        );
        object.set(
            "account_keys",
            Variant::array(
                self.account_keys
                    .iter()
                    .map(|keys| keys.to_variant(max_depth))
                    .collect::<Result<_, _>>()?,
            ),
        );
        Ok(object.as_variant())
    }
}

impl FromVariant for ExportedKeys {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let checksum = object.index("password_checksum")?.as_blob()?;
        let mut password_checksum = [0u8; 64];
        let take = checksum.len().min(64);
        password_checksum[..take].copy_from_slice(&checksum.as_slice()[..take]);
        let account_keys = object
            .index("account_keys")?
            .get_array()?
            .iter()
            .map(|entry| ExportedAccountKeys::from_variant(entry, max_depth))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(ExportedKeys {
            password_checksum,
            account_keys,
        })
    }
}

/// Read a wallet file.
pub fn load_wallet_data(path: impl AsRef<std::path::Path>) -> WalletResult<WalletData> {
    let variant = fc_io::json::from_file(path)?;
    Ok(WalletData::from_variant(&variant, MAX_DEPTH)?)
}

/// Write a wallet file as pretty JSON.
pub fn save_wallet_data(path: impl AsRef<std::path::Path>, data: &WalletData) -> WalletResult<()> {
    let variant = data.to_variant(MAX_DEPTH)?;
    fc_io::json::save_value_to_file(
        &variant,
        path,
        true,
        fc_base::variant::OutputFormatting::LegacyGenerator,
        MAX_DEPTH,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::objects::AccountObject;

    fn account(id: &str, name: &str) -> AccountObject {
        let mut object = MutableVariantObject::new();
        object.set("id", Variant::string(id));
        object.set("name", Variant::string(name));
        let mut options = MutableVariantObject::new();
        options.set(
            "memo_key",
            Variant::string("BTS6MRyAjQq8ud7hVNYcfnVPJqcVpscN5So8BhtHuGYqET5GDW5CV"),
        );
        object.set("options", options.as_variant());
        AccountObject(object.into())
    }

    #[test]
    fn wallet_data_json_uses_the_cpp_field_names() {
        let data = WalletData::default();
        let json = fc_io::json::to_pretty_string(&data.to_variant(MAX_DEPTH).unwrap()).unwrap();
        for field in [
            "chain_id",
            "my_accounts",
            "cipher_keys",
            "extra_keys",
            "pending_account_registrations",
            "pending_witness_registrations",
            "labeled_keys",
            "blind_receipts",
            "ws_server",
            "ws_user",
            "ws_password",
        ] {
            assert!(json.contains(&format!("\"{field}\"")), "missing {field}: {json}");
        }
    }

    #[test]
    fn wallet_data_round_trips_through_json() {
        let mut data = WalletData::default();
        data.chain_id = "4018d7844c78f6a6c41c6a552b898022310fc5dec06da467ee7905a8dad512c8".into();
        data.cipher_keys = vec![1, 2, 3, 4, 5];
        data.my_accounts.push(account("1.2.17", "alice"));
        data.my_accounts.push(account("1.2.9", "bob"));
        data.extra_keys.insert(
            "1.2.17".into(),
            ["BTS6MRyAjQq8ud7hVNYcfnVPJqcVpscN5So8BhtHuGYqET5GDW5CV".to_string()]
                .into_iter()
                .collect(),
        );
        data.pending_account_registrations
            .insert("carol".into(), vec!["5K".into()]);
        data.pending_witness_registrations
            .insert("dave".into(), "5L".into());
        data.labeled_keys.push(KeyLabel {
            label: "mine".into(),
            key: "BTS6MRyAjQq8ud7hVNYcfnVPJqcVpscN5So8BhtHuGYqET5GDW5CV".into(),
        });
        data.ws_server = "ws://example:8090".into();
        data.ws_user = "user".into();
        data.ws_password = "secret".into();

        let json = fc_io::json::to_string(&data.to_variant(MAX_DEPTH).unwrap()).unwrap();
        let parsed = fc_io::json::from_string(&json).unwrap();
        let back = WalletData::from_variant(&parsed, MAX_DEPTH).unwrap();
        assert_eq!(back, data);
    }

    #[test]
    fn update_account_inserts_and_replaces_in_id_order() {
        let mut data = WalletData::default();
        assert!(data.update_account(account("1.2.10", "ten")).unwrap());
        assert!(data.update_account(account("1.2.9", "nine")).unwrap());
        assert_eq!(
            data.my_accounts
                .iter()
                .map(|a| a.id().unwrap())
                .collect::<Vec<_>>(),
            vec!["1.2.9", "1.2.10"]
        );
        assert!(!data.update_account(account("1.2.10", "TEN")).unwrap());
        assert_eq!(data.my_accounts[1].name().unwrap(), "TEN");
        assert_eq!(data.my_account_ids(), vec!["1.2.9", "1.2.10"]);
    }

    #[test]
    fn exported_keys_checksum_and_round_trip() {
        let checksum = export_password_checksum("pw");
        assert_eq!(checksum, sha512(&sha512(b"pw")));
        let exported = ExportedKeys {
            password_checksum: checksum,
            account_keys: vec![ExportedAccountKeys {
                account_name: "alice".into(),
                encrypted_private_keys: vec![vec![9, 8, 7]],
                public_keys: vec!["BTS6MRyAjQq8ud7hVNYcfnVPJqcVpscN5So8BhtHuGYqET5GDW5CV".into()],
            }],
        };
        let variant = exported.to_variant(MAX_DEPTH).unwrap();
        let back = ExportedKeys::from_variant(&variant, MAX_DEPTH).unwrap();
        assert_eq!(back, exported);
    }

    #[test]
    fn signed_message_digest_matches_the_cpp_layout() {
        let message = SignedMessage {
            message: "hello".into(),
            meta: SignedMessageMeta {
                account: "alice".into(),
                memo_key: "BTS6MRy".into(),
                block: 42,
                time: "2020-01-01T00:00:00Z".into(),
            },
            signature: None,
        };
        let digest = message.digest();
        let expected = platform_crypto::sha256::Sha256::digest(
            b"hello\naccount=alice\nmemokey=BTS6MRy\nblock=42\ntimestamp=2020-01-01T00:00:00Z",
        );
        assert_eq!(digest, expected);
    }
}
