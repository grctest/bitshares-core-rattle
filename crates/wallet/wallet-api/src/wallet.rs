//! The wallet object: its file, its keys, and signing.
//!
//! Ports `wallet_api_impl` from `wallet_api_impl.cpp` and the key/signing half
//! of `wallet.cpp` and `wallet_sign.cpp`: lock/unlock, password changes,
//! wallet file save/load/copy, key import, transaction signing and
//! broadcasting, memos and signed messages.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::rc::Rc;

use fc_base::variant::{FromVariant, ToVariant, Variant};
use fc_crypto::ecc::PublicKeyData;
use platform_crypto::secp256k1::{CompactSignature, SecretKey};
use protocol::core::base::SignatureType;
use protocol::core::transaction::SignedTransaction;
use protocol::ops::memo::MemoData;
use protocol::types::hash_types::ChainIdType;
use protocol::types::public_key::PublicKeyType;

use crate::error::{WalletError, WalletResult};
use crate::keys::{
    address_to_shorthash, derive_owner_keys_from_brain_key, derive_private_key, normalize_brain_key,
    private_key_from_wif, private_key_to_wif, public_key_from_secret, sha512, suggest_brain_key,
    BrainKeyInfo, PlainKeys,
};
use crate::memo;
use crate::objects::{AccountObject, JsonObject, MAX_DEPTH};
use crate::remote::{chain_id_from_string, FeeSchedule, RemoteNode};
use crate::time::{now_seconds, parse_iso_time};
use crate::wallet_data::{
    export_password_checksum, load_wallet_data, save_wallet_data, ExportedKeys, SignedMessage,
    WalletData,
};

/// `-----BEGIN BITSHARES SIGNED MESSAGE-----`.
pub const ENC_HEADER: &str = "-----BEGIN BITSHARES SIGNED MESSAGE-----\n";
/// `-----BEGIN META-----`.
pub const ENC_META: &str = "-----BEGIN META-----\n";
/// `-----BEGIN SIGNATURE-----`.
pub const ENC_SIG: &str = "-----BEGIN SIGNATURE-----\n";
/// `-----END BITSHARES SIGNED MESSAGE-----`.
pub const ENC_FOOTER: &str = "-----END BITSHARES SIGNED MESSAGE-----";

/// The extension `copy_wallet_file` appends to backups.
pub const WALLET_FILENAME_EXTENSION: &str = ".wallet";

/// What the wallet needs from the chain's head block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HeadBlock {
    /// `head_block_number`.
    pub number: u32,
    /// `head_block_id`, hex.
    pub id: String,
    /// `time`, seconds since the epoch.
    pub time: u32,
}

/// The wallet. `R` is the chain connection: a real node client or the
/// in-memory fixture.
pub struct WalletApi<R: RemoteNode> {
    /// The wallet file this wallet saves to.
    pub wallet_filename: String,
    /// The persistent wallet data.
    pub wallet: WalletData,
    /// The unlocked private keys, WIF by public key.
    pub keys: BTreeMap<PublicKeyType, String>,
    /// `sha512(password)` while unlocked, all zero while locked.
    pub checksum: [u8; 64],
    /// The chain id, hex.
    pub chain_id: String,
    /// The chain connection.
    pub remote: R,
    /// Open builder transactions.
    pub builder_transactions: BTreeMap<u32, SignedTransaction>,
    /// Recently generated transaction ids and their generation time, so a
    /// repeated command does not produce a duplicate transaction id.
    pub recently_generated_transactions: Vec<(u32, String)>,
    /// Set by the node's `set_block_applied_callback`; drained by
    /// [`WalletApi::poll_block_applied`] to call [`WalletApi::resync`].
    block_applied_pending: Rc<Cell<bool>>,
}

fn zero_checksum() -> [u8; 64] {
    [0u8; 64]
}

fn is_zero_checksum(checksum: &[u8; 64]) -> bool {
    *checksum == zero_checksum()
}

impl<R: RemoteNode> WalletApi<R> {
    /// `wallet_api_impl(wallet_api&, const wallet_data&, fc::api<login_api>)`:
    /// connect, check the chain id, and prepare the wallet.
    pub fn new(initial_data: WalletData, remote: R) -> WalletResult<Self> {
        let remote_chain_id = remote.get_chain_id()?;
        let chain_id = if initial_data.chain_id.is_empty() {
            remote_chain_id.clone()
        } else {
            initial_data.chain_id.clone()
        };
        if !chain_id.eq_ignore_ascii_case(&remote_chain_id) {
            return Err(WalletError::ChainIdMismatch {
                wallet: chain_id,
                remote: remote_chain_id,
            });
        }
        let mut wallet = initial_data;
        wallet.chain_id = chain_id.clone();
        let block_applied_pending = Rc::new(Cell::new(false));
        let pending = block_applied_pending.clone();
        remote.set_block_applied_callback(Rc::new(move |_block_id| {
            // The C++ posts `resync` to a fiber from this callback. This port
            // is single-threaded and owns the remote inside `WalletApi`, so
            // the callback records the notification and the driver calls
            // `poll_block_applied` between commands.
            pending.set(true);
        }))?;
        Ok(WalletApi {
            wallet_filename: String::new(),
            wallet,
            keys: BTreeMap::new(),
            checksum: zero_checksum(),
            chain_id,
            remote,
            builder_transactions: BTreeMap::new(),
            recently_generated_transactions: Vec::new(),
            block_applied_pending,
        })
    }

    /// The chain id as a protocol type.
    pub fn chain_id_type(&self) -> WalletResult<ChainIdType> {
        chain_id_from_string(&self.chain_id)
    }

    /// Set the file the wallet saves to.
    pub fn set_wallet_filename(&mut self, wallet_filename: &str) {
        self.wallet_filename = wallet_filename.to_string();
    }

    /// The file the wallet saves to.
    pub fn get_wallet_filename(&self) -> String {
        self.wallet_filename.clone()
    }

    /// `wallet_api::is_new`: no keys have ever been saved.
    pub fn is_new(&self) -> bool {
        self.wallet.cipher_keys.is_empty()
    }

    /// `wallet_api_impl::is_locked`.
    pub fn is_locked(&self) -> bool {
        is_zero_checksum(&self.checksum)
    }

