//! Blind (confidential) transfer wallet APIs, ported from
//! `libraries/wallet/wallet.cpp` and `libraries/wallet/wallet_transfer.cpp`.
//!
//! Blind accounts are labeled keys whose WIF is held by the wallet; blinded
//! balances are Pedersen commitments with Bulletproof range proofs from
//! `platform-crypto`.

use std::collections::BTreeMap;

use fc_base::variant::{FromVariant, ToVariant, Variant};
use fc_base::variant_object::MutableVariantObject;
use platform_crypto::ecc::{PrivateKey, PublicKey};
use platform_crypto::{pedersen, rangeproof};
use protocol::asset::asset::Asset;
use protocol::auth::authority::Authority;
use protocol::auth::compat::{Hash256, PublicKey as OpPublicKey, WeightType};
use protocol::auth::confidential::{
    BlindInput, BlindOutput, Commitment, TransferFromBlindOperation, TransferToBlindOperation,
    BlindTransferOperation,
};
use protocol::core::operations::Operation;
use protocol::types::ids::AccountId;
use protocol::types::public_key::PublicKeyType;

use crate::error::{WalletError, WalletResult};
use crate::keys::{
    normalize_brain_key, private_key_from_wif, private_key_to_wif, public_key_from_secret, sha256,
    sha512,
};
use crate::objects::MAX_DEPTH;
use crate::remote::RemoteNode;
use crate::wallet::WalletApi;

fn to_op_public_key(key: &PublicKeyType) -> OpPublicKey {
    OpPublicKey::new(key.key_data.0)
}

fn from_hex(text: &str) -> WalletResult<[u8; 32]> {
    let mut bytes = [0u8; 32];
    let n = fc_crypto::hex::from_hex(text.as_bytes(), &mut bytes)
        .map_err(|error| WalletError::Parse(format!("{error:?}")))?;
    if n != 32 {
        return Err(WalletError::Parse(format!("expected 32 bytes, got {n}")));
    }
    Ok(bytes)
}

fn from_hex_33(text: &str) -> WalletResult<[u8; 33]> {
    let mut bytes = [0u8; 33];
    let n = fc_crypto::hex::from_hex(text.as_bytes(), &mut bytes)
        .map_err(|error| WalletError::Parse(format!("{error:?}")))?;
    if n != 33 {
        return Err(WalletError::Parse(format!("expected 33 bytes, got {n}")));
    }
    Ok(bytes)
}

/// Build one blind output and its wallet receipt from a one-time ECDH key.
fn build_output(
    chain_id: &str,
    from: &str,
    label: &str,
    to_key: &PublicKeyType,
    amount: &Asset,
    extra_outputs: bool,
    seed: &[u8],
) -> WalletResult<(BlindOutput, Variant, [u8; 32])> {
    let one_time_seed = sha512(&[chain_id.as_bytes(), label.as_bytes(), seed].concat());
    let one_time = PrivateKey::from_bytes(&sha256(&one_time_seed))
        .ok_or_else(|| WalletError::Crypto("invalid one-time key".to_string()))?;
    let to_pub = PublicKey::from_compressed(&to_key.key_data.0)
        .ok_or_else(|| WalletError::Crypto("invalid blind key".to_string()))?;
    let shared = one_time.get_shared_secret(&to_pub);
    let child = sha256(&shared);
    let nonce = sha256(&one_time.get_secret());
    let blind_factor = sha256(&child);
    let value = amount.amount.get() as u64;
    let commitment = pedersen::commit(&blind_factor, value)
        .ok_or_else(|| WalletError::Crypto("invalid Pedersen commitment".to_string()))?;
    let range_proof = if extra_outputs {
        rangeproof::sign(0, &commitment, &blind_factor, &nonce, 0, 49, value)
            .ok_or_else(|| WalletError::Crypto("range proof failed".to_string()))?
    } else {
        Vec::new()
    };
    let child_pub = to_pub
        .child(&child)
        .ok_or_else(|| WalletError::Crypto("child key derivation failed".to_string()))?;
    let mut owner = Authority::with_threshold(1);
    owner.key_auths.insert(
        to_op_public_key(&PublicKeyType::new(
            fc_crypto::ecc::PublicKeyData::new(child_pub.serialize()),
        )),
        WeightType::from(1u16),
    );
    let mut receipt = MutableVariantObject::new();
    receipt.set("to", Variant::string(&to_key.to_base58()));
    receipt.set("label", Variant::string(label));
    receipt.set("from", Variant::string(from));
    receipt.set("amount", amount.to_variant(MAX_DEPTH)?);
    receipt.set("commitment", Variant::string(&fc_crypto::hex::to_hex(&commitment)));
    receipt.set("blinding_factor", Variant::string(&fc_crypto::hex::to_hex(&blind_factor)));
    receipt.set("one_time_key", Variant::string(&fc_crypto::hex::to_hex(&one_time.get_public_key().serialize())));
    receipt.set("child", Variant::string(&fc_crypto::hex::to_hex(&child)));
    receipt.set("check", Variant::uint64(shared[0] as u64));
    receipt.set("used", Variant::Bool(false));
    Ok((
        BlindOutput {
            commitment: Commitment::new(commitment),
            range_proof,
            owner,
            stealth_memo: None,
        },
        receipt.as_variant(),
        blind_factor,
    ))
}

