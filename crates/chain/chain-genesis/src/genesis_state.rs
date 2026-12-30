//! `genesis_state_type`, ported from
//! `libraries/chain/include/graphene/chain/genesis_state.hpp` and
//! `libraries/chain/genesis_state.cpp`.
//!
//! The C++ types are plain reflected structs (`FC_REFLECT_DERIVED_NO_TYPENAME`)
//! with external `fc::raw` and `fc::variant` serializations, so every port here
//! implements [`Pack`], [`Unpack`], [`ToVariant`] and [`FromVariant`] by hand.
//!
//! ## Field order
//!
//! The `FC_REFLECT` list, not the declaration order, is the wire and JSON
//! order. In [`GenesisState`] that means:
//!
//! 1. `immutable_parameters` is declared fourth but reflected *last*;
//! 2. `initial_chain_id` is declared last but is not reflected at all, so it
//!    is neither packed nor written to JSON and an unpack leaves it at its
//!    default.
//!
//! The port keeps the header's declaration order for the struct fields and the
//! reflection order in the four serialization impls.
//!
//! ## Defaults
//!
//! Member initializers become [`Default`]:
//! `max_core_supply = GRAPHENE_MAX_SHARE_SUPPLY` (10^15),
//! `initial_active_witnesses = GRAPHENE_DEFAULT_MIN_WITNESS_COUNT` (11),
//! `initial_asset_type::precision = GRAPHENE_BLOCKCHAIN_PRECISION_DIGITS` (5)
//! and `initial_account_type::active_key` falls back to `owner_key` when it is
//! the default key. Like the C++ reflected `from_variant`, a member missing
//! from the JSON keeps its default; a member missing from the binary stream is
//! an error.
//!
//! ## Validation
//!
//! `genesis_state.hpp` has no `validate()`; the checks on a genesis state live
//! in `database::init_genesis` (`libraries/chain/db_genesis.cpp`).
//! [`GenesisState::validate`] ports the checks that concern only the state,
//! in the C++ order and with the C++ messages, so that `chain-core` can call
//! it. Applying the state to a database is not part of this crate.

use std::io::{Read, Write};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::safe::Safe;
use fc_base::variant::{check_max_depth, FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};

use chain_types::immutable_chain_parameters::ImmutableChainParameters;
use protocol::chain_params::chain_parameters::ChainParameters;
use protocol::core::base::TimePointSec;
use protocol::types::address::Address;
use protocol::types::config::{
    BLOCKCHAIN_PRECISION_DIGITS, DEFAULT_BLOCK_INTERVAL, DEFAULT_MIN_WITNESS_COUNT,
    MAX_SHARE_SUPPLY,
};
use protocol::types::hash_types::{ChainIdType, ShareType};
use protocol::types::public_key::{PublicKeyError, PublicKeyType};

/// The C++ `FC_ASSERT` failure: an `fc::assert_exception`.
fn assert_exception(message: impl Into<String>) -> Exception {
    Exception::with_message(ExceptionKind::Assert, message)
}

/// `genesis_state_type::initial_account_type`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitialAccount {
    pub name: String,
    pub owner_key: PublicKeyType,
    pub active_key: PublicKeyType,
    pub is_lifetime_member: bool,
}

impl InitialAccount {
    /// The C++ constructor: a default `active_key` means "same as owner".
    pub fn new(
        name: String,
        owner_key: PublicKeyType,
        active_key: PublicKeyType,
        is_lifetime_member: bool,
    ) -> Self {
        let active_key = if active_key == PublicKeyType::default() {
            owner_key
        } else {
            active_key
        };
        InitialAccount {
            name,
            owner_key,
            active_key,
            is_lifetime_member,
        }
    }
}

impl Default for InitialAccount {
    /// The C++ default constructor: empty name, default keys, not a lifetime
    /// member. Since both keys are the default key, the fallback is a no-op.
    fn default() -> Self {
        InitialAccount::new(
            String::new(),
            PublicKeyType::default(),
            PublicKeyType::default(),
            false,
        )
    }
}

impl Pack for InitialAccount {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.name.pack(stream, child)?;
        self.owner_key.pack(stream, child)?;
        self.active_key.pack(stream, child)?;
        self.is_lifetime_member.pack(stream, child)
    }
}