    /// `wallet_api::lock`: encrypt the keys, drop them from memory.
    pub fn lock(&mut self) -> WalletResult<()> {
        if self.is_locked() {
            return Err(WalletError::Assert("Wallet is already locked".to_string()));
        }
        self.encrypt_keys()?;
        self.keys.clear();
        self.checksum = zero_checksum();
        Ok(())
    }

    /// `wallet_api::unlock`.
    pub fn unlock(&mut self, password: &str) -> WalletResult<()> {
        if password.is_empty() {
            return Err(WalletError::Assert("Password must not be empty".to_string()));
        }
        let password_hash = sha512(password.as_bytes());
        let plain = self.wallet.read_keys(&password_hash)?;
        self.keys = plain.keys;
        self.checksum = plain.checksum;
        Ok(())
    }

    /// `wallet_api::set_password`.
    pub fn set_password(&mut self, password: &str) -> WalletResult<()> {
        if !self.is_new() && self.is_locked() {
            return Err(WalletError::Assert(
                "The wallet must be unlocked before the password can be set".to_string(),
            ));
        }
        self.checksum = sha512(password.as_bytes());
        self.lock()
    }

    /// `wallet_api_impl::encrypt_keys`: refresh `cipher_keys` from the
    /// unlocked key map.
    pub fn encrypt_keys(&mut self) -> WalletResult<()> {
        if self.is_locked() {
            return Ok(());
        }
        let plain = PlainKeys {
            keys: self.keys.clone(),
            checksum: self.checksum,
        };
        self.wallet.cipher_keys = plain.encrypt()?;
        Ok(())
    }