impl<R: RemoteNode> WalletApi<R> {
    /// `wallet_api::create_blind_account`: derive a labeled blind key from a
    /// brain key and import its WIF into the wallet.
    pub fn create_blind_account(
        &mut self,
        label: &str,
        brain_key: &str,
    ) -> WalletResult<PublicKeyType> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        if self.get_blind_accounts().contains_key(label) {
            return Err(WalletError::Assert("Key with label already exists".to_string()));
        }
        let normalized = normalize_brain_key(brain_key);
        let secret_bytes = sha256(normalized.as_bytes());
        let secret = PrivateKey::from_bytes(&secret_bytes)
            .ok_or_else(|| WalletError::Crypto("invalid blind secret".to_string()))?;
        let pub_key = public_key_from_secret(&secret.to_secret_key());
        if !self.set_key_label(&pub_key, label) {
            return Err(WalletError::Assert("Key with label already exists".to_string()));
        }
        self.keys.insert(pub_key, private_key_to_wif(&secret.to_secret_key()));
        self.save_wallet_file("")?;
        Ok(pub_key)
    }

    /// `wallet_api::transfer_to_blind`: move clear balances into Pedersen
    /// commitments owned by labeled blind keys.
    pub fn transfer_to_blind(
        &mut self,
        from: &str,
        asset_symbol: &str,
        to_amounts: &[(String, String)],
        broadcast: bool,
    ) -> WalletResult<Variant> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let asset = self.remote.get_asset_object(asset_symbol)?;
        let account = self.remote.get_account_object(from)?;
        let asset_id = protocol::types::ids::AssetId::parse(&asset.id()?).unwrap_or_default();
        let mut outputs = Vec::new();
        let mut confirmations = Vec::new();
        let mut blind_factors = Vec::new();
        let mut total = 0i64;

        for (label, amount_text) in to_amounts {
            let to_key = self.get_public_key(label);
            let amount = Asset::new(asset.amount_from_string(amount_text)?.amount.get(), asset_id);
            total += amount.amount.get();
            let (output, receipt, blind) = build_output(
                &self.chain_id,
                &account.name().unwrap_or_else(|_| from.to_string()),
                label,
                &to_key,
                &amount,
                to_amounts.len() > 1,
                amount_text.as_bytes(),
            )?;
            outputs.push(output);
            blind_factors.push(blind);
            self.wallet.blind_receipts.push(receipt.clone());
            confirmations.push(receipt);
        }

        let sum = pedersen::blind_sum(&blind_factors, blind_factors.len() as u32)
            .ok_or_else(|| WalletError::Crypto("blind sum failed".to_string()))?;
        let op = TransferToBlindOperation {
            from: self.account_id(&account.id()?)?,
            amount: protocol::auth::compat::Asset::new(total, asset_id),
            blinding_factor: Hash256(sum),
            outputs,
            ..Default::default()
        };
        self.do_operation(Operation::TransferToBlind(op), broadcast)?;
        self.save_wallet_file("")?;

        let mut confirmation = MutableVariantObject::new();
        confirmation.set("outputs", Variant::array(confirmations));
        Ok(confirmation.as_variant())
    }

    /// `wallet_api::transfer_from_blind`: convert blinded balances to a
    /// public account balance.
    pub fn transfer_from_blind(
        &mut self,
        from_blind_account_key_or_label: &str,
        to_account_name_or_id: &str,
        amount_in: &str,
        asset_symbol: &str,
        broadcast: bool,
    ) -> WalletResult<Variant> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let asset = self.remote.get_asset_object(asset_symbol)?;
        let asset_id = protocol::types::ids::AssetId::parse(&asset.id()?)
            .map_err(|error| WalletError::Parse(error.to_string()))?;
        let amount = asset.amount_from_string(amount_in)?;
        if amount.amount.get() <= 0 {
            return Err(WalletError::Assert("amount must be positive".to_string()));
        }
        let to_account = self.remote.get_account_object(to_account_name_or_id)?;
        let from_key = self.get_public_key(from_blind_account_key_or_label);
        let from_secret = self.get_private_key(&from_key)?;
        let from_priv = PrivateKey::from_secret_key(from_secret);
        let fees = self.remote.get_current_fees()?;

        // The fee of the public transfer-from-blind operation.
        let probe = TransferFromBlindOperation {
            amount: protocol::auth::compat::Asset::new(amount.amount.get(), asset_id),
            ..TransferFromBlindOperation::default()
        };
        let fee_raw = fees.fee(&Operation::TransferFromBlind(probe));
        let fee = Asset::new(fee_raw.amount.get(), asset_id);

        // Collect the unspent receipts of this blind account for the asset.
        struct Candidate {
            index: usize,
            commitment: Commitment,
            blind: [u8; 32],
            amount: i64,
            owner: Authority,
        }
        let mut candidates = Vec::new();
        for (index, receipt) in self.wallet.blind_receipts.iter().enumerate() {
            let Ok(obj) = receipt.get_object() else { continue };
            if obj.get("to").and_then(|v| v.as_string().ok()).as_deref() != Some(&from_key.to_base58())
                || obj.get("used").and_then(|v| v.as_bool().ok()).unwrap_or(false)
            {
                continue;
            }
            let receipt_amount = match obj.get("amount") {
                Some(value) => Asset::from_variant(value, MAX_DEPTH)?,
                None => continue,
            };
            if receipt_amount.asset_id != asset_id {
                continue;
            }
            let commitment_hex = obj.get("commitment").and_then(|v| v.as_string().ok()).unwrap_or_default();
            let blind_hex = obj.get("blinding_factor").and_then(|v| v.as_string().ok()).unwrap_or_default();
            let Ok(commitment) = from_hex_33(&commitment_hex) else { continue };
            let Ok(blind) = from_hex(&blind_hex) else { continue };
            let child = obj.get("child").and_then(|v| v.as_string().ok()).unwrap_or_default();
            let owner_pub = from_hex(&child)
                .ok()
                .and_then(|child| from_priv.get_public_key().child(&child))
                .map(|pk| PublicKeyType::new(fc_crypto::ecc::PublicKeyData::new(pk.serialize())))
                .unwrap_or(from_key);
            let mut owner = Authority::with_threshold(1);
            owner.key_auths.insert(to_op_public_key(&owner_pub), WeightType::from(1u16));
            candidates.push(Candidate {
                index,
                commitment: Commitment::new(commitment),
                blind,
                amount: receipt_amount.amount.get(),
                owner,
            });
        }

        // Pick enough inputs to cover the public amount plus both operations'
        // fees. A receipt missing from the chain is marked used and skipped.
        let mut inputs: Vec<(Candidate, BlindInput)> = Vec::new();
        let mut input_amount_total = 0i64;
        let mut input_blinds: Vec<[u8; 32]> = Vec::new();
        let mut spent_indices: Vec<usize> = Vec::new();
        // A blind transfer with two outputs charges the base plus one output.
        let bt_probe = BlindTransferOperation {
            outputs: vec![BlindOutput::default(), BlindOutput::default()],
            ..BlindTransferOperation::default()
        };
        let bt_fee_raw = fees.fee(&Operation::BlindTransfer(bt_probe));
        let bt_fee = Asset::new(bt_fee_raw.amount.get(), asset_id);
        let required = amount
            .amount
            .get()
            .checked_add(fee.amount.get())
            .and_then(|v| v.checked_add(bt_fee.amount.get()))
            .ok_or_else(|| WalletError::Assert("amount overflow".to_string()))?;
        for candidate in candidates {
            let commitment_hex = fc_crypto::hex::to_hex(&candidate.commitment.0);
            let unspent = self.remote.get_blinded_balances(&[commitment_hex])?;
            if unspent.is_empty() {
                // Missing on chain: remember to mark it used below.
                spent_indices.push(candidate.index);
                let mut mutable = MutableVariantObject::from_variant(
                    &self.wallet.blind_receipts[candidate.index],
                    MAX_DEPTH,
                )?;
                mutable.set("used", Variant::Bool(true));
                self.wallet.blind_receipts[candidate.index] = mutable.as_variant();
                continue;
            }
            let input = BlindInput {
                commitment: candidate.commitment,
                owner: candidate.owner.clone(),
            };
            input_amount_total += candidate.amount;
            input_blinds.push(candidate.blind);
            inputs.push((candidate, input));
            if input_amount_total >= required {
                break;
            }
        }
        if inputs.is_empty() || input_amount_total < required {
            return Err(WalletError::Assert(format!(
                "Insufficient Balance: available {} amount {} fee {}",
                input_amount_total,
                amount.amount.get(),
                fee.amount.get()
            )));
        }

        let input_blind_sum = pedersen::blind_sum(&input_blinds, input_blinds.len() as u32)
            .ok_or_else(|| WalletError::Crypto("input blind sum failed".to_string()))?;
        let change = input_amount_total - amount.amount.get() - fee.amount.get() - bt_fee.amount.get();

        let mut outputs: Vec<BlindOutput> = Vec::new();
        let mut change_receipt: Option<Variant> = None;
        let mut change_blind = [0u8; 32];
        if change > 0 {
            let change_asset = Asset::new(change, asset_id);
            let (output, receipt, blind) = build_output(
                &self.chain_id,
                from_blind_account_key_or_label,
                from_blind_account_key_or_label,
                &from_key,
                &change_asset,
                true,
                format!("from-blind-change:{}", self.wallet.blind_receipts.len()).as_bytes(),
            )?;
            change_blind = blind;
            outputs.push(output);
            change_receipt = Some(receipt);
        }

        let to_blind = if change > 0 {
            pedersen::blind_sum(&[input_blind_sum, change_blind], 1)
                .ok_or_else(|| WalletError::Crypto("to blind sum failed".to_string()))?
        } else {
            input_blind_sum
        };
        let value_out = amount.amount.get() + fee.amount.get();
        let to_commitment = pedersen::commit(&to_blind, value_out as u64)
            .ok_or_else(|| WalletError::Crypto("commitment failed".to_string()))?;
        let range_proof = if !outputs.is_empty() {
            let nonce = sha256(&to_blind);
            rangeproof::sign(0, &to_commitment, &to_blind, &nonce, 0, 49, value_out as u64)
                .ok_or_else(|| WalletError::Crypto("range proof failed".to_string()))?
        } else {
            Vec::new()
        };
        outputs.push(BlindOutput {
            commitment: Commitment::new(to_commitment),
            range_proof,
            owner: Authority::default(),
            stealth_memo: None,
        });
        outputs.sort_by(|a, b| a.commitment.cmp(&b.commitment));

        let mut sorted_inputs: Vec<BlindInput> = inputs.iter().map(|(_, input)| input.clone()).collect();
        sorted_inputs.sort_by(|a, b| a.commitment.cmp(&b.commitment));

        let blind_transfer = BlindTransferOperation {
            fee: protocol::auth::compat::Asset::new(bt_fee.amount.get(), asset_id),
            inputs: sorted_inputs,
            outputs,
        };
        let from_blind = TransferFromBlindOperation {
            fee: protocol::auth::compat::Asset::new(fee.amount.get(), asset_id),
            amount: protocol::auth::compat::Asset::new(amount.amount.get(), asset_id),
            to: AccountId::parse(&to_account.id()?)
                .map_err(|error| WalletError::Parse(error.to_string()))?,
            blinding_factor: Hash256(to_blind),
            inputs: vec![BlindInput {
                commitment: Commitment::new(to_commitment),
                owner: Authority::default(),
            }],
        };
        let mut tx = protocol::core::transaction::SignedTransaction::default();
        tx.transaction
            .operations
            .push(Operation::BlindTransfer(blind_transfer));
        tx.transaction
            .operations
            .push(Operation::TransferFromBlind(from_blind));
        tx.validate()
            .map_err(|error| WalletError::Assert(error.to_string()))?;
        let signed = self.sign_transaction(tx, broadcast)?;

        for (candidate, _) in &inputs {
            let mut mutable = MutableVariantObject::from_variant(
                &self.wallet.blind_receipts[candidate.index],
                MAX_DEPTH,
            )?;
            mutable.set("used", Variant::Bool(true));
            self.wallet.blind_receipts[candidate.index] = mutable.as_variant();
        }
        if let Some(receipt) = &change_receipt {
            self.wallet.blind_receipts.push(receipt.clone());
        }
        self.save_wallet_file("")?;

        let mut confirmation = MutableVariantObject::new();
        confirmation.set("trx", signed.to_variant(MAX_DEPTH)?);
        let mut output_list = Vec::new();
        if let Some(receipt) = change_receipt {
            output_list.push(receipt);
        }
        confirmation.set("outputs", Variant::array(output_list));
        Ok(confirmation.as_variant())
    }

    /// `wallet_api::blind_transfer`: spend unspent commitments into new blind
    /// outputs, preserving the Pedersen commitment tally and range proofs.
    pub fn blind_transfer(
        &mut self,
        from_key_or_label: &str,
        to_amounts: &[(String, String)],
        broadcast: bool,
    ) -> WalletResult<Variant> {
        let (_tx, _outputs) = self.blind_transfer_inner(from_key_or_label, to_amounts, broadcast)?;
        let mut confirmation = MutableVariantObject::new();
        confirmation.set("outputs", Variant::array(self.wallet.blind_receipts.clone()));
        Ok(confirmation.as_variant())
    }

    fn blind_transfer_inner(
        &mut self,
        from_key_or_label: &str,
        to_amounts: &[(String, String)],
        broadcast: bool,
    ) -> WalletResult<(protocol::core::transaction::SignedTransaction, Vec<Variant>)> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let from_key = self.get_public_key(from_key_or_label);
        let from_secret = self.get_private_key(&from_key)?;
        let from_priv = PrivateKey::from_secret_key(from_secret);

        let mut inputs = Vec::new();
        let mut input_commitments: Vec<[u8; 33]> = Vec::new();
        let mut input_blinds: Vec<[u8; 32]> = Vec::new();
        let mut input_amounts: BTreeMap<String, i64> = BTreeMap::new();
        let mut receipts_to_spend: Vec<usize> = Vec::new();
        for (idx, receipt) in self.wallet.blind_receipts.iter().enumerate() {
            let Ok(obj) = receipt.get_object() else { continue };
            if obj.get("to").and_then(|v| v.as_string().ok()).as_deref() != Some(&from_key.to_base58())
                || obj.get("used").and_then(|v| v.as_bool().ok()).unwrap_or(false)
            {
                continue;
            }
            let commitment_hex = obj.get("commitment").and_then(|v| v.as_string().ok()).unwrap_or_default();
            let amount = Asset::from_variant(
                obj.get("amount").ok_or_else(|| WalletError::InvalidWalletFile("missing amount".into()))?,
                MAX_DEPTH,
            )?;
            *input_amounts.entry(amount.asset_id.to_string()).or_insert(0) += amount.amount.get();
            if let (Ok(commitment), Ok(blind)) = (from_hex_33(&commitment_hex), from_hex(
                obj.get("blinding_factor").and_then(|v| v.as_string().ok()).unwrap_or_default().as_str(),
            )) {
                let owner_child = obj.get("child").and_then(|v| v.as_string().ok()).unwrap_or_default();
                let owner_pub = from_hex(&owner_child)
                    .ok()
                    .and_then(|child| from_priv.get_public_key().child(&child))
                    .map(|pk| PublicKeyType::new(fc_crypto::ecc::PublicKeyData::new(pk.serialize())))
                    .unwrap_or(from_key);
                let mut owner = Authority::with_threshold(1);
                owner.key_auths.insert(to_op_public_key(&owner_pub), WeightType::from(1u16));
                inputs.push(BlindInput {
                    commitment: Commitment::new(commitment),
                    owner,
                });
                input_commitments.push(commitment);
                input_blinds.push(blind);
                receipts_to_spend.push(idx);
            }
        }
        let commitments: Vec<String> = self.wallet.blind_receipts.iter()
            .enumerate()
            .filter(|(idx, _)| receipts_to_spend.contains(idx))
            .filter_map(|(_, r)| r.get_object().ok().and_then(|o| o.get("commitment"))
                .and_then(|v| v.as_string().ok()))
            .collect();
        let unspent = self.remote.get_blinded_balances(&commitments)?;
        if unspent.len() != inputs.len() {
            return Err(WalletError::Assert("insufficient blind balance".to_string()));
        }
        if inputs.is_empty() {
            return Err(WalletError::Assert("no blind inputs available".to_string()));
        }

        let mut outputs = Vec::new();
        let mut output_commitments: Vec<[u8; 33]> = Vec::new();
        let mut output_blinds: Vec<[u8; 32]> = Vec::new();
        let mut confirmations = Vec::new();
        let mut spent_amounts = input_amounts.clone();
        let extra_outputs = true;
        for (label, amount_text) in to_amounts {
            let to_key = self.get_public_key(label);
            let to_amount = self.parse_blind_amount(amount_text, &input_amounts)?;
            let (output, receipt, blind) = build_output(
                &self.chain_id, from_key_or_label, label, &to_key, &to_amount,
                extra_outputs, format!("{label}:{amount_text}:{}", self.wallet.blind_receipts.len()).as_bytes(),
            )?;
            *spent_amounts.entry(to_amount.asset_id.to_string()).or_insert(0) -= to_amount.amount.get();
            outputs.push(output);
            output_commitments.push(receipt_commitment(&receipt)?);
            output_blinds.push(blind);
            confirmations.push(receipt);
        }
        // Change output back to the sender, with a blinding factor chosen to
        // balance the Pedersen commitment tally.
        let in_blind_sum = pedersen::blind_sum(&input_blinds, input_blinds.len() as u32)
            .ok_or_else(|| WalletError::Crypto("input blind sum failed".to_string()))?;
        let out_blind_sum = pedersen::blind_sum(&output_blinds, output_blinds.len() as u32)
            .unwrap_or([0u8; 32]);
        let mut any_change = false;
        for (asset_id, change) in &spent_amounts {
            if *change <= 0 {
                continue;
            }
            any_change = true;
            let change_blind = pedersen::blind_sum(&[in_blind_sum, out_blind_sum], 1)
                .ok_or_else(|| WalletError::Crypto("change blind sum failed".to_string()))?;
            let commitment = pedersen::commit(&change_blind, *change as u64)
                .ok_or_else(|| WalletError::Crypto("change commitment failed".to_string()))?;
            let mut owner = Authority::with_threshold(1);
            owner.key_auths.insert(to_op_public_key(&from_key), WeightType::from(1u16));
            let mut receipt = MutableVariantObject::new();
            receipt.set("to", Variant::string(&from_key.to_base58()));
            receipt.set("label", Variant::string(from_key_or_label));
            receipt.set("from", Variant::string(from_key_or_label));
            receipt.set("amount", Asset::new(*change, protocol::types::ids::AssetId::parse(asset_id).unwrap_or_default())
                .to_variant(MAX_DEPTH)?);
            receipt.set("commitment", Variant::string(&fc_crypto::hex::to_hex(&commitment)));
            receipt.set("blinding_factor", Variant::string(&fc_crypto::hex::to_hex(&change_blind)));
            receipt.set("used", Variant::Bool(false));
            outputs.push(BlindOutput {
                commitment: Commitment::new(commitment),
                range_proof: rangeproof::sign(0, &commitment, &change_blind, &nonce_for_change(asset_id), 0, 49, *change as u64)
                    .ok_or_else(|| WalletError::Crypto("change range proof failed".to_string()))?,
                owner,
                stealth_memo: None,
            });
            output_commitments.push(commitment);
            confirmations.push(receipt.as_variant());
        }
        if !any_change && !output_blinds.is_empty() {
            return Err(WalletError::Assert("blind inputs must cover outputs".to_string()));
        }
        if !pedersen::verify_sum(&output_commitments, &input_commitments, 0) {
            return Err(WalletError::Assert("blind commitment tally failed".to_string()));
        }

        let mut tx = protocol::core::transaction::SignedTransaction::default();
        tx.transaction.operations.push(Operation::BlindTransfer(BlindTransferOperation {
            inputs,
            outputs,
            ..Default::default()
        }));
        let signed = self.sign_transaction(tx, broadcast)?;
        for idx in receipts_to_spend {
            if let Some(obj) = self.wallet.blind_receipts[idx].get_object().ok() {
                let mut mutable = MutableVariantObject::from_variant(&self.wallet.blind_receipts[idx], MAX_DEPTH)
                    .unwrap_or_default();
                mutable.set("used", Variant::Bool(true));
                self.wallet.blind_receipts[idx] = mutable.as_variant();
            }
        }
        self.wallet.blind_receipts.extend(confirmations.clone());
        self.save_wallet_file("")?;
        Ok((signed, confirmations))
    }

    /// `wallet_api::blind_transfer`: send one amount to a blind account,
    /// returning a `blind_confirmation` with the signed transaction and
    /// per-output confirmation receipts (including range proofs).
    pub fn blind_transfer_cpp(
        &mut self,
        from: &str,
        to: &str,
        amount: &str,
        asset_symbol: &str,
        broadcast: bool,
    ) -> WalletResult<Variant> {
        let _ = asset_symbol;
        let before = self.wallet.blind_receipts.len();
        let (tx, receipts) = self.blind_transfer_inner(from, &[(to.to_string(), amount.to_string())], broadcast)?;
        let outputs: Vec<Variant> = receipts.iter().map(|receipt| {
            let obj = receipt.get_object().ok().cloned().unwrap_or_default();
            let mut out = MutableVariantObject::new();
            out.set("label", Variant::string(obj.get("label").and_then(|v| v.as_string().ok()).unwrap_or_default().as_str()));
            out.set("pub_key", Variant::string(obj.get("to").and_then(|v| v.as_string().ok()).unwrap_or_default().as_str()));
            out.set("amount", obj.get("amount").cloned().unwrap_or(Variant::Null));
            out.set("confirmation_receipt", Variant::string(&fc_io::json::to_string(receipt).unwrap_or_default()));
            out.as_variant()
        }).collect();
        let mut confirmation = MutableVariantObject::new();
        confirmation.set("trx", tx.to_variant(MAX_DEPTH)?);
        confirmation.set("outputs", Variant::array(outputs));
        Ok(confirmation.as_variant())
    }

    fn parse_blind_amount(&self, amount_text: &str, available: &BTreeMap<String, i64>) -> WalletResult<Asset> {
        for (asset_id, _) in available {
            let asset = self.remote.get_asset_object(asset_id)?;
            if let Ok(parsed) = asset.amount_from_string(amount_text) {
                return Ok(parsed);
            }
        }
        Err(WalletError::Parse(format!("invalid blind amount {amount_text}")))
    }

    /// `wallet_api::get_blind_balances`: sum unspent commitments belonging to
    /// a blind account label or public key.
    pub fn get_blind_balances(&self, key_or_label: &str) -> WalletResult<Vec<Asset>> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let key = self.get_public_key(key_or_label);
        let mut candidates: BTreeMap<String, Asset> = BTreeMap::new();
        for receipt in &self.wallet.blind_receipts {
            let Ok(obj) = receipt.get_object() else { continue };
            let to = obj.get("to").and_then(|v| v.as_string().ok()).unwrap_or_default();
            if to != key.to_base58() {
                continue;
            }
            if obj.get("used").and_then(|v| v.as_bool().ok()).unwrap_or(false) {
                continue;
            }
            let commitment = obj
                .get("commitment")
                .and_then(|v| v.as_string().ok())
                .unwrap_or_default();
            if let Ok(amount) = Asset::from_variant(
                obj.get("amount").ok_or_else(|| WalletError::InvalidWalletFile("missing amount".into()))?,
                MAX_DEPTH,
            ) {
                candidates.insert(commitment, amount);
            }
        }
        if candidates.is_empty() {
            return Ok(Vec::new());
        }
        let commitments: Vec<String> = candidates.keys().cloned().collect();
        let unspent = self.remote.get_blinded_balances(&commitments)?;
        let mut totals: BTreeMap<String, i64> = BTreeMap::new();
        for entry in unspent {
            if let Some(amount) = candidates.get(&entry) {
                *totals.entry(amount.asset_id.to_string()).or_insert(0) += amount.amount.get();
            }
        }
        Ok(totals
            .into_iter()
            .map(|(id, amount)| Asset::new(amount, protocol::types::ids::AssetId::parse(&id).unwrap_or_default()))
            .collect())
    }

    /// `wallet_api::receive_blind_transfer`: record a stealth confirmation
    /// receipt in the wallet and return its decrypted details.
    pub fn receive_blind_transfer(
        &mut self,
        confirmation_receipt: &str,
        opt_from: Option<&str>,
        opt_memo: Option<&str>,
    ) -> WalletResult<Variant> {
        if self.is_locked() {
            return Err(WalletError::WalletLocked);
        }
        let receipt: Variant = fc_io::json::from_string(confirmation_receipt)
            .map_err(|error| WalletError::Parse(format!("{error:?}")))?;
        let mut object = MutableVariantObject::from_variant(&receipt, MAX_DEPTH)
            .map_err(|error| WalletError::Parse(error.message()))?;
        if let Some(from) = opt_from {
            object.set("from", Variant::string(&format!("@{from}")));
        }
        if let Some(memo) = opt_memo {
            object.set("memo", Variant::string(memo));
        }
        let result = object.as_variant();
        self.wallet.blind_receipts.push(result.clone());
        self.save_wallet_file("")?;
        Ok(result)
    }

    /// `wallet_api::blind_history`: blind receipts for a key or label (or all
    /// receipts when `key_or_label` is empty).
    pub fn blind_history(&self, key_or_label: &str) -> Vec<Variant> {
        if key_or_label.is_empty() {
            return self.wallet.blind_receipts.clone();
        }
        let key = self.get_public_key(key_or_label).to_base58();
        let from_key = self.keys.contains_key(&self.get_public_key(key_or_label));
        self.wallet.blind_receipts.iter().filter(|entry| {
            let obj = match entry.get_object().ok() { Some(o) => o, None => return false };
            let to = obj.get("to").and_then(|v| v.as_string().ok()).unwrap_or_default();
            let from = obj.get("from").and_then(|v| v.as_string().ok()).unwrap_or_default();
            to == key || (from_key && from == key) || from == key_or_label
        }).cloned().collect()
    }
}