impl Unpack for InitialAccount {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        // The C++ default-constructs and then assigns every reflected field,
        // so a zero active_key on the wire stays zero.
        Ok(InitialAccount {
            name: Unpack::unpack(stream, child)?,
            owner_key: Unpack::unpack(stream, child)?,
            active_key: Unpack::unpack(stream, child)?,
            is_lifetime_member: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for InitialAccount {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("name", self.name.to_variant(depth)?);
        object.push("owner_key", self.owner_key.to_variant(depth)?);
        object.push("active_key", self.active_key.to_variant(depth)?);
        object.push(
            "is_lifetime_member",
            self.is_lifetime_member.to_variant(depth)?,
        );
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for InitialAccount {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        // Missing members keep the (constructor-provided) default.
        let mut result = InitialAccount::default();
        if let Some(item) = object.get("name") {
            result.name = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("owner_key") {
            result.owner_key = PublicKeyType::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("active_key") {
            result.active_key = PublicKeyType::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("is_lifetime_member") {
            result.is_lifetime_member = bool::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `genesis_state_type::initial_asset_type::initial_collateral_position`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InitialCollateralPosition {
    pub owner: Address,
    pub collateral: ShareType,
    pub debt: ShareType,
}

impl Pack for InitialCollateralPosition {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.owner.pack(stream, child)?;
        self.collateral.get().pack(stream, child)?;
        self.debt.get().pack(stream, child)
    }
}

impl Unpack for InitialCollateralPosition {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(InitialCollateralPosition {
            owner: Unpack::unpack(stream, child)?,
            collateral: Safe::new(Unpack::unpack(stream, child)?),
            debt: Safe::new(Unpack::unpack(stream, child)?),
        })
    }
}

impl ToVariant for InitialCollateralPosition {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("owner", self.owner.to_variant(depth)?);
        object.push("collateral", Variant::Int64(self.collateral.get()));
        object.push("debt", Variant::Int64(self.debt.get()));
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for InitialCollateralPosition {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = InitialCollateralPosition::default();
        if let Some(item) = object.get("owner") {
            result.owner = Address::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("collateral") {
            result.collateral = Safe::new(i64::from_variant(item, depth)?);
        }
        if let Some(item) = object.get("debt") {
            result.debt = Safe::new(i64::from_variant(item, depth)?);
        }
        Ok(result)
    }
}

/// `genesis_state_type::initial_asset_type`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InitialAsset {
    pub symbol: String,
    pub issuer_name: String,
    pub description: String,
    pub precision: u8,
    pub max_supply: ShareType,
    pub accumulated_fees: ShareType,
    pub is_bitasset: bool,
    pub collateral_records: Vec<InitialCollateralPosition>,
}

impl Default for InitialAsset {
    /// The C++ member initializers: precision 5, not a bitasset, zero amounts.
    fn default() -> Self {
        InitialAsset {
            symbol: String::new(),
            issuer_name: String::new(),
            description: String::new(),
            precision: BLOCKCHAIN_PRECISION_DIGITS,
            max_supply: ShareType::default(),
            accumulated_fees: ShareType::default(),
            is_bitasset: false,
            collateral_records: Vec::new(),
        }
    }
}

impl Pack for InitialAsset {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.symbol.pack(stream, child)?;
        self.issuer_name.pack(stream, child)?;
        self.description.pack(stream, child)?;
        self.precision.pack(stream, child)?;
        self.max_supply.get().pack(stream, child)?;
        self.accumulated_fees.get().pack(stream, child)?;
        self.is_bitasset.pack(stream, child)?;
        self.collateral_records.pack(stream, child)
    }
}

impl Unpack for InitialAsset {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(InitialAsset {
            symbol: Unpack::unpack(stream, child)?,
            issuer_name: Unpack::unpack(stream, child)?,
            description: Unpack::unpack(stream, child)?,
            precision: Unpack::unpack(stream, child)?,
            max_supply: Safe::new(Unpack::unpack(stream, child)?),
            accumulated_fees: Safe::new(Unpack::unpack(stream, child)?),
            is_bitasset: Unpack::unpack(stream, child)?,
            collateral_records: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for InitialAsset {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("symbol", self.symbol.to_variant(depth)?);
        object.push("issuer_name", self.issuer_name.to_variant(depth)?);
        object.push("description", self.description.to_variant(depth)?);
        object.push("precision", self.precision.to_variant(depth)?);
        object.push("max_supply", Variant::Int64(self.max_supply.get()));
        object.push("accumulated_fees", Variant::Int64(self.accumulated_fees.get()));
        object.push("is_bitasset", self.is_bitasset.to_variant(depth)?);
        object.push(
            "collateral_records",
            self.collateral_records.to_variant(depth)?,
        );
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for InitialAsset {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = InitialAsset::default();
        if let Some(item) = object.get("symbol") {
            result.symbol = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("issuer_name") {
            result.issuer_name = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("description") {
            result.description = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("precision") {
            result.precision = u8::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("max_supply") {
            result.max_supply = Safe::new(i64::from_variant(item, depth)?);
        }
        if let Some(item) = object.get("accumulated_fees") {
            result.accumulated_fees = Safe::new(i64::from_variant(item, depth)?);
        }
        if let Some(item) = object.get("is_bitasset") {
            result.is_bitasset = bool::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("collateral_records") {
            result.collateral_records = Vec::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `genesis_state_type::initial_balance_type`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitialBalance {
    pub owner: Address,
    pub asset_symbol: String,
    pub amount: ShareType,
}

impl Pack for InitialBalance {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.owner.pack(stream, child)?;
        self.asset_symbol.pack(stream, child)?;
        self.amount.get().pack(stream, child)
    }
}

impl Unpack for InitialBalance {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(InitialBalance {
            owner: Unpack::unpack(stream, child)?,
            asset_symbol: Unpack::unpack(stream, child)?,
            amount: Safe::new(Unpack::unpack(stream, child)?),
        })
    }
}

impl ToVariant for InitialBalance {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("owner", self.owner.to_variant(depth)?);
        object.push("asset_symbol", self.asset_symbol.to_variant(depth)?);
        object.push("amount", Variant::Int64(self.amount.get()));
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for InitialBalance {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = InitialBalance::default();
        if let Some(item) = object.get("owner") {
            result.owner = Address::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("asset_symbol") {
            result.asset_symbol = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("amount") {
            result.amount = Safe::new(i64::from_variant(item, depth)?);
        }
        Ok(result)
    }
}

/// `genesis_state_type::initial_vesting_balance_type`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitialVestingBalance {
    pub owner: Address,
    pub asset_symbol: String,
    pub amount: ShareType,
    pub begin_timestamp: TimePointSec,
    pub vesting_duration_seconds: u32,
    pub begin_balance: ShareType,
}

impl Pack for InitialVestingBalance {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.owner.pack(stream, child)?;
        self.asset_symbol.pack(stream, child)?;
        self.amount.get().pack(stream, child)?;
        self.begin_timestamp.pack(stream, child)?;
        self.vesting_duration_seconds.pack(stream, child)?;
        self.begin_balance.get().pack(stream, child)
    }
}

impl Unpack for InitialVestingBalance {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(InitialVestingBalance {
            owner: Unpack::unpack(stream, child)?,
            asset_symbol: Unpack::unpack(stream, child)?,
            amount: Safe::new(Unpack::unpack(stream, child)?),
            begin_timestamp: Unpack::unpack(stream, child)?,
            vesting_duration_seconds: Unpack::unpack(stream, child)?,
            begin_balance: Safe::new(Unpack::unpack(stream, child)?),
        })
    }
}

impl ToVariant for InitialVestingBalance {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("owner", self.owner.to_variant(depth)?);
        object.push("asset_symbol", self.asset_symbol.to_variant(depth)?);
        object.push("amount", Variant::Int64(self.amount.get()));
        object.push("begin_timestamp", self.begin_timestamp.to_variant(depth)?);
        object.push(
            "vesting_duration_seconds",
            self.vesting_duration_seconds.to_variant(depth)?,
        );
        object.push("begin_balance", Variant::Int64(self.begin_balance.get()));
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for InitialVestingBalance {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = InitialVestingBalance::default();
        if let Some(item) = object.get("owner") {
            result.owner = Address::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("asset_symbol") {
            result.asset_symbol = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("amount") {
            result.amount = Safe::new(i64::from_variant(item, depth)?);
        }
        if let Some(item) = object.get("begin_timestamp") {
            result.begin_timestamp = TimePointSec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("vesting_duration_seconds") {
            result.vesting_duration_seconds = u32::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("begin_balance") {
            result.begin_balance = Safe::new(i64::from_variant(item, depth)?);
        }
        Ok(result)
    }
}

/// `genesis_state_type::initial_witness_type`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitialWitness {
    /// Must correspond to one of the initial accounts.
    pub owner_name: String,
    pub block_signing_key: PublicKeyType,
}

impl Pack for InitialWitness {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.owner_name.pack(stream, child)?;
        self.block_signing_key.pack(stream, child)
    }
}

impl Unpack for InitialWitness {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(InitialWitness {
            owner_name: Unpack::unpack(stream, child)?,
            block_signing_key: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for InitialWitness {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("owner_name", self.owner_name.to_variant(depth)?);
        object.push(
            "block_signing_key",
            self.block_signing_key.to_variant(depth)?,
        );
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for InitialWitness {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = InitialWitness::default();
        if let Some(item) = object.get("owner_name") {
            result.owner_name = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("block_signing_key") {
            result.block_signing_key = PublicKeyType::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `genesis_state_type::initial_committee_member_type`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitialCommitteeMember {
    /// Must correspond to one of the initial accounts.
    pub owner_name: String,
}

impl Pack for InitialCommitteeMember {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.owner_name.pack(stream, child)
    }
}

impl Unpack for InitialCommitteeMember {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(InitialCommitteeMember {
            owner_name: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for InitialCommitteeMember {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("owner_name", self.owner_name.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for InitialCommitteeMember {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = InitialCommitteeMember::default();
        if let Some(item) = object.get("owner_name") {
            result.owner_name = String::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `genesis_state_type::initial_worker_type`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitialWorker {
    /// Must correspond to one of the initial accounts.
    pub owner_name: String,
    pub daily_pay: ShareType,
}

impl Pack for InitialWorker {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.owner_name.pack(stream, child)?;
        self.daily_pay.get().pack(stream, child)
    }
}

impl Unpack for InitialWorker {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(InitialWorker {
            owner_name: Unpack::unpack(stream, child)?,
            daily_pay: Safe::new(Unpack::unpack(stream, child)?),
        })
    }
}

impl ToVariant for InitialWorker {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("owner_name", self.owner_name.to_variant(depth)?);
        object.push("daily_pay", Variant::Int64(self.daily_pay.get()));
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for InitialWorker {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = InitialWorker::default();
        if let Some(item) = object.get("owner_name") {
            result.owner_name = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("daily_pay") {
            result.daily_pay = Safe::new(i64::from_variant(item, depth)?);
        }
        Ok(result)
    }
}

/// `genesis_state_type`: the state a chain starts from.
///
/// The fields are declared as in the C++ header; see the module docs for why
/// the serialization order differs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenesisState {
    pub initial_timestamp: TimePointSec,
    pub max_core_supply: ShareType,
    pub initial_parameters: ChainParameters,
    pub immutable_parameters: ImmutableChainParameters,
    pub initial_accounts: Vec<InitialAccount>,
    pub initial_assets: Vec<InitialAsset>,
    pub initial_balances: Vec<InitialBalance>,
    pub initial_vesting_balances: Vec<InitialVestingBalance>,
    pub initial_active_witnesses: u64,
    pub initial_witness_candidates: Vec<InitialWitness>,
    pub initial_committee_candidates: Vec<InitialCommitteeMember>,
    pub initial_worker_candidates: Vec<InitialWorker>,
    /// Not reflected: never packed, never written to JSON, and left at the
    /// default by an unpack.
    pub initial_chain_id: ChainIdType,
}

impl Default for GenesisState {
    fn default() -> Self {
        GenesisState {
            initial_timestamp: TimePointSec::default(),
            max_core_supply: Safe::new(MAX_SHARE_SUPPLY),
            initial_parameters: ChainParameters::default(),
            immutable_parameters: ImmutableChainParameters::default(),
            initial_accounts: Vec::new(),
            initial_assets: Vec::new(),
            initial_balances: Vec::new(),
            initial_vesting_balances: Vec::new(),
            initial_active_witnesses: u64::from(DEFAULT_MIN_WITNESS_COUNT),
            initial_witness_candidates: Vec::new(),
            initial_committee_candidates: Vec::new(),
            initial_worker_candidates: Vec::new(),
            initial_chain_id: ChainIdType::default(),
        }
    }
}

impl GenesisState {
    /// `compute_chain_id()`: just the stored `initial_chain_id`.
    pub fn compute_chain_id(&self) -> ChainIdType {
        self.initial_chain_id
    }

    /// `override_witness_signing_keys(new_key)`: parse the key and give it to
    /// every witness candidate. The C++ constructor throws on a bad key; the
    /// port returns the parse error.
    pub fn override_witness_signing_keys(
        &mut self,
        new_key: &str,
    ) -> Result<(), PublicKeyError> {
        let new_pubkey = PublicKeyType::from_base58(new_key)?;
        for witness in &mut self.initial_witness_candidates {
            witness.block_signing_key = new_pubkey;
        }
        Ok(())
    }

    /// The checks on the state itself from `database::init_genesis`
    /// (`db_genesis.cpp`), in the C++ order, with the C++ messages.
    ///
    /// The remaining assertions in that function are about the database it
    /// creates, not about the state, so they belong to `chain-core`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.initial_timestamp == TimePointSec::default() {
            return Err(assert_exception("Must initialize genesis timestamp."));
        }
        if self.initial_timestamp.sec_since_epoch() % DEFAULT_BLOCK_INTERVAL != 0 {
            return Err(assert_exception(
                "Genesis timestamp must be divisible by GRAPHENE_DEFAULT_BLOCK_INTERVAL.",
            ));
        }
        if self.initial_witness_candidates.is_empty() {
            return Err(assert_exception(
                "Cannot start a chain with zero witnesses.",
            ));
        }
        if self.initial_active_witnesses > self.initial_witness_candidates.len() as u64 {
            return Err(assert_exception(
                "initial_active_witnesses is larger than the number of candidate witnesses.",
            ));
        }
        if self.immutable_parameters.min_witness_count & 1 != 1 {
            return Err(assert_exception("min_witness_count must be odd"));
        }
        if self.immutable_parameters.min_committee_member_count & 1 != 1 {
            return Err(assert_exception(
                "min_committee_member_count must be odd",
            ));
        }
        Ok(())
    }
}

impl Pack for GenesisState {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        // FC_REFLECT order; initial_chain_id is not reflected.
        self.initial_timestamp.pack(stream, child)?;
        self.max_core_supply.get().pack(stream, child)?;
        self.initial_parameters.pack(stream, child)?;
        self.initial_accounts.pack(stream, child)?;
        self.initial_assets.pack(stream, child)?;
        self.initial_balances.pack(stream, child)?;
        self.initial_vesting_balances.pack(stream, child)?;
        self.initial_active_witnesses.pack(stream, child)?;
        self.initial_witness_candidates.pack(stream, child)?;
        self.initial_committee_candidates.pack(stream, child)?;
        self.initial_worker_candidates.pack(stream, child)?;
        self.immutable_parameters.pack(stream, child)
    }
}

impl Unpack for GenesisState {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        // Start from the default so that initial_chain_id keeps its default,
        // exactly like the C++ reflected unpack.
        let mut result = GenesisState::default();
        result.initial_timestamp = Unpack::unpack(stream, child)?;
        result.max_core_supply = Safe::new(Unpack::unpack(stream, child)?);
        result.initial_parameters = Unpack::unpack(stream, child)?;
        result.initial_accounts = Unpack::unpack(stream, child)?;
        result.initial_assets = Unpack::unpack(stream, child)?;
        result.initial_balances = Unpack::unpack(stream, child)?;
        result.initial_vesting_balances = Unpack::unpack(stream, child)?;
        result.initial_active_witnesses = Unpack::unpack(stream, child)?;
        result.initial_witness_candidates = Unpack::unpack(stream, child)?;
        result.initial_committee_candidates = Unpack::unpack(stream, child)?;
        result.initial_worker_candidates = Unpack::unpack(stream, child)?;
        result.immutable_parameters = Unpack::unpack(stream, child)?;
        Ok(result)
    }
}

impl ToVariant for GenesisState {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("initial_timestamp", self.initial_timestamp.to_variant(depth)?);
        object.push("max_core_supply", Variant::Int64(self.max_core_supply.get()));
        object.push(
            "initial_parameters",
            self.initial_parameters.to_variant(depth)?,
        );
        object.push("initial_accounts", self.initial_accounts.to_variant(depth)?);
        object.push("initial_assets", self.initial_assets.to_variant(depth)?);
        object.push("initial_balances", self.initial_balances.to_variant(depth)?);
        object.push(
            "initial_vesting_balances",
            self.initial_vesting_balances.to_variant(depth)?,
        );
        object.push(
            "initial_active_witnesses",
            self.initial_active_witnesses.to_variant(depth)?,
        );
        object.push(
            "initial_witness_candidates",
            self.initial_witness_candidates.to_variant(depth)?,
        );
        object.push(
            "initial_committee_candidates",
            self.initial_committee_candidates.to_variant(depth)?,
        );
        object.push(
            "initial_worker_candidates",
            self.initial_worker_candidates.to_variant(depth)?,
        );
        object.push(
            "immutable_parameters",
            self.immutable_parameters.to_variant(depth)?,
        );
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for GenesisState {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = GenesisState::default();
        if let Some(item) = object.get("initial_timestamp") {
            result.initial_timestamp = TimePointSec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("max_core_supply") {
            result.max_core_supply = Safe::new(i64::from_variant(item, depth)?);
        }
        if let Some(item) = object.get("initial_parameters") {
            result.initial_parameters = ChainParameters::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("initial_accounts") {
            result.initial_accounts = Vec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("initial_assets") {
            result.initial_assets = Vec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("initial_balances") {
            result.initial_balances = Vec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("initial_vesting_balances") {
            result.initial_vesting_balances = Vec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("initial_active_witnesses") {
            result.initial_active_witnesses = u64::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("initial_witness_candidates") {
            result.initial_witness_candidates = Vec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("initial_committee_candidates") {
            result.initial_committee_candidates = Vec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("initial_worker_candidates") {
            result.initial_worker_candidates = Vec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("immutable_parameters") {
            result.immutable_parameters = ImmutableChainParameters::from_variant(item, depth)?;
        }
        // initial_chain_id is not reflected: a JSON member with that name is
        // ignored, exactly like the C++ visitor does.
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    /// The sample key from `protocol-types`' public-key tests.
    const SAMPLE_KEY: &str =
        "BTS521JHCGRp8bsxoTYLDXqbaCdJYHUf1UdKcZEn2FexM8rXjkLAZ";

    fn key() -> PublicKeyType {
        PublicKeyType::from_base58(SAMPLE_KEY).unwrap()
    }

    fn address() -> Address {
        Address::from_hash([0x5a; 20])
    }

    fn sample_account() -> InitialAccount {
        InitialAccount::new("nathan".to_string(), key(), key(), true)
    }

    fn sample_asset() -> InitialAsset {
        InitialAsset {
            symbol: "BTS".to_string(),
            issuer_name: "committee-account".to_string(),
            description: "core".to_string(),
            precision: 5,
            max_supply: Safe::new(7),
            accumulated_fees: Safe::new(8),
            is_bitasset: true,
            collateral_records: vec![InitialCollateralPosition {
                owner: address(),
                collateral: Safe::new(9),
                debt: Safe::new(10),
            }],
        }
    }

    fn sample_vesting_balance() -> InitialVestingBalance {
        InitialVestingBalance {
            owner: address(),
            asset_symbol: "BTS".to_string(),
            amount: Safe::new(11),
            begin_timestamp: TimePointSec::new(1_234_567_890),
            vesting_duration_seconds: 12,
            begin_balance: Safe::new(13),
        }
    }

    fn sample() -> GenesisState {
        GenesisState {
            initial_timestamp: TimePointSec::new(1_441_029_600),
            max_core_supply: Safe::new(21),
            initial_parameters: ChainParameters::default(),
            immutable_parameters: ImmutableChainParameters {
                min_committee_member_count: 3,
                min_witness_count: 5,
                num_special_accounts: 7,
                num_special_assets: 9,
            },
            initial_accounts: vec![sample_account()],
            initial_assets: vec![sample_asset()],
            initial_balances: vec![InitialBalance {
                owner: address(),
                asset_symbol: "BTS".to_string(),
                amount: Safe::new(22),
            }],
            initial_vesting_balances: vec![sample_vesting_balance()],
            initial_active_witnesses: 1,
            initial_witness_candidates: vec![InitialWitness {
                owner_name: "nathan".to_string(),
                block_signing_key: key(),
            }],
            initial_committee_candidates: vec![InitialCommitteeMember {
                owner_name: "nathan".to_string(),
            }],
            initial_worker_candidates: vec![InitialWorker {
                owner_name: "nathan".to_string(),
                daily_pay: Safe::new(23),
            }],
            initial_chain_id: ChainIdType::hash(b"chain"),
        }
    }

    #[test]
    fn defaults_match_the_cpp_member_initializers() {
        let state = GenesisState::default();
        assert_eq!(state.initial_timestamp, TimePointSec::default());
        assert_eq!(state.max_core_supply, Safe::new(1_000_000_000_000_000));
        assert_eq!(state.initial_parameters, ChainParameters::default());
        assert_eq!(
            state.immutable_parameters,
            ImmutableChainParameters::default()
        );
        assert!(state.initial_accounts.is_empty());
        assert!(state.initial_assets.is_empty());
        assert!(state.initial_balances.is_empty());
        assert!(state.initial_vesting_balances.is_empty());
        assert_eq!(state.initial_active_witnesses, 11);
        assert!(state.initial_witness_candidates.is_empty());
        assert!(state.initial_committee_candidates.is_empty());
        assert!(state.initial_worker_candidates.is_empty());
        assert_eq!(state.initial_chain_id, ChainIdType::default());

        // The nested member initializers.
        assert_eq!(InitialAsset::default().precision, 5);
        assert!(!InitialAsset::default().is_bitasset);
        assert_eq!(InitialVestingBalance::default().vesting_duration_seconds, 0);
        let account = InitialAccount::default();
        assert_eq!(account.active_key, account.owner_key);
        assert_eq!(account.active_key, PublicKeyType::default());
        assert!(!account.is_lifetime_member);
    }

    #[test]
    fn account_active_key_falls_back_to_the_owner_key() {
        let owner = key();
        let account = InitialAccount::new("a".to_string(), owner, PublicKeyType::default(), false);
        assert_eq!(account.active_key, owner);
        let explicit = InitialAccount::new("a".to_string(), owner, owner, false);
        assert_eq!(explicit.active_key, owner);
    }

    #[test]
    fn initial_balance_wire_and_variant_are_exact() {
        let balance = InitialBalance {
            owner: address(),
            asset_symbol: "BTS".to_string(),
            amount: Safe::new(5),
        };
        let mut expected = vec![0x5a; 20];
        expected.push(3);
        expected.extend_from_slice(b"BTS");
        expected.extend_from_slice(&5i64.to_le_bytes());
        assert_eq!(pack(&balance).unwrap(), expected);
        assert_eq!(unpack::<InitialBalance>(&expected).unwrap(), balance);

        let variant = balance.to_variant(4).unwrap();
        let object = variant.get_object().unwrap();
        let keys: Vec<&str> = object.iter().map(|entry| entry.key()).collect();
        assert_eq!(keys, ["owner", "asset_symbol", "amount"]);
        assert_eq!(object.get("amount").unwrap(), &Variant::Int64(5));
        assert_eq!(InitialBalance::from_variant(&variant, 4).unwrap(), balance);
    }

    #[test]
    fn initial_account_wire_is_field_order() {
        let account = sample_account();
        let mut expected = vec![6];
        expected.extend_from_slice(b"nathan");
        expected.extend_from_slice(&key().key_data.0);
        expected.extend_from_slice(&key().key_data.0);
        expected.push(1);
        assert_eq!(pack(&account).unwrap(), expected);
        assert_eq!(unpack::<InitialAccount>(&expected).unwrap(), account);
    }

    #[test]
    fn genesis_wire_order_is_the_reflect_order() {
        let state = sample();
        let mut expected = Vec::new();
        expected.extend(pack(&state.initial_timestamp).unwrap());
        expected.extend(pack(&state.max_core_supply.get()).unwrap());
        expected.extend(pack(&state.initial_parameters).unwrap());
        expected.extend(pack(&state.initial_accounts).unwrap());
        expected.extend(pack(&state.initial_assets).unwrap());
        expected.extend(pack(&state.initial_balances).unwrap());
        expected.extend(pack(&state.initial_vesting_balances).unwrap());
        expected.extend(pack(&state.initial_active_witnesses).unwrap());
        expected.extend(pack(&state.initial_witness_candidates).unwrap());
        expected.extend(pack(&state.initial_committee_candidates).unwrap());
        expected.extend(pack(&state.initial_worker_candidates).unwrap());
        // immutable_parameters is reflected last, after the vectors.
        expected.extend(pack(&state.immutable_parameters).unwrap());
        assert_eq!(pack(&state).unwrap(), expected);

        // initial_chain_id is not part of the wire form: changing it changes
        // nothing.
        let mut other = state.clone();
        other.initial_chain_id = ChainIdType::default();
        assert_eq!(pack(&other).unwrap(), expected);
    }

    #[test]
    fn genesis_unpack_drops_the_chain_id() {
        let state = sample();
        let restored = unpack::<GenesisState>(&pack(&state).unwrap()).unwrap();
        assert_eq!(restored.initial_chain_id, ChainIdType::default());
        let mut expected = state.clone();
        expected.initial_chain_id = ChainIdType::default();
        assert_eq!(restored, expected);
        // compute_chain_id is the stored field, not a hash of the state.
        assert_eq!(state.compute_chain_id(), ChainIdType::hash(b"chain"));
    }

    #[test]
    fn genesis_variant_has_the_reflect_fields_in_order() {
        let state = sample();
        let variant = state.to_variant(20).unwrap();
        let object = variant.get_object().unwrap();
        let keys: Vec<&str> = object.iter().map(|entry| entry.key()).collect();
        assert_eq!(
            keys,
            [
                "initial_timestamp",
                "max_core_supply",
                "initial_parameters",
                "initial_accounts",
                "initial_assets",
                "initial_balances",
                "initial_vesting_balances",
                "initial_active_witnesses",
                "initial_witness_candidates",
                "initial_committee_candidates",
                "initial_worker_candidates",
                "immutable_parameters",
            ]
        );
        assert!(!object.contains("initial_chain_id"));

        let restored = GenesisState::from_variant(&variant, 20).unwrap();
        let mut expected = state.clone();
        expected.initial_chain_id = ChainIdType::default();
        assert_eq!(restored, expected);
    }

    #[test]
    fn genesis_from_variant_keeps_defaults_and_ignores_unknown_members() {
        let empty = Variant::Object(Default::default());
        assert_eq!(
            GenesisState::from_variant(&empty, 20).unwrap(),
            GenesisState::default()
        );

        let mut object = MutableVariantObject::new();
        object.push("initial_chain_id", Variant::Int64(1));
        object.push("unknown", Variant::Int64(2));
        let with_chain_id = GenesisState::from_variant(&object.as_variant(), 20).unwrap();
        assert_eq!(with_chain_id.initial_chain_id, ChainIdType::default());
        assert_eq!(with_chain_id, GenesisState::default());
    }

    #[test]
    fn depth_limits_are_enforced() {
        let state = sample();
        assert!(Pack::pack(&state, &mut Vec::new(), 0).is_err());
        assert!(<GenesisState as Unpack>::unpack(&mut &[][..], 0).is_err());
        assert!(state.to_variant(0).is_err());
        assert!(GenesisState::from_variant(&Variant::Object(Default::default()), 0).is_err());
    }

    #[test]
    fn override_witness_signing_keys_sets_every_candidate() {
        let mut state = sample();
        state.initial_witness_candidates.push(InitialWitness {
            owner_name: "other".to_string(),
            block_signing_key: PublicKeyType::default(),
        });
        state.override_witness_signing_keys(SAMPLE_KEY).unwrap();
        for witness in &state.initial_witness_candidates {
            assert_eq!(witness.block_signing_key, key());
        }
        assert!(state
            .override_witness_signing_keys("not a key")
            .is_err());
    }

    #[test]
    fn validate_accepts_a_complete_state() {
        let state = sample();
        assert!(state.validate().is_ok());
    }

    #[test]
    fn validate_rejects_bad_timestamp() {
        let mut state = sample();
        state.initial_timestamp = TimePointSec::default();
        assert_eq!(
            state.validate().unwrap_err().what(),
            "Must initialize genesis timestamp."
        );

        let mut state = sample();
        state.initial_timestamp = TimePointSec::new(1_441_029_601);
        assert!(state.validate().is_err());
        // Exactly divisible is fine.
        state.initial_timestamp = TimePointSec::new(1_441_029_605);
        assert!(state.validate().is_ok());
    }

    #[test]
    fn validate_rejects_witness_counts() {
        let mut state = sample();
        state.initial_witness_candidates.clear();
        assert_eq!(
            state.validate().unwrap_err().what(),
            "Cannot start a chain with zero witnesses."
        );

        let mut state = sample();
        state.initial_active_witnesses = 2;
        assert!(state.validate().is_err());
        state.initial_active_witnesses = 1;
        assert!(state.validate().is_ok());

        let mut state = sample();
        state.immutable_parameters.min_witness_count = 4;
        assert_eq!(
            state.validate().unwrap_err().what(),
            "min_witness_count must be odd"
        );

        let mut state = sample();
        state.immutable_parameters.min_committee_member_count = 4;
        assert_eq!(
            state.validate().unwrap_err().what(),
            "min_committee_member_count must be odd"
        );
    }
}