    /// `wallet_api::dump_private_keys`.
    pub fn dump_private_keys(&self) -> WalletResult<BTreeMap<PublicKeyType, String>> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        Ok(self.keys.clone())
    }

    /// `wallet_api_impl::get_private_key`.
    pub fn get_private_key(&self, public_key: &PublicKeyType) -> WalletResult<SecretKey> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let wif = self
            .keys
            .get(public_key)
            .ok_or_else(|| WalletError::KeyNotFound(public_key.to_base58()))?;
        private_key_from_wif(wif)
    }

    /// `wallet_api_impl::get_private_key_for_account`.
    pub fn get_private_key_for_account(
        &self,
        account: &AccountObject,
    ) -> WalletResult<SecretKey> {
        let active_keys = account.active_keys()?;
        if active_keys.len() != 1 {
            return Err(WalletError::Assert(
                "Expecting a simple authority with one active key".to_string(),
            ));
        }
        self.get_private_key(&active_keys[0])
    }

    /// `wallet_api_impl::import_key`. Returns true when the key belongs to
    /// the account's owner, active or memo keys.
    pub fn import_key(&mut self, account_name_or_id: &str, wif_key: &str) -> WalletResult<bool> {
        let secret = private_key_from_wif(wif_key)?;
        let public_key = public_key_from_secret(&secret);
        let account = self.remote.get_account_object(account_name_or_id)?;
        let all_keys = account.all_keys()?;
        self.keys.insert(public_key, wif_key.to_string());
        let account_id = account.id()?;
        self.wallet.update_account(account)?;
        self.wallet
            .extra_keys
            .entry(account_id)
            .or_default()
            .insert(public_key.to_base58());
        Ok(all_keys.contains(&public_key))
    }

    /// `wallet_api::import_key`: back up the wallet file around the import
    /// and save when the key belongs to the account.
    ///
    /// The C++ always tries to save, and fails when no wallet filename is
    /// set. Here an unset filename skips the backup and save so the wallet
    /// can also be used in memory.
    pub fn import_key_and_save(
        &mut self,
        account_name_or_id: &str,
        wif_key: &str,
    ) -> WalletResult<bool> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let secret = private_key_from_wif(wif_key)?;
        let public = public_key_from_secret(&secret);
        let shorthash = address_to_shorthash(&public.to_address());
        let configured = !self.wallet_filename.is_empty();
        let wallet_filename = self.wallet_filename.clone();
        let backup_prefix = |kind: &str| -> String {
            let name = format!("{kind}-import-key-{shorthash}");
            match Path::new(&wallet_filename).parent() {
                Some(parent) if !parent.as_os_str().is_empty() => {
                    parent.join(name).to_string_lossy().to_string()
                }
                _ => name,
            }
        };
        if configured {
            self.copy_wallet_file(&backup_prefix("before"))?;
        }
        let matched = self.import_key(account_name_or_id, wif_key)?;
        if matched && configured {
            self.save_wallet_file("")?;
            self.copy_wallet_file(&backup_prefix("after"))?;
        }
        Ok(matched)
    }

    /// `wallet_api_impl::find_first_unused_derived_key_index`.
    pub fn find_first_unused_derived_key_index(&self, parent_key: &SecretKey) -> WalletResult<i32> {
        let mut first_unused = 0;
        let mut consecutive = 0;
        let mut key_index = 0;
        loop {
            let derived = derive_private_key(&private_key_to_wif(parent_key), key_index)?;
            let public = public_key_from_secret(&derived);
            if !self.keys.contains_key(&public) {
                if consecutive != 0 {
                    consecutive += 1;
                    if consecutive > 5 {
                        return Ok(first_unused);
                    }
                } else {
                    first_unused = key_index;
                    consecutive = 1;
                }
            } else {
                first_unused = 0;
                consecutive = 0;
            }
            key_index += 1;
        }
    }

    /// `wallet_api_impl::copy_wallet_file`: back up the wallet file next to
    /// `destination_filename`, never overwriting.
    pub fn copy_wallet_file(&self, destination_filename: &str) -> WalletResult<bool> {
        let source = Path::new(&self.wallet_filename);
        if !source.exists() {
            return Ok(false);
        }
        let mut destination = format!("{destination_filename}{WALLET_FILENAME_EXTENSION}");
        let mut suffix = 0;
        while Path::new(&destination).exists() {
            suffix += 1;
            destination = format!("{destination_filename}-{suffix}{WALLET_FILENAME_EXTENSION}");
        }
        if let Some(parent) = Path::new(&destination).parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        std::fs::copy(source, &destination)?;
        Ok(true)
    }

    /// `wallet_api_impl::load_wallet_file`.
    pub fn load_wallet_file(&mut self, wallet_filename: &str) -> WalletResult<bool> {
        let filename = if wallet_filename.is_empty() {
            self.wallet_filename.clone()
        } else {
            wallet_filename.to_string()
        };
        if filename.is_empty() || !Path::new(&filename).exists() {
            return Ok(false);
        }
        let mut wallet = load_wallet_data(&filename)?;
        if !wallet.chain_id.eq_ignore_ascii_case(&self.chain_id) {
            return Err(WalletError::ChainIdMismatch {
                wallet: wallet.chain_id,
                remote: self.chain_id.clone(),
            });
        }
        wallet.chain_id = self.chain_id.clone();

        // Refresh the cached account objects from the chain, 100 at a time.
        let account_ids = wallet.my_account_ids();
        for chunk in account_ids.chunks(100) {
            let accounts = self.remote.get_objects(chunk)?;
            if accounts.len() != chunk.len() {
                return Err(WalletError::Assert(
                    "server returned a different number of accounts than requested".to_string(),
                ));
            }
            for (old_id, account) in chunk.iter().zip(accounts) {
                match account {
                    Some(object) if !object.is_null() => {
                        let account = AccountObject::from_variant(&object)?;
                        if &account.id()? != old_id {
                            return Err(WalletError::Assert(
                                "server returned accounts in a different order".to_string(),
                            ));
                        }
                        wallet.update_account(account)?;
                    }
                    // The C++ logs the missing account and keeps going.
                    _ => {}
                }
            }
        }
        self.wallet = wallet;
        Ok(true)
    }

    /// `wallet_api_impl::save_wallet_file`: serialize, write to a temporary
    /// file, read it back, and rename.
    pub fn save_wallet_file(&mut self, wallet_filename: &str) -> WalletResult<()> {
        self.encrypt_keys()?;
        let filename = if wallet_filename.is_empty() {
            self.wallet_filename.clone()
        } else {
            wallet_filename.to_string()
        };
        if filename.is_empty() {
            return Err(WalletError::Assert(
                "no wallet filename has been set".to_string(),
            ));
        }
        let data = fc_io::json::to_pretty_string(&self.wallet.to_variant(MAX_DEPTH)?)?;
        let tmp_filename = format!("{filename}.tmp");
        write_private_file(&tmp_filename, data.as_bytes())?;
        let written = std::fs::read_to_string(&tmp_filename)?;
        if written != data {
            return Err(WalletError::Assert(format!(
                "tmp wallet file cannot be validated {tmp_filename}"
            )));
        }
        std::fs::rename(&tmp_filename, &filename)?;
        Ok(())
    }

    /// `wallet_api::get_public_key`: a base58 key or a labeled key.
    pub fn get_public_key(&self, label: &str) -> PublicKeyType {
        if let Ok(key) = PublicKeyType::from_base58(label) {
            return key;
        }
        for entry in &self.wallet.labeled_keys {
            if entry.label == label {
                if let Ok(key) = PublicKeyType::from_base58(&entry.key) {
                    return key;
                }
            }
        }
        PublicKeyType::default()
    }

    /// `wallet_api::get_key_label`.
    pub fn get_key_label(&self, key: &PublicKeyType) -> String {
        let text = key.to_base58();
        self.wallet
            .labeled_keys
            .iter()
            .find(|entry| entry.key == text)
            .map(|entry| entry.label.clone())
            .unwrap_or_default()
    }

    /// `wallet_api::set_key_label`: true when the label was set.
    pub fn set_key_label(&mut self, key: &PublicKeyType, label: &str) -> bool {
        let key_text = key.to_base58();
        if !self.wallet.labeled_keys.iter().any(|entry| entry.label == label)
            && !self.wallet.labeled_keys.iter().any(|entry| entry.key == key_text)
        {
            self.wallet.labeled_keys.push(crate::wallet_data::KeyLabel {
                label: label.to_string(),
                key: key_text,
            });
            self.wallet.labeled_keys.sort_by(|a, b| a.label.cmp(&b.label));
            return true;
        }
        let label_used = self.wallet.labeled_keys.iter().any(|entry| entry.label == label);
        if !label_used {
            if let Some(entry) = self
                .wallet
                .labeled_keys
                .iter_mut()
                .find(|entry| entry.key == key_text)
            {
                entry.label = label.to_string();
                self.wallet.labeled_keys.sort_by(|a, b| a.label.cmp(&b.label));
                return true;
            }
        }
        false
    }

    /// `wallet_api::get_blind_accounts`: every labeled key.
    pub fn get_blind_accounts(&self) -> BTreeMap<String, PublicKeyType> {
        let mut result = BTreeMap::new();
        for entry in &self.wallet.labeled_keys {
            if let Ok(key) = PublicKeyType::from_base58(&entry.key) {
                result.insert(entry.label.clone(), key);
            }
        }
        result
    }

    /// `wallet_api::get_my_blind_accounts`: labeled keys this wallet holds.
    pub fn get_my_blind_accounts(&self) -> WalletResult<BTreeMap<String, PublicKeyType>> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let mut result = BTreeMap::new();
        for entry in &self.wallet.labeled_keys {
            if let Ok(key) = PublicKeyType::from_base58(&entry.key) {
                if self.keys.contains_key(&key) {
                    result.insert(entry.label.clone(), key);
                }
            }
        }
        Ok(result)
    }

    /// `wallet_api::derive_private_key`, as the wallet's own WIF string.
    pub fn derive_private_key(&self, prefix_string: &str, sequence_number: u32) -> WalletResult<String> {
        let secret = derive_private_key(prefix_string, sequence_number as i32)?;
        Ok(private_key_to_wif(&secret))
    }

    /// `wallet_api::normalize_brain_key`.
    pub fn normalize_brain_key(&self, text: &str) -> String {
        normalize_brain_key(text)
    }

    /// `wallet_api::suggest_brain_key`.
    pub fn suggest_brain_key(&self) -> WalletResult<BrainKeyInfo> {
        suggest_brain_key()
    }

    /// `wallet_api::derive_owner_keys_from_brain_key`.
    pub fn derive_owner_keys_from_brain_key(
        &self,
        brain_key: &str,
        number_of_desired_keys: u32,
    ) -> WalletResult<Vec<BrainKeyInfo>> {
        derive_owner_keys_from_brain_key(brain_key, number_of_desired_keys)
    }

    /// The head block, from `get_dynamic_global_properties`.
    pub fn head_block(&self) -> WalletResult<HeadBlock> {
        let properties = self.remote.get_dynamic_global_properties()?;
        let object = properties.get_object()?;
        let number = object
            .index("head_block_number")?
            .as_uint64()? as u32;
        let id = object.index("head_block_id")?.as_string()?;
        let time_text = object.index("time")?.as_string()?;
        Ok(HeadBlock {
            number,
            id,
            time: parse_iso_time(&time_text)?,
        })
    }

    /// `signed_transaction::id` as hex.
    pub fn get_transaction_id(&self, tx: &SignedTransaction) -> WalletResult<String> {
        let id = tx
            .id()
            .map_err(|error| WalletError::Crypto(error.to_string()))?;
        Ok(id.to_hex())
    }

    /// `wallet_api::serialize_transaction`: the packed transaction as hex.
    pub fn serialize_transaction(&self, tx: &SignedTransaction) -> WalletResult<String> {
        let bytes = fc_io::raw::pack(tx)
            .map_err(|error| WalletError::Parse(error.to_string()))?;
        Ok(fc_crypto::hex::to_hex(&bytes))
    }

    fn sign_with_key(&self, tx: &mut SignedTransaction, key: &PublicKeyType) -> WalletResult<()> {
        let secret = self.get_private_key(key)?;
        self.sign_with_secret(tx, &secret)
    }

    /// `signed_transaction::sign(key, chain_id)` with a private key that need
    /// not be in the wallet, as `import_balance` uses the given WIF keys.
    pub fn sign_with_secret(
        &self,
        tx: &mut SignedTransaction,
        secret: &SecretKey,
    ) -> WalletResult<()> {
        let chain_id = self.chain_id_type()?;
        let digest = tx
            .sig_digest(&chain_id)
            .map_err(|error| WalletError::Crypto(error.to_string()))?;
        let signature = secret.sign_canonical(digest.as_bytes());
        tx.signatures.push(SignatureType(signature.to_bytes()));
        Ok(())
    }

    /// `wallet_api_impl::get_owned_required_keys`.
    pub fn get_owned_required_keys(
        &mut self,
        tx: &mut SignedTransaction,
        erase_existing_sigs: bool,
    ) -> WalletResult<BTreeSet<PublicKeyType>> {
        let potential = self.remote.get_potential_signatures(tx)?;
        let owned: Vec<PublicKeyType> = potential
            .into_iter()
            .filter(|key| self.keys.contains_key(key))
            .collect();
        if erase_existing_sigs {
            tx.signatures.clear();
        }
        let required = self.remote.get_required_signatures(tx, &owned)?;
        Ok(required.into_iter().collect())
    }

    /// Check that the transaction satisfies the authorities of every account
    /// it uses, as the chain's `verify_authority` does.
    fn check_authority(&self, tx: &SignedTransaction) -> WalletResult<()> {
        // Blind transfers are authorized by the `BlindInput::owner` authorities
        // against their spent commitments, not by a regular account authority.
        if tx
            .transaction
            .operations
            .iter()
            .any(|op| matches!(op, protocol::core::operations::Operation::BlindTransfer(_)))
        {
            return Ok(());
        }
        self.remote.verify_authority(tx)
    }

    /// `wallet_api_impl::add_transaction_signature`.
    pub fn add_transaction_signature(
        &mut self,
        mut tx: SignedTransaction,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let approving = self.get_owned_required_keys(&mut tx, false)?;
        if ((tx.transaction.ref_block_num == 0 && tx.transaction.ref_block_prefix == 0)
            || tx.transaction.expiration.sec_since_epoch() == 0)
            && tx.signatures.is_empty()
        {
            let head = self.head_block()?;
            let maximum = self.remote.get_maximum_time_until_expiration()?;
            tx.transaction.set_reference_block(
                &protocol::types::hash_types::BlockIdType::from_hex(&head.id)
                    .map_err(WalletError::from)?,
            );
            tx.transaction
                .set_expiration(protocol::ops::common::TimePointSec::new(
                    head.time.saturating_add(maximum),
                ));
        }
        for key in &approving {
            self.sign_with_key(&mut tx, key)?;
        }
        if broadcast {
            self.check_authority(&tx)?;
            self.remote
                .broadcast_transaction(&tx)
                .map_err(|error| WalletError::BroadcastFailed(format!(
                    "Caught exception while broadcasting tx: {error}"
                )))?;
        }
        Ok(tx)
    }

    /// `wallet_api_impl::sign_transaction`.
    pub fn sign_transaction(
        &mut self,
        tx: SignedTransaction,
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        self.sign_transaction2(tx, &[], broadcast)
    }

    /// `wallet_api_impl::sign_transaction2`: sign with owned and explicit
    /// keys, avoiding a duplicate transaction id by bumping the expiration.
    pub fn sign_transaction2(
        &mut self,
        mut tx: SignedTransaction,
        signing_keys: &[PublicKeyType],
        broadcast: bool,
    ) -> WalletResult<SignedTransaction> {
        let mut approving = self.get_owned_required_keys(&mut tx, true)?;
        for key in signing_keys {
            approving.insert(*key);
        }
        let head = self.head_block()?;
        tx.transaction.set_reference_block(
            &protocol::types::hash_types::BlockIdType::from_hex(&head.id)
                .map_err(WalletError::from)?,
        );

        // Forget transaction ids older than two minutes.
        let oldest = head.time.saturating_sub(120);
        self.recently_generated_transactions
            .retain(|(generation, _)| *generation >= oldest);

        let mut expiration_offset = 0u32;
        loop {
            tx.transaction
                .set_expiration(protocol::ops::common::TimePointSec::new(
                    head.time.saturating_add(30).saturating_add(expiration_offset),
                ));
            tx.clear_signatures();
            for key in &approving {
                self.sign_with_key(&mut tx, key)?;
            }
            let id = self.get_transaction_id(&tx)?;
            if !self
                .recently_generated_transactions
                .iter()
                .any(|(_, known)| known == &id)
            {
                self.recently_generated_transactions.push((head.time, id));
                break;
            }
            expiration_offset += 1;
        }

        if broadcast {
            self.check_authority(&tx)?;
            self.remote
                .broadcast_transaction(&tx)
                .map_err(|error| WalletError::BroadcastFailed(error.to_string()))?;
        }
        Ok(tx)
    }

    /// `wallet_api::get_transaction_signers`: the public keys recovered from
    /// the signatures.
    pub fn get_transaction_signers(
        &self,
        tx: &SignedTransaction,
    ) -> WalletResult<BTreeSet<PublicKeyType>> {
        let chain_id = self.chain_id_type()?;
        let digest = tx
            .sig_digest(&chain_id)
            .map_err(|error| WalletError::Crypto(error.to_string()))?;
        let mut result = BTreeSet::new();
        for signature in &tx.signatures {
            let compact = CompactSignature::from_bytes(&signature.0).ok_or_else(|| {
                WalletError::Crypto("invalid compact signature".to_string())
            })?;
            let public = compact.recover(digest.as_bytes()).ok_or_else(|| {
                WalletError::Crypto("cannot recover the signer's public key".to_string())
            })?;
            result.insert(PublicKeyType::new(PublicKeyData::new(public.to_compressed())));
        }
        Ok(result)
    }

    /// `wallet_api::broadcast_transaction`.
    pub fn broadcast_transaction(
        &self,
        tx: SignedTransaction,
    ) -> WalletResult<(String, SignedTransaction)> {
        let id = self.get_transaction_id(&tx)?;
        self.check_authority(&tx)?;
        self.remote.broadcast_transaction(&tx)?;
        Ok((id, tx))
    }

    /// `wallet_api::broadcast_transaction_synchronous`: the node's
    /// confirmation of a transaction included in a block.
    pub fn broadcast_transaction_synchronous(
        &self,
        tx: SignedTransaction,
    ) -> WalletResult<fc_base::variant::Variant> {
        let now = self.head_block()?.time;
        if tx.transaction.expiration.sec_since_epoch() <= now {
            return Err(WalletError::Assert(
                "tx_expired: transaction expired and was not included".to_string(),
            ));
        }
        self.check_authority(&tx)?;
        self.remote.broadcast_transaction_synchronous(&tx)
    }

    /// `wallet_api_impl::sign_memo`.
    pub fn sign_memo(&mut self, from: &str, to: &str, text: &str) -> WalletResult<MemoData> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let mut memo = MemoData::default();
        let from_key = self.resolve_memo_key(from)?;
        let to_key = self.resolve_memo_key(to)?;
        match self.get_private_key(&from_key) {
            Ok(secret) => memo::set_message(&mut memo, &secret, &to_key, text, 0)?,
            Err(_) => {
                let secret = self.get_private_key(&to_key)?;
                memo::set_message(&mut memo, &secret, &from_key, text, 0)?;
                std::mem::swap(&mut memo.from, &mut memo.to);
            }
        }
        Ok(memo)
    }

    /// A memo key from an account name, a base58 key or a label.
    fn resolve_memo_key(&self, name_or_key: &str) -> WalletResult<PublicKeyType> {
        if let Ok(account) = self.remote.get_account_object(name_or_key) {
            return account.memo_key();
        }
        if let Ok(key) = PublicKeyType::from_base58(name_or_key) {
            return Ok(key);
        }
        let key = self.get_public_key(name_or_key);
        if key == PublicKeyType::default() {
            return Err(WalletError::MissingKey(name_or_key.to_string()));
        }
        Ok(key)
    }

    /// `wallet_api_impl::read_memo`. Errors are logged in the C++ and yield
    /// the empty string; the same happens here.
    pub fn read_memo(&self, memo: &MemoData) -> WalletResult<String> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let to_key = op_key_to_wallet(&memo.to);
        let from_key = op_key_to_wallet(&memo.from);
        if let Some(wif) = self.keys.get(&to_key) {
            let secret = private_key_from_wif(wif)?;
            return Ok(memo::get_message(memo, &secret, &from_key).unwrap_or_default());
        }
        if let Some(wif) = self.keys.get(&from_key) {
            let secret = private_key_from_wif(wif)?;
            return Ok(memo::get_message(memo, &secret, &to_key).unwrap_or_default());
        }
        Ok(String::new())
    }

    /// `wallet_api_impl::sign_message`.
    pub fn sign_message(&mut self, signer: &str, message: &str) -> WalletResult<SignedMessage> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let account = self.remote.get_account_object(signer)?;
        let head = self.head_block()?;
        let memo_key = account.memo_key()?;
        let mut signed = SignedMessage {
            message: message.to_string(),
            meta: crate::wallet_data::SignedMessageMeta {
                account: account.name()?,
                memo_key: memo_key.to_base58(),
                block: head.number,
                time: format!("{}Z", crate::time::format_iso_time(head.time)),
            },
            signature: None,
        };
        let secret = self.get_private_key(&memo_key)?;
        let signature = secret.sign_canonical(&signed.digest());
        signed.signature = Some(fc_crypto::hex::to_hex(&signature.to_bytes()));
        Ok(signed)
    }

    /// `wallet_api_impl::verify_message`.
    pub fn verify_message(
        &self,
        message: &str,
        account: &str,
        block: i32,
        msg_time: &str,
        signature: &[u8; 65],
    ) -> WalletResult<bool> {
        let account_object = self.remote.get_account_object(account)?;
        let signed = SignedMessage {
            message: message.to_string(),
            meta: crate::wallet_data::SignedMessageMeta {
                account: account_object.name()?,
                memo_key: account_object.memo_key()?.to_base58(),
                block: block as u32,
                time: msg_time.to_string(),
            },
            signature: Some(fc_crypto::hex::to_hex(signature)),
        };
        self.verify_signed_message(&signed)
    }

    /// `wallet_api_impl::verify_signed_message`.
    pub fn verify_signed_message(&self, message: &SignedMessage) -> WalletResult<bool> {
        let signature_hex = match &message.signature {
            Some(signature) => signature.clone(),
            None => return Ok(false),
        };
        let account = self.remote.get_account_object(&message.meta.account)?;
        let digest = message.digest();
        let compact = compact_from_hex(&signature_hex)?;
        let signer = compact
            .recover(&digest)
            .ok_or_else(|| WalletError::Crypto("cannot recover the signer".to_string()))?;
        let signer = PublicKeyType::new(PublicKeyData::new(signer.to_compressed()));
        if message.meta.memo_key != signer.to_base58() {
            return Ok(false);
        }
        if account.memo_key()? != signer {
            return Err(WalletError::Assert(
                "Message was signed by contained key, but it doesn't belong to the contained account!"
                    .to_string(),
            ));
        }
        Ok(true)
    }

    /// `wallet_api_impl::verify_encapsulated_message`.
    pub fn verify_encapsulated_message(&self, message: &str) -> WalletResult<bool> {
        let begin = find(message, ENC_HEADER, 0)?;
        let meta = find(message, ENC_META, begin)?;
        if meta < begin + ENC_HEADER.len() + 1 {
            return Err(WalletError::Assert("Missing message!?".to_string()));
        }
        let sig = find(message, ENC_SIG, meta)?;
        if sig < meta + ENC_META.len() {
            return Err(WalletError::Assert("Missing metadata?!".to_string()));
        }
        let end = find(message, ENC_FOOTER, meta)?;
        if end < sig + ENC_SIG.len() + 1 {
            return Err(WalletError::Assert("Missing signature?!".to_string()));
        }
        let text = message[begin + ENC_HEADER.len()..meta - 1].to_string();
        let meta_text = &message[meta + ENC_META.len()..sig];
        let sig_text = &message[sig + ENC_SIG.len()..end - 1];
        let signed = SignedMessage {
            message: text,
            meta: crate::wallet_data::SignedMessageMeta {
                account: meta_extract(meta_text, "account")?,
                memo_key: meta_extract(meta_text, "memokey")?,
                block: meta_extract(meta_text, "block")?
                    .parse()
                    .map_err(|_| WalletError::Parse("invalid block number".to_string()))?,
                time: meta_extract(meta_text, "timestamp")?,
            },
            signature: Some(sig_text.to_string()),
        };
        self.verify_signed_message(&signed)
    }

    /// `wallet_api::import_accounts`: read an exported key file and import
    /// the keys of accounts whose on-chain keys match.
    pub fn import_accounts(
        &mut self,
        filename: &str,
        password: &str,
    ) -> WalletResult<BTreeMap<String, bool>> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        if !Path::new(filename).exists() {
            return Err(WalletError::Assert(format!("File not found: {filename}")));
        }
        let variant = fc_io::json::from_file(filename)?;
        let imported = ExportedKeys::from_variant(&variant, MAX_DEPTH)?;
        let password_hash = sha512(password.as_bytes());
        if sha512(&password_hash) != imported.password_checksum {
            return Err(WalletError::Assert("Invalid password".to_string()));
        }
        let mut result = BTreeMap::new();
        for item in &imported.account_keys {
            let proceed = match self.remote.get_account_object(&item.account_name) {
                Ok(account) => {
                    let owner = account.owner_keys()?;
                    let active = account.active_keys()?;
                    item.public_keys.iter().any(|key| {
                        let parsed = PublicKeyType::from_base58(key);
                        match parsed {
                            Ok(parsed) => owner.contains(&parsed) || active.contains(&parsed),
                            Err(_) => false,
                        }
                    })
                }
                Err(_) => false,
            };
            result.insert(item.account_name.clone(), proceed);
            if proceed {
                for encrypted in &item.encrypted_private_keys {
                    let plain = crate::keys::aes_decrypt(&password_hash, encrypted)?;
                    if plain.len() < 32 {
                        return Err(WalletError::Crypto(
                            "exported private key is truncated".to_string(),
                        ));
                    }
                    let mut secret = [0u8; 32];
                    secret.copy_from_slice(&plain[..32]);
                    let wif = util_misc::key_conversion::key_to_wif(&secret);
                    self.import_key_and_save(&item.account_name, &wif)?;
                }
            }
        }
        Ok(result)
    }

    /// `wallet_api::import_account_keys`: import one account's keys from an
    /// exported key file, rebinding them to a local account.
    pub fn import_account_keys(
        &mut self,
        filename: &str,
        password: &str,
        src_account_name: &str,
        dest_account_name: &str,
    ) -> WalletResult<bool> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        if !Path::new(filename).exists() {
            return Err(WalletError::Assert(format!("File not found: {filename}")));
        }
        let is_my_account = self
            .list_my_accounts()
            .iter()
            .any(|account| account.name().map(|name| name == dest_account_name).unwrap_or(false));
        if !is_my_account {
            return Err(WalletError::Assert(format!(
                "no local account named {dest_account_name}"
            )));
        }
        let variant = fc_io::json::from_file(filename)?;
        let imported = ExportedKeys::from_variant(&variant, MAX_DEPTH)?;
        let password_hash = sha512(password.as_bytes());
        if sha512(&password_hash) != imported.password_checksum {
            return Err(WalletError::Assert("Invalid password".to_string()));
        }
        let mut found_account = false;
        for item in &imported.account_keys {
            if item.account_name != src_account_name {
                continue;
            }
            found_account = true;
            for encrypted in &item.encrypted_private_keys {
                let plain = crate::keys::aes_decrypt(&password_hash, encrypted)?;
                if plain.len() < 32 {
                    return Err(WalletError::Crypto(
                        "exported private key is truncated".to_string(),
                    ));
                }
                let mut secret = [0u8; 32];
                secret.copy_from_slice(&plain[..32]);
                let wif = util_misc::key_conversion::key_to_wif(&secret);
                self.import_key_and_save(dest_account_name, &wif)?;
            }
            return Ok(true);
        }
        self.save_wallet_file("")?;
        if !found_account {
            return Err(WalletError::Assert(format!(
                "no account named {src_account_name} in {filename}"
            )));
        }
        Ok(false)
    }

    /// Run [`WalletApi::resync`] if a block-applied callback fired since the
    /// last call. Returns whether a resync ran.
    ///
    /// The C++ starts an async `resync` directly from the block callback;
    /// here the callback only sets a flag because the remote is owned by
    /// `WalletApi` on one thread. CLI and RPC drivers call this between
    /// requests.
    pub fn poll_block_applied(&mut self) -> WalletResult<bool> {
        if self.block_applied_pending.replace(false) {
            self.resync()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// `wallet_api_impl::resync`: claim pending account and witness
    /// registrations that are now on chain.
    pub fn resync(&mut self) -> WalletResult<()> {
        let pending: Vec<String> = self
            .wallet
            .pending_account_registrations
            .keys()
            .cloned()
            .collect();
        if !pending.is_empty() {
            let objects = self.remote.lookup_account_names(&pending)?;
            for object in objects.into_iter().flatten() {
                if object.is_null() {
                    continue;
                }
                let account = AccountObject::from_variant(&object)?;
                self.claim_registered_account(&account)?;
            }
        }
        let pending_witnesses: Vec<String> = self
            .wallet
            .pending_witness_registrations
            .keys()
            .cloned()
            .collect();
        if !pending_witnesses.is_empty() {
            let objects = self.remote.lookup_account_names(&pending_witnesses)?;
            for object in objects.into_iter().flatten() {
                if object.is_null() {
                    continue;
                }
                let account = AccountObject::from_variant(&object)?;
                self.claim_registered_witness(&account.name()?)?;
            }
        }
        Ok(())
    }

    /// Claim the keys of a registered account.
    pub fn claim_registered_account(&mut self, account: &AccountObject) -> WalletResult<()> {
        let name = account.name()?;
        let keys = self
            .wallet
            .pending_account_registrations
            .get(&name)
            .cloned()
            .ok_or_else(|| WalletError::Assert(format!("No pending registration for {name}")))?;
        for wif in keys {
            self.import_key(&name, &wif)?;
        }
        self.wallet.pending_account_registrations.remove(&name);
        Ok(())
    }

    /// Claim the key of a registered witness.
    pub fn claim_registered_witness(&mut self, witness_name: &str) -> WalletResult<()> {
        let wif = self
            .wallet
            .pending_witness_registrations
            .get(witness_name)
            .cloned()
            .ok_or_else(|| {
                WalletError::Assert(format!("No pending registration for {witness_name}"))
            })?;
        self.import_key(witness_name, &wif)?;
        self.wallet.pending_witness_registrations.remove(witness_name);
        Ok(())
    }

    /// `wallet_api_impl::quit`: the CLI catches the cancellation and exits.
    pub fn quit(&self) -> WalletResult<()> {
        Err(WalletError::Canceled)
    }

    /// The current fees, from the chain.
    pub fn current_fees(&self) -> WalletResult<FeeSchedule> {
        self.remote.get_current_fees()
    }

    /// Read the JSON of a signed message returned by `sign_message`.
    pub fn signed_message_from_variant(value: &Variant) -> WalletResult<SignedMessage> {
        Ok(SignedMessage::from_variant(value, MAX_DEPTH)?)
    }
}

/// Write a file only readable by the owner, `umask(S_IRWXG | S_IRWXO)`.
pub fn write_private_file(path: &str, contents: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        use std::io::Write;
        file.write_all(contents)?;
        file.flush()?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, contents)
    }
}