fn nonce_for_change(seed: &str) -> [u8; 32] {
    sha256(seed.as_bytes())
}

fn receipt_commitment(receipt: &Variant) -> WalletResult<[u8; 33]> {
    let obj = receipt.get_object().map_err(|error| WalletError::Parse(error.message()))?;
    let text = obj
        .get("commitment")
        .and_then(|v| v.as_string().ok())
        .unwrap_or_default();
    from_hex_33(&text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixture::FixtureNode;
    use crate::keys::{private_key_from_wif, public_key_from_secret};
    use crate::wallet_data::WalletData;

    const NATHAN_WIF: &str = "5KQwrPbwdL6PhXujxW37FSSQZ1JiwsST4cqQzDeyXtP79zkvFD3";

    #[test]
    fn blind_accounts_and_transfer_to_blind() {
        let nathan_pub = public_key_from_secret(&private_key_from_wif(NATHAN_WIF).unwrap());
        let node = FixtureNode::new()
            .with_account("1.2.17", "nathan", &[nathan_pub])
            .with_asset("1.3.0", "BTS", 5, "1.2.0")
            .with_balance("1.2.17", "1.3.0", 100_000_000);
        let mut wallet = WalletApi::new(WalletData::default(), node).unwrap();
        let wallet_path = std::env::temp_dir().join(format!(
            "wallet-api-blind-test-{}.json",
            std::process::id()
        ));
        wallet.set_wallet_filename(&wallet_path.to_string_lossy());
        wallet.set_password("supersecret").unwrap();
        wallet.unlock("supersecret").unwrap();
        assert!(wallet.import_key("nathan", NATHAN_WIF).unwrap());

        let alice = wallet
            .create_blind_account("alice", "ALICE BLIND BRAIN KEY")
            .unwrap();
        let bob = wallet
            .create_blind_account("bob", "BOB BLIND BRAIN KEY")
            .unwrap();
        assert_ne!(alice, bob);
        assert_eq!(wallet.get_blind_accounts().len(), 2);
        assert_eq!(wallet.get_my_blind_accounts().unwrap().len(), 2);

        let confirmation = wallet
            .transfer_to_blind(
                "nathan",
                "BTS",
                &[("alice".to_string(), "100".to_string()), ("bob".to_string(), "50".to_string())],
                true,
            )
            .unwrap();
        assert_eq!(
            confirmation
                .get_object()
                .unwrap()
                .index("outputs")
                .unwrap()
                .get_array()
                .unwrap()
                .len(),
            2
        );
        let alice_balances = wallet.get_blind_balances("alice").unwrap();
        assert_eq!(alice_balances.len(), 1);
        assert_eq!(alice_balances[0].amount.get(), 10_000_000);
        let bob_balances = wallet.get_blind_balances("bob").unwrap();
        assert_eq!(bob_balances[0].amount.get(), 5_000_000);
        assert_eq!(wallet.blind_history("").len(), 2);

        // Blind-to-blind transfer with change and preserved tally.
        wallet
            .blind_transfer("alice", &[("bob".to_string(), "40".to_string())], true)
            .unwrap();
        assert_eq!(wallet.get_blind_balances("bob").unwrap()[0].amount.get(), 9_000_000);
        assert_eq!(wallet.get_blind_balances("alice").unwrap()[0].amount.get(), 6_000_000);
    }
}