fn op_key_to_wallet(key: &protocol::ops::common::PublicKey) -> PublicKeyType {
    PublicKeyType::new(PublicKeyData::new(key.key_data))
}

fn compact_from_hex(text: &str) -> WalletResult<CompactSignature> {
    let bytes = hex_to_bytes(text)?;
    if bytes.len() != 65 {
        return Err(WalletError::Crypto(format!(
            "a compact signature is 65 bytes, got {}",
            bytes.len()
        )));
    }
    let mut array = [0u8; 65];
    array.copy_from_slice(&bytes);
    CompactSignature::from_bytes(&array)
        .ok_or_else(|| WalletError::Crypto("invalid compact signature header".to_string()))
}

/// Decode a hex string into bytes.
pub fn hex_to_bytes(text: &str) -> WalletResult<Vec<u8>> {
    if text.len() % 2 != 0 {
        return Err(WalletError::Parse("odd-length hex string".to_string()));
    }
    let mut out = vec![0u8; text.len() / 2];
    let written = fc_crypto::hex::from_hex(text.as_bytes(), &mut out)?;
    out.truncate(written);
    Ok(out)
}

/// `string.find(needle)` with the C++ assert that it is present.
fn find(haystack: &str, needle: &str, from: usize) -> WalletResult<usize> {
    haystack
        .get(from..)
        .and_then(|rest| rest.find(needle).map(|position| position + from))
        .ok_or_else(|| {
            WalletError::Assert(format!(
                "{} line not found!",
                needle.trim().trim_start_matches("-----BEGIN ").trim_end_matches("-----")
            ))
        })
}

/// `meta_extract`: the value of a `key=value` line.
pub fn meta_extract(meta: &str, key: &str) -> WalletResult<String> {
    if meta.len() <= key.len() {
        return Err(WalletError::Assert(format!("Key '{key}' not found!")));
    }
    let start = if meta.starts_with(key) && meta.as_bytes().get(key.len()) == Some(&b'=') {
        0
    } else {
        meta.find(&format!("\n{key}="))
            .map(|position| position + 1)
            .ok_or_else(|| WalletError::Assert(format!("Key '{key}' not found!")))?
    };
    let start = start + key.len() + 1;
    if start > meta.len() {
        return Err(WalletError::Assert(format!("Key '{key}' not found!")));
    }
    let end = meta[start..]
        .find('\n')
        .map(|position| position + start)
        .unwrap_or(meta.len());
    Ok(meta[start..end].to_string())
}

/// The `sign_message` meta block of an encapsulated message.
pub fn encapsulate_message(message: &SignedMessage) -> String {
    format!(
        "{ENC_HEADER}{}\n{ENC_META}account={}\nmemokey={}\nblock={}\ntimestamp={}\n{ENC_SIG}{}\n{ENC_FOOTER}",
        message.message,
        message.meta.account,
        message.meta.memo_key,
        message.meta.block,
        message.meta.time,
        message.signature.clone().unwrap_or_default()
    )
}

/// The current time, exposed for the CLI.
pub fn now() -> u32 {
    now_seconds()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::FixtureNode;
    use crate::keys::{derive_private_key, public_key_from_secret};

    fn temp_dir(tag: &str) -> std::path::PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "wallet-api-{tag}-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    fn fixture() -> (FixtureNode, PublicKeyType, String) {
        let secret = derive_private_key("ALICE BRAIN", 0).unwrap();
        let public = public_key_from_secret(&secret);
        let wif = private_key_to_wif(&secret);
        let node = FixtureNode::new()
            .with_account("1.2.17", "alice", &[public])
            .with_asset("1.3.0", "BTS", 5, "1.2.17");
        (node, public, wif)
    }

    #[test]
    fn wallet_file_save_and_load_round_trip() {
        let directory = temp_dir("save-load");
        let wallet_path = directory.join("roundtrip.wallet");
        let wallet_text = wallet_path.to_string_lossy().to_string();
        let (node, public, wif) = fixture();

        let mut wallet = WalletApi::new(WalletData::default(), node.clone()).unwrap();
        wallet.set_wallet_filename(&wallet_text);
        wallet.set_password("password").unwrap();
        wallet.unlock("password").unwrap();
        wallet.import_key("alice", &wif).unwrap();
        wallet.save_wallet_file("").unwrap();

        // The file is JSON with the C++ field names and encrypted keys.
        let text = std::fs::read_to_string(&wallet_path).unwrap();
        assert!(text.contains("\"cipher_keys\""));
        assert!(text.contains("\"chain_id\""));
        let saved = load_wallet_data(&wallet_path).unwrap();
        assert!(!saved.cipher_keys.is_empty());
        assert_eq!(saved.my_accounts.len(), 1);
        assert_eq!(saved.my_accounts[0].name().unwrap(), "alice");

        // A fresh wallet loads it, starts locked, and unlocks to the key.
        let mut restored = WalletApi::new(WalletData::default(), node).unwrap();
        restored.set_wallet_filename(&wallet_text);
        assert!(restored.load_wallet_file("").unwrap());
        assert!(restored.is_locked());
        assert!(restored.keys.is_empty());
        restored.unlock("password").unwrap();
        assert_eq!(restored.keys.len(), 1);
        assert!(restored.keys.contains_key(&public));

        // Locking and a wrong password.
        restored.lock().unwrap();
        assert!(restored.is_locked());
        assert!(restored.unlock("wrong").is_err());
        assert!(restored.unlock("").is_err());

        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn loading_a_missing_file_is_false_and_a_mismatched_chain_id_fails() {
        let directory = temp_dir("load-errors");
        let wallet_path = directory.join("other.wallet");
        let (node, _, _) = fixture();
        let mut wallet = WalletApi::new(WalletData::default(), node.clone()).unwrap();
        wallet.set_wallet_filename(&wallet_path.to_string_lossy());
        assert!(!wallet.load_wallet_file("").unwrap());

        let mut data = WalletData::default();
        data.chain_id = "00".repeat(32);
        save_wallet_data(&wallet_path, &data).unwrap();
        assert!(matches!(
            wallet.load_wallet_file(""),
            Err(WalletError::ChainIdMismatch { .. })
        ));
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn block_applied_callback_marks_the_wallet_for_resync() {
        let secret = derive_private_key("BOB BRAIN", 0).unwrap();
        let public = public_key_from_secret(&secret);
        let wif = private_key_to_wif(&secret);
        let node = FixtureNode::new().with_account("1.2.18", "bob", &[public]);
        let mut data = WalletData::default();
        data.pending_account_registrations
            .insert("bob".to_string(), vec![wif.clone()]);
        let mut wallet = WalletApi::new(data, node.clone()).unwrap();
        wallet.set_password("pw").unwrap();
        wallet.unlock("pw").unwrap();
        assert_eq!(node.block_applied_callbacks.borrow().len(), 1);
        assert!(!wallet.poll_block_applied().unwrap());
        node.trigger_block_applied(&Variant::string("0000000000000001"));
        assert!(wallet.poll_block_applied().unwrap());
        assert!(wallet
            .wallet
            .pending_account_registrations
            .get("bob")
            .is_none());
        assert!(wallet.keys.contains_key(&public));
        // The notification is one-shot.
        assert!(!wallet.poll_block_applied().unwrap());
    }

    #[test]
    fn copy_wallet_file_never_overwrites() {
        let directory = temp_dir("copy");
        let wallet_path = directory.join("wallet.json");
        let (node, _, _) = fixture();
        let mut wallet = WalletApi::new(WalletData::default(), node).unwrap();
        wallet.set_wallet_filename(&wallet_path.to_string_lossy());
        wallet.set_password("pw").unwrap();
        wallet.save_wallet_file("").unwrap();

        let destination = directory.join("backup").to_string_lossy().to_string();
        assert!(wallet.copy_wallet_file(&destination).unwrap());
        assert!(wallet.copy_wallet_file(&destination).unwrap());
        assert!(Path::new(&format!("{destination}.wallet")).exists());
        assert!(Path::new(&format!("{destination}-1.wallet")).exists());
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn import_key_accepts_known_and_unknown_keys() {
        let (node, public, wif) = fixture();
        let other = derive_private_key("BOB BRAIN", 0).unwrap();
        let mut wallet = WalletApi::new(WalletData::default(), node).unwrap();
        wallet.set_password("pw").unwrap();
        wallet.unlock("pw").unwrap();
        assert!(wallet.import_key("alice", &wif).unwrap());
        assert!(!wallet
            .import_key("alice", &private_key_to_wif(&other))
            .unwrap());
        assert_eq!(wallet.keys.len(), 2);
        assert!(wallet.keys.contains_key(&public));
        assert!(matches!(
            wallet.import_key("nobody", &wif),
            Err(WalletError::AccountNotFound(_))
        ));
        assert!(matches!(
            wallet.import_key("alice", "not a wif"),
            Err(WalletError::InvalidPrivateKey)
        ));
    }

    #[test]
    fn memo_and_message_signing_round_trip() {
        let (node, _, wif) = fixture();
        let mut wallet = WalletApi::new(WalletData::default(), node).unwrap();
        wallet.set_password("pw").unwrap();
        wallet.unlock("pw").unwrap();
        wallet.import_key("alice", &wif).unwrap();

        let memo = wallet.sign_memo("alice", "alice", "hello").unwrap();
        assert_eq!(wallet.read_memo(&memo).unwrap(), "hello");

        let message = wallet.sign_message("alice", "signed text").unwrap();
        assert!(wallet.verify_signed_message(&message).unwrap());
        let mut tampered = message.clone();
        tampered.message = "other text".into();
        assert!(!wallet.verify_signed_message(&tampered).unwrap());

        let encapsulated = encapsulate_message(&message);
        assert!(wallet.verify_encapsulated_message(&encapsulated).unwrap());
        assert!(wallet
            .verify_encapsulated_message("-----BEGIN BITSHARES SIGNED MESSAGE-----\n")
            .is_err());
    }

    #[test]
    fn meta_extract_reads_key_value_lines() {
        let meta = "account=alice\nmemokey=BTS\nblock=4\ntimestamp=now";
        assert_eq!(meta_extract(meta, "account").unwrap(), "alice");
        assert_eq!(meta_extract(meta, "block").unwrap(), "4");
        assert!(meta_extract(meta, "missing").is_err());
    }
}
