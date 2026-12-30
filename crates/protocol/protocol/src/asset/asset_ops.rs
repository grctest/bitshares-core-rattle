//! Asset operation types, ported from
//! `libraries/protocol/include/graphene/protocol/asset_ops.hpp` and
//! `libraries/protocol/asset_ops.cpp`.
//!
//! As in [`crate::asset::market`], the operations are plain structs with
//! inherent `fee_payer`, `validate` and `calculate_fee` methods; the
//! [`crate::core::base::BaseOperation`] implementations and dispatch live in
//! [`crate::core::operations`].
//!
//! `asset_issue_operation` lives in [`crate::core::operations`] because it
//! holds an `optional<memo_data>`, which depends on the ops layer above
//! `protocol-asset`. All operation payloads are present.
//!
//! ## Errors
//!
//! Where the C++ throws (`FC_ASSERT`, or a checked `safe` conversion), the
//! port returns `Result<_, fc_base::exception::Exception>`; the `validate`
//! methods keep the C++ names and order of checks.
//!
//! ## Helpers from other crates
//!
//! `calculate_data_fee` is `base_operation::calculate_data_fee` from
//! `operations.cpp` (protocol-core). It is ported here as a free function
//! because `asset_create_operation::calculate_fee` and
//! `asset_update_operation::calculate_fee` need it.
//!
//! TODO(protocol-core): replace it with the ported `base_operation` version
//! when protocol-core lands.

use std::io::{Read, Write};

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, check_max_depth};
use fc_io::raw::pack_size;
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack, check_depth};
use fc_io::varint::UnsignedInt;
use crate::types::config::{
    BLOCKCHAIN_PRECISION, DEFAULT_FORCE_SETTLEMENT_DELAY, DEFAULT_FORCE_SETTLEMENT_MAX_VOLUME,
    DEFAULT_FORCE_SETTLEMENT_OFFSET, DEFAULT_PRICE_FEED_LIFETIME, MAX_ASSET_SYMBOL_LENGTH,
    MAX_COLLATERAL_RATIO, MAX_SHARE_SUPPLY, MIN_ASSET_SYMBOL_LENGTH, MIN_COLLATERAL_RATIO,
};
use crate::types::ids::{AccountId, AccountKind, AssetId, AssetKind, ForceSettlementId};
use crate::types::object_id::{ObjectIdKind, TypedObjectId};
use crate::types::permissions::{
    ASSET_ISSUER_PERMISSION_DISABLE_BITS_MASK, ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK,
    ASSET_ISSUER_PERMISSION_MASK, DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
    NON_UIA_ONLY_ISSUER_PERMISSION_MASK, UIA_ASSET_ISSUER_PERMISSION_MASK,
};

use crate::asset::asset::{Asset, Price, PriceFeed, ShareType, assert_exception, mul_asset_price};
use crate::asset::ext::{Extension, ExtensionValue, Extensions};

/// `GRAPHENE_100_PERCENT`.
const ONE_HUNDRED_PERCENT: u16 = 10_000;

/// Define [`ExtensionValue`] for a struct whose fields are all `Option<T>`.
macro_rules! extension_value {
    ($ty:ty, $($index:expr => $field:ident),* $(,)?) => {
        impl ExtensionValue for $ty {
            const FIELD_NAMES: &'static [&'static str] = &[$(stringify!($field)),*];

            fn field_is_valid(&self, index: usize) -> bool {
                match index {
                    $($index => self.$field.is_some(),)*
                    _ => false,
                }
            }

            fn field_pack<W: Write + ?Sized>(
                &self,
                index: usize,
                stream: &mut W,
                depth: u32,
            ) -> Result<(), PackError> {
                match index {
                    $($index => {
                        if let Some(value) = &self.$field {
                            UnsignedInt($index as u64).pack(stream, depth)?;
                            value.pack(stream, depth)?;
                        }
                    })*
                    _ => {}
                }
                Ok(())
            }

            fn field_unpack<R: Read + ?Sized>(
                &mut self,
                index: usize,
                stream: &mut R,
                depth: u32,
            ) -> Result<(), PackError> {
                match index {
                    $($index => self.$field = Some(Unpack::unpack(stream, depth)?),)*
                    _ => {}
                }
                Ok(())
            }

            fn field_to_variant(
                &self,
                index: usize,
                max_depth: u32,
            ) -> Result<Option<Variant>, VariantError> {
                match index {
                    $($index => self.$field.to_variant(max_depth).map(Some),)*
                    _ => Ok(None),
                }
            }

            fn field_from_variant(
                &mut self,
                index: usize,
                value: &Variant,
                max_depth: u32,
            ) -> Result<(), VariantError> {
                match index {
                    $($index => self.$field = Some(FromVariant::from_variant(value, max_depth)?),)*
                    _ => {}
                }
                Ok(())
            }
        }
    };
}

/// A `flat_set` of one object id type.
///
/// The C++ uses `fc::flat_set<account_id_type>` and friends. A `BTreeSet`
/// would be the natural Rust equivalent, but `TypedObjectId`'s derived `Ord`
/// requires the marker kind to be `Ord`, and the kinds in `protocol-types`
/// are not. This keeps the elements sorted and unique by `instance`, which is
/// the full order within one id type, and implements the same operations.
///
/// TODO(protocol-types): switch to `BTreeSet<TypedObjectId<K>>` once the id
/// kinds implement the comparison traits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdSet<K: ObjectIdKind> {
    items: Vec<TypedObjectId<K>>,
}

impl<K: ObjectIdKind> Default for IdSet<K> {
    fn default() -> Self {
        IdSet { items: Vec::new() }
    }
}

impl<K: ObjectIdKind> IdSet<K> {
    /// An empty set.
    pub fn new() -> Self {
        IdSet::default()
    }

    /// The position of `id`, or where it would be inserted.
    fn position(&self, id: &TypedObjectId<K>) -> Result<usize, usize> {
        self.items
            .binary_search_by_key(&id.instance, |item| item.instance)
    }

    /// `insert`: `true` if the id was not present.
    pub fn insert(&mut self, id: TypedObjectId<K>) -> bool {
        match self.position(&id) {
            Ok(_) => false,
            Err(index) => {
                self.items.insert(index, id);
                true
            }
        }
    }

    /// `erase`: `true` if the id was present.
    pub fn remove(&mut self, id: &TypedObjectId<K>) -> bool {
        match self.position(id) {
            Ok(index) => {
                self.items.remove(index);
                true
            }
            Err(_) => false,
        }
    }

    /// `find(..) != end()`.
    pub fn contains(&self, id: &TypedObjectId<K>) -> bool {
        self.position(id).is_ok()
    }

    /// `size()`.
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// `empty()`.
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The ids in order.
    pub fn iter(&self) -> std::slice::Iter<'_, TypedObjectId<K>> {
        self.items.iter()
    }

    /// `clear()`.
    pub fn clear(&mut self) {
        self.items.clear();
    }
}

impl<K: ObjectIdKind> FromIterator<TypedObjectId<K>> for IdSet<K> {
    fn from_iter<I: IntoIterator<Item = TypedObjectId<K>>>(iter: I) -> Self {
        let mut set = IdSet::new();
        for id in iter {
            set.insert(id);
        }
        set
    }
}

impl<K: ObjectIdKind> Pack for IdSet<K> {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        UnsignedInt(self.items.len() as u64).pack(stream, child)?;
        for item in &self.items {
            item.pack(stream, child)?;
        }
        Ok(())
    }
}

impl<K: ObjectIdKind> Unpack for IdSet<K> {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let size = UnsignedInt::unpack(stream, child)?.0;
        let mut set = IdSet::new();
        for _ in 0..size {
            set.insert(TypedObjectId::<K>::unpack(stream, child)?);
        }
        Ok(set)
    }
}

impl<K: ObjectIdKind> ToVariant for IdSet<K> {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut items = Vec::with_capacity(self.items.len());
        for item in &self.items {
            items.push(item.to_variant(max_depth - 1)?);
        }
        Ok(Variant::Array(items))
    }
}

impl<K: ObjectIdKind> FromVariant for IdSet<K> {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let array = value.get_array()?;
        let mut set = IdSet::new();
        for item in array {
            set.insert(TypedObjectId::<K>::from_variant(item, max_depth - 1)?);
        }
        Ok(set)
    }
}

/// `base_operation::calculate_data_fee(bytes, price_per_kbyte)`.
///
/// TODO(protocol-core): this belongs to `base_operation` in `operations.cpp`.
pub fn calculate_data_fee(bytes: u64, price_per_kbyte: u64) -> Result<u64, Exception> {
    let result = (bytes as u128 * price_per_kbyte as u128) / 1024;
    if result > MAX_SHARE_SUPPLY as u128 {
        return Err(assert_exception(format!(
            "data fee {result} exceeds maximum share supply {MAX_SHARE_SUPPLY}"
        )));
    }
    Ok(result as u64)
}

/// `additional_asset_options_t`, `extension<additional_asset_options>`.
pub type AdditionalAssetOptionsT = Extension<AdditionalAssetOptions>;

/// `additional_asset_options`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AdditionalAssetOptions {
    pub reward_percent: Option<u16>,
    pub whitelist_market_fee_sharing: Option<IdSet<AccountKind>>,
    /// After BSIP81 this is the taker fee.
    pub taker_fee_percent: Option<u16>,
}

extension_value!(
    AdditionalAssetOptions,
    0 => reward_percent,
    1 => whitelist_market_fee_sharing,
    2 => taker_fee_percent,
);

crate::impl_reflected!(AdditionalAssetOptions {
    reward_percent,
    whitelist_market_fee_sharing,
    taker_fee_percent,
});

/// `asset_options`: options common to every asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssetOptions {
    pub max_supply: ShareType,
    /// Maker fee after BSIP81, in hundredths of a percent.
    pub market_fee_percent: u16,
    pub max_market_fee: ShareType,
    pub issuer_permissions: u16,
    pub flags: u16,
    pub core_exchange_rate: Price,
    pub whitelist_authorities: IdSet<AccountKind>,
    pub blacklist_authorities: IdSet<AccountKind>,
    pub whitelist_markets: IdSet<AssetKind>,
    pub blacklist_markets: IdSet<AssetKind>,
    pub description: String,
    pub extensions: Extension<AdditionalAssetOptions>,
}

impl Default for AssetOptions {
    fn default() -> Self {
        AssetOptions {
            max_supply: Safe::new(MAX_SHARE_SUPPLY),
            market_fee_percent: 0,
            max_market_fee: Safe::new(MAX_SHARE_SUPPLY),
            issuer_permissions: DEFAULT_UIA_ASSET_ISSUER_PERMISSION,
            flags: 0,
            core_exchange_rate: Price::new(
                Asset::default(),
                Asset::new(0, AssetId::new(1).expect("1.3.1 is a valid asset id")),
            ),
            whitelist_authorities: IdSet::new(),
            blacklist_authorities: IdSet::new(),
            whitelist_markets: IdSet::new(),
            blacklist_markets: IdSet::new(),
            description: String::new(),
            extensions: Extension::new(),
        }
    }
}

impl AssetOptions {
    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.max_supply <= 0 {
            return Err(assert_exception("max_supply must be positive"));
        }
        if self.max_supply > MAX_SHARE_SUPPLY {
            return Err(assert_exception("max_supply exceeds maximum share supply"));
        }
        if self.market_fee_percent > ONE_HUNDRED_PERCENT {
            return Err(assert_exception("market_fee_percent exceeds 100%"));
        }
        if let Some(taker) = self.extensions.value.taker_fee_percent {
            if taker > ONE_HUNDRED_PERCENT {
                return Err(assert_exception("taker_fee_percent exceeds 100%"));
            }
        }
        if self.max_market_fee < 0 || self.max_market_fee > MAX_SHARE_SUPPLY {
            return Err(assert_exception("max_market_fee is out of range"));
        }
        // No high bits whose meaning is unknown.
        if self.issuer_permissions & !ASSET_ISSUER_PERMISSION_MASK != 0 {
            return Err(assert_exception("unknown issuer permission bit"));
        }
        // The permission-only bits cannot be set in flags.
        if self.flags & crate::types::permissions::IssuerPermissions::GLOBAL_SETTLE != 0 {
            return Err(assert_exception(
                "Can not set global_settle flag, it is for issuer permission only",
            ));
        }
        // witness_fed and committee_fed cannot both be set.
        let fed = crate::types::permissions::IssuerPermissions::WITNESS_FED_ASSET
            | crate::types::permissions::IssuerPermissions::COMMITTEE_FED_ASSET;
        if self.flags & fed == fed {
            return Err(assert_exception(
                "witness_fed_asset and committee_fed_asset cannot both be set",
            ));
        }
        self.core_exchange_rate.validate(false)?;
        if self.core_exchange_rate.base.asset_id.instance != 0
            && self.core_exchange_rate.quote.asset_id.instance != 0
        {
            return Err(assert_exception(
                "one side of core_exchange_rate must be the core asset",
            ));
        }
        if (!self.whitelist_authorities.is_empty() || !self.blacklist_authorities.is_empty())
            && self.flags & crate::types::permissions::IssuerPermissions::WHITE_LIST == 0
        {
            return Err(assert_exception(
                "whitelist/blacklist authorities require the white_list flag",
            ));
        }
        for item in self.whitelist_markets.iter() {
            if self.blacklist_markets.contains(item) {
                return Err(assert_exception(
                    "a market cannot be both white- and blacklisted",
                ));
            }
        }
        for item in self.blacklist_markets.iter() {
            if self.whitelist_markets.contains(item) {
                return Err(assert_exception(
                    "a market cannot be both white- and blacklisted",
                ));
            }
        }
        if let Some(reward) = self.extensions.value.reward_percent {
            if reward > ONE_HUNDRED_PERCENT {
                return Err(assert_exception("reward_percent exceeds 100%"));
            }
        }
        Ok(())
    }

    /// `validate_flags(is_market_issued, allow_disable_collateral_bid)`.
    pub fn validate_flags(
        &self,
        is_market_issued: bool,
        allow_disable_collateral_bid: bool,
    ) -> Result<(), Exception> {
        use crate::types::permissions::IssuerPermissions;
        if self.flags & !ASSET_ISSUER_PERMISSION_MASK != 0 {
            return Err(assert_exception("Can not set an unknown bit in flags"));
        }
        if !allow_disable_collateral_bid
            && self.flags & IssuerPermissions::DISABLE_COLLATERAL_BIDDING != 0
        {
            return Err(assert_exception(
                "Can not set the 'disable_collateral_bidding' bit in flags between the core-2281 \
                 hardfork and the BSIP_48_75 hardfork",
            ));
        }
        // global_settle is checked in validate().
        if self.flags & IssuerPermissions::DISABLE_MCR_UPDATE != 0 {
            return Err(assert_exception(
                "Can not set disable_mcr_update flag, it is for issuer permission only",
            ));
        }
        if self.flags & IssuerPermissions::DISABLE_ICR_UPDATE != 0 {
            return Err(assert_exception(
                "Can not set disable_icr_update flag, it is for issuer permission only",
            ));
        }
        if self.flags & IssuerPermissions::DISABLE_MSSR_UPDATE != 0 {
            return Err(assert_exception(
                "Can not set disable_mssr_update flag, it is for issuer permission only",
            ));
        }
        if self.flags & IssuerPermissions::DISABLE_BSRM_UPDATE != 0 {
            return Err(assert_exception(
                "Can not set disable_bsrm_update flag, it is for issuer permission only",
            ));
        }
        if !is_market_issued && self.flags & !UIA_ASSET_ISSUER_PERMISSION_MASK != 0 {
            return Err(assert_exception(
                "Can not set a flag for bitassets only to UIA",
            ));
        }
        Ok(())
    }

    /// `get_enabled_issuer_permissions_mask()`.
    pub fn get_enabled_issuer_permissions_mask(&self) -> u16 {
        (self.issuer_permissions & ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK)
            | ((!self.issuer_permissions) & ASSET_ISSUER_PERMISSION_DISABLE_BITS_MASK)
    }
}

// `FC_REFLECT(asset_options, ...)`: the field order below is both the
// declaration order and the reflection order. `share_type` packs as an int64.

impl Pack for AssetOptions {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.max_supply.get().pack(stream, child)?;
        self.market_fee_percent.pack(stream, child)?;
        self.max_market_fee.get().pack(stream, child)?;
        self.issuer_permissions.pack(stream, child)?;
        self.flags.pack(stream, child)?;
        self.core_exchange_rate.pack(stream, child)?;
        self.whitelist_authorities.pack(stream, child)?;
        self.blacklist_authorities.pack(stream, child)?;
        self.whitelist_markets.pack(stream, child)?;
        self.blacklist_markets.pack(stream, child)?;
        self.description.pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for AssetOptions {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AssetOptions {
            max_supply: Safe::new(i64::unpack(stream, child)?),
            market_fee_percent: u16::unpack(stream, child)?,
            max_market_fee: Safe::new(i64::unpack(stream, child)?),
            issuer_permissions: u16::unpack(stream, child)?,
            flags: u16::unpack(stream, child)?,
            core_exchange_rate: Price::unpack(stream, child)?,
            whitelist_authorities: IdSet::unpack(stream, child)?,
            blacklist_authorities: IdSet::unpack(stream, child)?,
            whitelist_markets: IdSet::unpack(stream, child)?,
            blacklist_markets: IdSet::unpack(stream, child)?,
            description: String::unpack(stream, child)?,
            extensions: Extension::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AssetOptions {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("max_supply", Variant::Int64(self.max_supply.get()));
        object.push(
            "market_fee_percent",
            Variant::Uint64(self.market_fee_percent as u64),
        );
        object.push("max_market_fee", Variant::Int64(self.max_market_fee.get()));
        object.push(
            "issuer_permissions",
            Variant::Uint64(self.issuer_permissions as u64),
        );
        object.push("flags", Variant::Uint64(self.flags as u64));
        object.push(
            "core_exchange_rate",
            self.core_exchange_rate.to_variant(depth)?,
        );
        object.push(
            "whitelist_authorities",
            self.whitelist_authorities.to_variant(depth)?,
        );
        object.push(
            "blacklist_authorities",
            self.blacklist_authorities.to_variant(depth)?,
        );
        object.push(
            "whitelist_markets",
            self.whitelist_markets.to_variant(depth)?,
        );
        object.push(
            "blacklist_markets",
            self.blacklist_markets.to_variant(depth)?,
        );
        object.push("description", self.description.to_variant(depth)?);
        object.push("extensions", self.extensions.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for AssetOptions {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = AssetOptions::default();
        if let Some(item) = object.get("max_supply") {
            result.max_supply = Safe::new(item.as_int64()?);
        }
        if let Some(item) = object.get("market_fee_percent") {
            result.market_fee_percent = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("max_market_fee") {
            result.max_market_fee = Safe::new(item.as_int64()?);
        }
        if let Some(item) = object.get("issuer_permissions") {
            result.issuer_permissions = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("flags") {
            result.flags = u16::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("core_exchange_rate") {
            result.core_exchange_rate = Price::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("whitelist_authorities") {
            result.whitelist_authorities = IdSet::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("blacklist_authorities") {
            result.blacklist_authorities = IdSet::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("whitelist_markets") {
            result.whitelist_markets = IdSet::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("blacklist_markets") {
            result.blacklist_markets = IdSet::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("description") {
            result.description = String::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("extensions") {
            result.extensions = Extension::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `bitasset_options::black_swan_response_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum BlackSwanResponseType {
    /// All debt positions are closed.
    GlobalSettlement = 0,
    /// No debt position is closed; the settlement price is capped.
    NoSettlement = 1,
    /// Undercollateralized positions pay into a fund.
    IndividualSettlementToFund = 2,
    /// Undercollateralized positions pay into a limit order.
    IndividualSettlementToOrder = 3,
    /// The number of available response types.
    BsrmTypeCount = 4,
}

impl BlackSwanResponseType {
    /// The C++ cast from an integer, or `None` if it names no enumerator.
    pub fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(BlackSwanResponseType::GlobalSettlement),
            1 => Some(BlackSwanResponseType::NoSettlement),
            2 => Some(BlackSwanResponseType::IndividualSettlementToFund),
            3 => Some(BlackSwanResponseType::IndividualSettlementToOrder),
            4 => Some(BlackSwanResponseType::BsrmTypeCount),
            _ => None,
        }
    }

    /// The integer value, `static_cast<uint8_t>(value)`.
    pub fn as_u8(self) -> u8 {
        self as u8
    }
}

/// `bitasset_options::ext`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BitassetExt {
    /// BSIP-77: checked when creating or updating a debt position.
    pub initial_collateral_ratio: Option<u16>,
    /// BSIP-75.
    pub maintenance_collateral_ratio: Option<u16>,
    /// BSIP-75.
    pub maximum_short_squeeze_ratio: Option<u16>,
    /// BSIP-74.
    pub margin_call_fee_ratio: Option<u16>,
    /// BSIP-87.
    pub force_settle_fee_percent: Option<u16>,
    /// The raw `black_swan_response_method`; see
    /// [`BitassetOptions::get_black_swan_response_method`].
    pub black_swan_response_method: Option<u8>,
}

extension_value!(
    BitassetExt,
    0 => initial_collateral_ratio,
    1 => maintenance_collateral_ratio,
    2 => maximum_short_squeeze_ratio,
    3 => margin_call_fee_ratio,
    4 => force_settle_fee_percent,
    5 => black_swan_response_method,
);

crate::impl_reflected!(BitassetExt {
    initial_collateral_ratio,
    maintenance_collateral_ratio,
    maximum_short_squeeze_ratio,
    margin_call_fee_ratio,
    force_settle_fee_percent,
    black_swan_response_method,
});

/// `bitasset_options`: the configurable options of a market-issued asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BitassetOptions {
    pub feed_lifetime_sec: u32,
    pub minimum_feeds: u8,
    pub force_settlement_delay_sec: u32,
    pub force_settlement_offset_percent: u16,
    pub maximum_force_settlement_volume: u16,
    pub short_backing_asset: AssetId,
    pub extensions: Extension<BitassetExt>,
}

impl Default for BitassetOptions {
    fn default() -> Self {
        BitassetOptions {
            feed_lifetime_sec: DEFAULT_PRICE_FEED_LIFETIME,
            minimum_feeds: 1,
            force_settlement_delay_sec: DEFAULT_FORCE_SETTLEMENT_DELAY,
            force_settlement_offset_percent: DEFAULT_FORCE_SETTLEMENT_OFFSET as u16,
            maximum_force_settlement_volume: DEFAULT_FORCE_SETTLEMENT_MAX_VOLUME as u16,
            short_backing_asset: AssetId::default(),
            extensions: Extension::new(),
        }
    }
}

impl BitassetOptions {
    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.minimum_feeds == 0 {
            return Err(assert_exception("minimum_feeds must be positive"));
        }
        if self.force_settlement_offset_percent > ONE_HUNDRED_PERCENT {
            return Err(assert_exception(
                "force_settlement_offset_percent exceeds 100%",
            ));
        }
        if self.maximum_force_settlement_volume > ONE_HUNDRED_PERCENT {
            return Err(assert_exception(
                "maximum_force_settlement_volume exceeds 100%",
            ));
        }
        let ext = &self.extensions.value;
        if let Some(value) = ext.margin_call_fee_ratio {
            if value as u32 > MAX_COLLATERAL_RATIO {
                return Err(assert_exception(
                    "margin_call_fee_ratio exceeds maximum collateral ratio",
                ));
            }
        }
        for (name, value) in [
            ("initial_collateral_ratio", ext.initial_collateral_ratio),
            (
                "maintenance_collateral_ratio",
                ext.maintenance_collateral_ratio,
            ),
            (
                "maximum_short_squeeze_ratio",
                ext.maximum_short_squeeze_ratio,
            ),
        ] {
            if let Some(value) = value {
                if (value as u32) < MIN_COLLATERAL_RATIO {
                    return Err(assert_exception(format!(
                        "{name} is below the minimum collateral ratio"
                    )));
                }
                if (value as u32) > MAX_COLLATERAL_RATIO {
                    return Err(assert_exception(format!(
                        "{name} exceeds the maximum collateral ratio"
                    )));
                }
            }
        }
        if let Some(value) = ext.force_settle_fee_percent {
            if value > ONE_HUNDRED_PERCENT {
                return Err(assert_exception("force_settle_fee_percent exceeds 100%"));
            }
        }
        if let Some(value) = ext.black_swan_response_method {
            if value >= BlackSwanResponseType::BsrmTypeCount.as_u8() {
                return Err(assert_exception(format!(
                    "black_swan_response_method should be less than {}",
                    BlackSwanResponseType::BsrmTypeCount.as_u8()
                )));
            }
        }
        Ok(())
    }

    /// `get_black_swan_response_method()`.
    ///
    /// The C++ casts the stored `uint8_t` to the enum without checking it, so
    /// the raw value is returned; [`BlackSwanResponseType::from_u8`] names it
    /// when it is valid.
    pub fn get_black_swan_response_method(&self) -> u8 {
        match self.extensions.value.black_swan_response_method {
            None => BlackSwanResponseType::GlobalSettlement.as_u8(),
            Some(value) => value,
        }
    }
}

crate::impl_reflected!(BitassetOptions {
    feed_lifetime_sec,
    minimum_feeds,
    force_settlement_delay_sec,
    force_settlement_offset_percent,
    maximum_force_settlement_volume,
    short_backing_asset,
    extensions,
});

/// `is_valid_symbol(symbol)`.
///
/// Symbols contain `[A-Z0-9]` and at most one `.`, start with a letter and end
/// with a letter or digit. The C++ `std::locale::classic()` classification is
/// ASCII, so bytes above 0x7f are rejected.
pub fn is_valid_symbol(symbol: &str) -> bool {
    let bytes = symbol.as_bytes();
    if bytes.len() < MIN_ASSET_SYMBOL_LENGTH {
        return false;
    }
    if bytes.len() >= 3 && &bytes[0..3] == b"BIT" {
        return false;
    }
    if bytes.len() > MAX_ASSET_SYMBOL_LENGTH {
        return false;
    }
    if !bytes.first().is_some_and(|byte| byte.is_ascii_alphabetic()) {
        return false;
    }
    if !bytes
        .last()
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
    {
        return false;
    }
    let mut dot_already_present = false;
    for &byte in bytes {
        if byte.is_ascii_uppercase() || byte.is_ascii_digit() {
            continue;
        }
        if byte == b'.' {
            if dot_already_present {
                return false;
            }
            dot_already_present = true;
            continue;
        }
        return false;
    }
    true
}

/// `asset_create_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetCreateFeeParams {
    pub symbol3: u64,
    pub symbol4: u64,
    pub long_symbol: u64,
    pub price_per_kbyte: u32,
}

impl Default for AssetCreateFeeParams {
    fn default() -> Self {
        AssetCreateFeeParams {
            symbol3: 500_000 * BLOCKCHAIN_PRECISION,
            symbol4: 300_000 * BLOCKCHAIN_PRECISION,
            long_symbol: 5_000 * BLOCKCHAIN_PRECISION,
            price_per_kbyte: 10,
        }
    }
}

crate::impl_reflected!(AssetCreateFeeParams {
    symbol3,
    symbol4,
    long_symbol,
    price_per_kbyte,
});

/// `asset_global_settle_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetGlobalSettleFeeParams {
    pub fee: u64,
}

impl Default for AssetGlobalSettleFeeParams {
    fn default() -> Self {
        AssetGlobalSettleFeeParams {
            fee: 500 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `asset_settle_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetSettleFeeParams {
    pub fee: u64,
}

impl Default for AssetSettleFeeParams {
    fn default() -> Self {
        AssetSettleFeeParams {
            fee: 100 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `asset_settle_cancel_operation::fee_params_t`, empty because it is virtual.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetSettleCancelFeeParams {}

/// `asset_fund_fee_pool_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetFundFeePoolFeeParams {
    pub fee: u64,
}

impl Default for AssetFundFeePoolFeeParams {
    fn default() -> Self {
        AssetFundFeePoolFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `asset_update_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetUpdateFeeParams {
    pub fee: u64,
    pub price_per_kbyte: u32,
}

impl Default for AssetUpdateFeeParams {
    fn default() -> Self {
        AssetUpdateFeeParams {
            fee: 500 * BLOCKCHAIN_PRECISION,
            price_per_kbyte: 10,
        }
    }
}

/// `asset_update_bitasset_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetUpdateBitassetFeeParams {
    pub fee: u64,
}

impl Default for AssetUpdateBitassetFeeParams {
    fn default() -> Self {
        AssetUpdateBitassetFeeParams {
            fee: 500 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `asset_update_feed_producers_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetUpdateFeedProducersFeeParams {
    pub fee: u64,
}

impl Default for AssetUpdateFeedProducersFeeParams {
    fn default() -> Self {
        AssetUpdateFeedProducersFeeParams {
            fee: 500 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `asset_publish_feed_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetPublishFeedFeeParams {
    pub fee: u64,
}

impl Default for AssetPublishFeedFeeParams {
    fn default() -> Self {
        AssetPublishFeedFeeParams {
            fee: BLOCKCHAIN_PRECISION,
        }
    }
}

/// `asset_reserve_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetReserveFeeParams {
    pub fee: u64,
}

impl Default for AssetReserveFeeParams {
    fn default() -> Self {
        AssetReserveFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `asset_claim_fees_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetClaimFeesFeeParams {
    pub fee: u64,
}

impl Default for AssetClaimFeesFeeParams {
    fn default() -> Self {
        AssetClaimFeesFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `asset_claim_pool_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetClaimPoolFeeParams {
    pub fee: u64,
}

impl Default for AssetClaimPoolFeeParams {
    fn default() -> Self {
        AssetClaimPoolFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
        }
    }
}

/// `asset_update_issuer_operation::fee_params_t`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct AssetUpdateIssuerFeeParams {
    pub fee: u64,
}

impl Default for AssetUpdateIssuerFeeParams {
    fn default() -> Self {
        AssetUpdateIssuerFeeParams {
            fee: 20 * BLOCKCHAIN_PRECISION,
        }
    }
}

crate::impl_reflected!(AssetGlobalSettleFeeParams { fee });
crate::impl_reflected!(AssetSettleFeeParams { fee });
crate::impl_reflected!(AssetSettleCancelFeeParams {});
crate::impl_reflected!(AssetFundFeePoolFeeParams { fee });
crate::impl_reflected!(AssetUpdateFeeParams {
    fee,
    price_per_kbyte
});
crate::impl_reflected!(AssetUpdateBitassetFeeParams { fee });
crate::impl_reflected!(AssetUpdateFeedProducersFeeParams { fee });
crate::impl_reflected!(AssetPublishFeedFeeParams { fee });
crate::impl_reflected!(AssetReserveFeeParams { fee });
crate::impl_reflected!(AssetClaimFeesFeeParams { fee });
crate::impl_reflected!(AssetClaimPoolFeeParams { fee });
crate::impl_reflected!(AssetUpdateIssuerFeeParams { fee });

/// `asset_create_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetCreateOperation {
    pub fee: Asset,
    /// Signs and pays the fee; later may update the asset.
    pub issuer: AccountId,
    pub symbol: String,
    /// Digits after the decimal point, at most 12.
    pub precision: u8,
    pub common_options: AssetOptions,
    /// Must be set exactly for market-issued assets.
    pub bitasset_opts: Option<BitassetOptions>,
    pub is_prediction_market: bool,
    pub extensions: Extensions,
}

impl AssetCreateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        use crate::types::permissions::IssuerPermissions;

        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if !is_valid_symbol(&self.symbol) {
            return Err(assert_exception("invalid asset symbol"));
        }
        self.common_options.validate()?;
        // witness_fed_asset and committee_fed_asset are non-UIA permissions
        // and require bitasset_opts to be present.
        let fed = IssuerPermissions::WITNESS_FED_ASSET | IssuerPermissions::COMMITTEE_FED_ASSET;
        if self.common_options.issuer_permissions & fed != 0
        {
            if self.bitasset_opts.is_none() {
                return Err(assert_exception(
                    "bitasset options are required for witness_fed_asset or committee_fed_asset",
                ));
            }
        }
        if self.common_options.issuer_permissions & NON_UIA_ONLY_ISSUER_PERMISSION_MASK & !fed != 0
        {
            if self.bitasset_opts.is_none() {
                return Err(assert_exception(
                    "bitasset options are required for market-issued assets",
                ));
            }
        }
        if self.is_prediction_market {
            if self.bitasset_opts.is_none() {
                return Err(assert_exception(
                    "Cannot have a User-Issued Asset implement a prediction market.",
                ));
            }
            if self.common_options.issuer_permissions & IssuerPermissions::GLOBAL_SETTLE == 0 {
                return Err(assert_exception(
                    "prediction markets need the global_settle permission",
                ));
            }
            if self.common_options.issuer_permissions & IssuerPermissions::DISABLE_BSRM_UPDATE != 0
            {
                return Err(assert_exception(
                    "prediction markets can not disable the BSRM update",
                ));
            }
            let options = self.bitasset_opts.as_ref().expect("checked above");
            if options
                .extensions
                .value
                .black_swan_response_method
                .is_some()
            {
                return Err(assert_exception(
                    "Can not set black_swan_response_method for Prediction Markets",
                ));
            }
        }
        if let Some(options) = &self.bitasset_opts {
            options.validate()?;
        }

        let dummy = mul_asset_price(
            &Asset::new(1, AssetId::default()),
            &self.common_options.core_exchange_rate,
        )?;
        if dummy.asset_id != AssetId::new(1).expect("1.3.1 is valid") {
            return Err(assert_exception(
                "core_exchange_rate must involve asset 1.3.1",
            ));
        }
        if self.precision > 12 {
            return Err(assert_exception("precision must not exceed 12"));
        }
        Ok(())
    }

    /// `calculate_fee(params, sub_asset_creation_fee)`.
    pub fn calculate_fee(
        &self,
        param: &AssetCreateFeeParams,
        sub_asset_creation_fee: Option<u64>,
    ) -> Result<ShareType, Exception> {
        let mut core_fee_required = Safe::try_from_int(param.long_symbol)?;

        let use_sub = sub_asset_creation_fee.is_some() && self.symbol.contains('.');
        if use_sub {
            core_fee_required = Safe::try_from_int(sub_asset_creation_fee.expect("checked above"))?;
        } else {
            match self.symbol.len() {
                3 => core_fee_required = Safe::try_from_int(param.symbol3)?,
                4 => core_fee_required = Safe::try_from_int(param.symbol4)?,
                _ => {}
            }
        }

        // common_options contains several lists and a string: charge for size.
        let size = pack_size(self).map_err(|error| assert_exception(error.to_string()))? as u64;
        let data_fee = calculate_data_fee(size, param.price_per_kbyte as u64)?;
        core_fee_required = core_fee_required.checked_add(Safe::try_from_int(data_fee)?)?;

        Ok(core_fee_required)
    }
}

crate::impl_reflected!(AssetCreateOperation {
    fee,
    issuer,
    symbol,
    precision,
    common_options,
    bitasset_opts,
    is_prediction_market,
    extensions,
});

/// `asset_global_settle_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetGlobalSettleOperation {
    pub fee: Asset,
    /// Must equal the issuer of `asset_to_settle`.
    pub issuer: AccountId,
    pub asset_to_settle: AssetId,
    pub settle_price: Price,
    pub extensions: Extensions,
}

impl AssetGlobalSettleOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if self.asset_to_settle != self.settle_price.base.asset_id {
            return Err(assert_exception(
                "asset_to_settle must be the base asset of settle_price",
            ));
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &AssetGlobalSettleFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(AssetGlobalSettleOperation {
    fee,
    issuer,
    asset_to_settle,
    settle_price,
    extensions,
});

/// `asset_settle_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetSettleOperation {
    pub fee: Asset,
    /// Requests the settlement and pays the fee.
    pub account: AccountId,
    /// A market-issued asset amount.
    pub amount: Asset,
    pub extensions: Extensions,
}

impl AssetSettleOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if self.amount.amount < 0 {
            return Err(assert_exception("amount must not be negative"));
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &AssetSettleFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(AssetSettleOperation {
    fee,
    account,
    amount,
    extensions,
});

/// `asset_settle_cancel_operation`, a virtual operation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetSettleCancelOperation {
    pub fee: Asset,
    pub settlement: ForceSettlementId,
    /// Requests the settlement.
    pub account: AccountId,
    pub amount: Asset,
}

impl AssetSettleCancelOperation {
    /// The C++ constructor.
    pub fn new(settlement: ForceSettlementId, account: AccountId, amount: Asset) -> Self {
        AssetSettleCancelOperation {
            fee: Asset::default(),
            settlement,
            account,
            amount,
        }
    }

    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.account
    }

    /// `validate()`: a virtual operation.
    pub fn validate(&self) -> Result<(), Exception> {
        Err(assert_exception("Virtual operation"))
    }

    /// `calculate_fee`: virtual operations are free.
    pub fn calculate_fee(
        &self,
        _params: &AssetSettleCancelFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::new(0))
    }
}

crate::impl_reflected!(AssetSettleCancelOperation {
    fee,
    settlement,
    account,
    amount,
});

/// `asset_fund_fee_pool_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetFundFeePoolOperation {
    /// Paid in the core asset.
    pub fee: Asset,
    pub from_account: AccountId,
    pub asset_id: AssetId,
    /// In the core asset.
    pub amount: ShareType,
    pub extensions: Extensions,
}

impl AssetFundFeePoolOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.from_account
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if self.fee.asset_id != AssetId::default() {
            return Err(assert_exception("fee must be paid in the core asset"));
        }
        if self.amount <= 0 {
            return Err(assert_exception("amount must be positive"));
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &AssetFundFeePoolFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

impl Pack for AssetFundFeePoolOperation {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.fee.pack(stream, child)?;
        self.from_account.pack(stream, child)?;
        self.asset_id.pack(stream, child)?;
        self.amount.get().pack(stream, child)?;
        self.extensions.pack(stream, child)
    }
}

impl Unpack for AssetFundFeePoolOperation {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AssetFundFeePoolOperation {
            fee: Asset::unpack(stream, child)?,
            from_account: AccountId::unpack(stream, child)?,
            asset_id: AssetId::unpack(stream, child)?,
            amount: Safe::new(i64::unpack(stream, child)?),
            extensions: Extensions::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AssetFundFeePoolOperation {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = fc_base::variant_object::MutableVariantObject::new();
        object.push("fee", self.fee.to_variant(depth)?);
        object.push("from_account", self.from_account.to_variant(depth)?);
        object.push("asset_id", self.asset_id.to_variant(depth)?);
        object.push("amount", Variant::Int64(self.amount.get()));
        object.push("extensions", self.extensions.to_variant(depth)?);
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for AssetFundFeePoolOperation {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = AssetFundFeePoolOperation::default();
        if let Some(item) = object.get("fee") {
            result.fee = Asset::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("from_account") {
            result.from_account = AccountId::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("asset_id") {
            result.asset_id = AssetId::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("amount") {
            result.amount = Safe::new(item.as_int64()?);
        }
        if let Some(item) = object.get("extensions") {
            result.extensions = Extensions::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `asset_update_operation::ext`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetUpdateExt {
    /// BSIP48: a new precision, allowed when there is no supply.
    pub new_precision: Option<u8>,
    /// BSIP48: skip the core exchange rate update.
    pub skip_core_exchange_rate: Option<bool>,
}

extension_value!(
    AssetUpdateExt,
    0 => new_precision,
    1 => skip_core_exchange_rate,
);

crate::impl_reflected!(AssetUpdateExt {
    new_precision,
    skip_core_exchange_rate,
});

/// `asset_update_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetUpdateOperation {
    pub fee: Asset,
    pub issuer: AccountId,
    pub asset_to_update: AssetId,
    /// A new issuer, if any.
    pub new_issuer: Option<AccountId>,
    pub new_options: AssetOptions,
    pub extensions: Extension<AssetUpdateExt>,
}

impl AssetUpdateOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if let Some(new_issuer) = self.new_issuer {
            if self.issuer == new_issuer {
                return Err(assert_exception("new issuer must differ from issuer"));
            }
        }
        self.new_options.validate()?;

        let dummy = mul_asset_price(
            &Asset::new(1, self.asset_to_update),
            &self.new_options.core_exchange_rate,
        )?;
        if dummy.asset_id != AssetId::default() {
            return Err(assert_exception(
                "core_exchange_rate must involve the core asset",
            ));
        }

        if let Some(precision) = self.extensions.value.new_precision {
            if precision > 12 {
                return Err(assert_exception("precision must not exceed 12"));
            }
        }
        if let Some(skip) = self.extensions.value.skip_core_exchange_rate {
            if !skip {
                return Err(assert_exception(
                    "If skip_core_exchange_rate is specified, it can only be true",
                ));
            }
        }
        Ok(())
    }

    /// `calculate_fee(params)`.
    pub fn calculate_fee(&self, params: &AssetUpdateFeeParams) -> Result<ShareType, Exception> {
        let size = pack_size(self).map_err(|error| assert_exception(error.to_string()))? as u64;
        let data_fee = calculate_data_fee(size, params.price_per_kbyte as u64)?;
        let fee = Safe::try_from_int(params.fee)?;
        Ok(fee.checked_add(Safe::try_from_int(data_fee)?)?)
    }
}

crate::impl_reflected!(AssetUpdateOperation {
    fee,
    issuer,
    asset_to_update,
    new_issuer,
    new_options,
    extensions,
});

/// `asset_update_bitasset_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetUpdateBitassetOperation {
    pub fee: Asset,
    pub issuer: AccountId,
    pub asset_to_update: AssetId,
    pub new_options: BitassetOptions,
    pub extensions: Extensions,
}

impl AssetUpdateBitassetOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        self.new_options.validate()
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &AssetUpdateBitassetFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(AssetUpdateBitassetOperation {
    fee,
    issuer,
    asset_to_update,
    new_options,
    extensions,
});

/// `asset_update_feed_producers_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetUpdateFeedProducersOperation {
    pub fee: Asset,
    pub issuer: AccountId,
    pub asset_to_update: AssetId,
    pub new_feed_producers: IdSet<AccountKind>,
    pub extensions: Extensions,
}

impl AssetUpdateFeedProducersOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &AssetUpdateFeedProducersFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(AssetUpdateFeedProducersOperation {
    fee,
    issuer,
    asset_to_update,
    new_feed_producers,
    extensions,
});

/// `asset_publish_feed_operation::ext`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetPublishFeedExt {
    /// BSIP77: feed producers can feed the ICR too.
    pub initial_collateral_ratio: Option<u16>,
}

extension_value!(AssetPublishFeedExt, 0 => initial_collateral_ratio);

crate::impl_reflected!(AssetPublishFeedExt {
    initial_collateral_ratio
});

/// `asset_publish_feed_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetPublishFeedOperation {
    /// Paid by the publisher.
    pub fee: Asset,
    pub publisher: AccountId,
    /// The asset the feed is for.
    pub asset_id: AssetId,
    pub feed: PriceFeed,
    pub extensions: Extension<AssetPublishFeedExt>,
}

impl AssetPublishFeedOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.publisher
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        self.feed.validate()?;

        if !self.feed.core_exchange_rate.is_null() {
            self.feed.core_exchange_rate.validate(false)?;
        }
        if !self.feed.settlement_price.is_null() && !self.feed.core_exchange_rate.is_null() {
            if self.feed.settlement_price.base.asset_id
                != self.feed.core_exchange_rate.base.asset_id
            {
                return Err(assert_exception(
                    "settlement price and core exchange rate must have the same base asset",
                ));
            }
        }

        if self.feed.settlement_price.is_null() {
            return Err(assert_exception("settlement price must not be null"));
        }
        if self.feed.core_exchange_rate.is_null() {
            return Err(assert_exception("core exchange rate must not be null"));
        }
        if !self.feed.is_for(self.asset_id) {
            return Err(assert_exception("feed is for another asset"));
        }

        if let Some(icr) = self.extensions.value.initial_collateral_ratio {
            if (icr as u32) < MIN_COLLATERAL_RATIO {
                return Err(assert_exception(
                    "initial_collateral_ratio is below the minimum",
                ));
            }
            if (icr as u32) > MAX_COLLATERAL_RATIO {
                return Err(assert_exception(
                    "initial_collateral_ratio exceeds the maximum",
                ));
            }
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &AssetPublishFeedFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(AssetPublishFeedOperation {
    fee,
    publisher,
    asset_id,
    feed,
    extensions,
});

/// `asset_reserve_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetReserveOperation {
    pub fee: Asset,
    pub payer: AccountId,
    pub amount_to_reserve: Asset,
    pub extensions: Extensions,
}

impl AssetReserveOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.payer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if self.amount_to_reserve.amount > MAX_SHARE_SUPPLY {
            return Err(assert_exception(
                "amount_to_reserve exceeds maximum share supply",
            ));
        }
        if self.amount_to_reserve.amount <= 0 {
            return Err(assert_exception("amount_to_reserve must be positive"));
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &AssetReserveFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(AssetReserveOperation {
    fee,
    payer,
    amount_to_reserve,
    extensions,
});

/// `asset_claim_fees_operation::additional_options_type`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetClaimFeesOptions {
    /// The asset to claim fees from, when it is not the claimed amount's.
    pub claim_from_asset_id: Option<AssetId>,
}

extension_value!(AssetClaimFeesOptions, 0 => claim_from_asset_id);

crate::impl_reflected!(AssetClaimFeesOptions {
    claim_from_asset_id
});

/// `asset_claim_fees_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetClaimFeesOperation {
    pub fee: Asset,
    /// Must match the issuer of the asset the fees are claimed from.
    pub issuer: AccountId,
    pub amount_to_claim: Asset,
    pub extensions: Extension<AssetClaimFeesOptions>,
}

impl AssetClaimFeesOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if self.amount_to_claim.amount <= 0 {
            return Err(assert_exception("amount_to_claim must be positive"));
        }
        if let Some(asset_id) = self.extensions.value.claim_from_asset_id {
            if asset_id == self.amount_to_claim.asset_id {
                return Err(assert_exception(
                    "claim_from_asset_id must differ from amount_to_claim's asset",
                ));
            }
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &AssetClaimFeesFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(AssetClaimFeesOperation {
    fee,
    issuer,
    amount_to_claim,
    extensions,
});

/// `asset_update_issuer_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetUpdateIssuerOperation {
    pub fee: Asset,
    pub issuer: AccountId,
    pub asset_to_update: AssetId,
    pub new_issuer: AccountId,
    pub extensions: Extensions,
}

impl AssetUpdateIssuerOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if self.issuer == self.new_issuer {
            return Err(assert_exception("new issuer must differ from issuer"));
        }
        Ok(())
    }

    /// `get_required_owner_authorities(a)`: the issuer is required.
    pub fn get_required_owner_authorities(&self) -> IdSet<AccountKind> {
        IdSet::from_iter([self.issuer])
    }

    /// `get_required_active_authorities(a)`: nothing extra.
    pub fn get_required_active_authorities(&self) -> IdSet<AccountKind> {
        IdSet::new()
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(
        &self,
        params: &AssetUpdateIssuerFeeParams,
    ) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(AssetUpdateIssuerOperation {
    fee,
    issuer,
    asset_to_update,
    new_issuer,
    extensions,
});

/// `asset_claim_pool_operation`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetClaimPoolOperation {
    pub fee: Asset,
    pub issuer: AccountId,
    /// `fee.asset_id` must differ from it.
    pub asset_id: AssetId,
    /// The core asset.
    pub amount_to_claim: Asset,
    pub extensions: Extensions,
}

impl AssetClaimPoolOperation {
    /// `fee_payer()`.
    pub fn fee_payer(&self) -> AccountId {
        self.issuer
    }

    /// `validate()`.
    pub fn validate(&self) -> Result<(), Exception> {
        if self.fee.amount < 0 {
            return Err(assert_exception("fee must not be negative"));
        }
        if self.fee.asset_id == self.asset_id {
            return Err(assert_exception(
                "fee asset must differ from the pool asset",
            ));
        }
        if self.amount_to_claim.amount <= 0 {
            return Err(assert_exception("amount_to_claim must be positive"));
        }
        if self.amount_to_claim.asset_id != AssetId::default() {
            return Err(assert_exception(
                "amount_to_claim must be in the core asset",
            ));
        }
        Ok(())
    }

    /// The base `calculate_fee`.
    pub fn calculate_fee(&self, params: &AssetClaimPoolFeeParams) -> Result<ShareType, Exception> {
        Ok(Safe::try_from_int(params.fee)?)
    }
}

crate::impl_reflected!(AssetClaimPoolOperation {
    fee,
    issuer,
    asset_id,
    amount_to_claim,
    extensions,
});

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::variant::to_variant;
    use fc_io::raw::{pack, unpack};
    use crate::types::config::MAX_SHARE_SUPPLY;

    fn aid(instance: u64) -> AssetId {
        AssetId::new(instance).unwrap()
    }

    fn account(instance: u64) -> AccountId {
        AccountId::new(instance).unwrap()
    }

    fn asset(amount: i64, id: u64) -> Asset {
        Asset::new(amount, aid(id))
    }

    #[test]
    fn valid_symbols() {
        assert!(is_valid_symbol("ABC"));
        assert!(!is_valid_symbol("A1"));
        assert!(is_valid_symbol("USD"));
        assert!(is_valid_symbol("ABC.1"));
        assert!(is_valid_symbol("A.B2"));
        assert!(!is_valid_symbol(""));
        assert!(!is_valid_symbol("AB"));
        assert!(!is_valid_symbol("BIT"));
        assert!(!is_valid_symbol("BITCOIN"));
        assert!(!is_valid_symbol("1ABC"));
        assert!(!is_valid_symbol("ABC."));
        assert!(!is_valid_symbol("abc"));
        assert!(!is_valid_symbol("A-B"));
        assert!(!is_valid_symbol("A.B.C"));
        assert!(!is_valid_symbol("A_BC"));
        assert!(!is_valid_symbol("ABCDEFGHIJKLMNOPQ"));
        assert!(!is_valid_symbol("é"));
    }

    #[test]
    fn data_fee_matches_the_cpp() {
        assert_eq!(calculate_data_fee(1024, 10).unwrap(), 10);
        assert_eq!(calculate_data_fee(2048, 10).unwrap(), 20);
        assert_eq!(calculate_data_fee(1, 10).unwrap(), 0);
        assert_eq!(
            calculate_data_fee(u64::MAX, u64::MAX).unwrap_err().kind(),
            fc_base::exception::ExceptionKind::Assert
        );
    }

    fn valid_options() -> AssetOptions {
        let mut options = AssetOptions::default();
        options.core_exchange_rate = Price::new(asset(1, 0), asset(1, 1));
        options
    }

    #[test]
    fn asset_options_default_and_validation() {
        // The C++ default core exchange rate has zero amounts, so a default
        // asset_options does not validate until the rate is set.
        let default = AssetOptions::default();
        assert!(default.validate().is_err());
        assert_eq!(default.max_supply.get(), MAX_SHARE_SUPPLY);
        assert_eq!(default.max_market_fee.get(), MAX_SHARE_SUPPLY);
        assert_eq!(default.issuer_permissions, 0x004f);
        assert_eq!(default.core_exchange_rate.base.asset_id.instance, 0);
        assert_eq!(default.core_exchange_rate.quote.asset_id.instance, 1);
        assert_eq!(default.get_enabled_issuer_permissions_mask(), 0xfe4f);

        let options = valid_options();
        options.validate().unwrap();

        let mut bad = options.clone();
        bad.max_supply = Safe::new(0);
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.max_supply = Safe::new(MAX_SHARE_SUPPLY + 1);
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.market_fee_percent = 10_001;
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.extensions.value.taker_fee_percent = Some(10_001);
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.max_market_fee = Safe::new(-1);
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.flags = crate::types::permissions::IssuerPermissions::GLOBAL_SETTLE;
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.flags = crate::types::permissions::IssuerPermissions::WITNESS_FED_ASSET
            | crate::types::permissions::IssuerPermissions::COMMITTEE_FED_ASSET;
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.core_exchange_rate = Price::new(asset(0, 0), asset(1, 2));
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.whitelist_authorities.insert(account(1));
        assert!(bad.validate().is_err());
        bad.flags |= crate::types::permissions::IssuerPermissions::WHITE_LIST;
        bad.validate().unwrap();
        let mut bad = options.clone();
        bad.whitelist_markets.insert(aid(1));
        bad.blacklist_markets.insert(aid(1));
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.extensions.value.reward_percent = Some(10_001);
        assert!(bad.validate().is_err());
    }

    #[test]
    fn asset_options_flags() {
        let mut options = AssetOptions::default();
        options.validate_flags(false, true).unwrap();
        options.flags = crate::types::permissions::IssuerPermissions::DISABLE_MCR_UPDATE;
        assert!(options.validate_flags(true, true).is_err());
        options.flags = crate::types::permissions::IssuerPermissions::DISABLE_ICR_UPDATE;
        assert!(options.validate_flags(true, true).is_err());
        options.flags = crate::types::permissions::IssuerPermissions::DISABLE_MSSR_UPDATE;
        assert!(options.validate_flags(true, true).is_err());
        options.flags = crate::types::permissions::IssuerPermissions::DISABLE_BSRM_UPDATE;
        assert!(options.validate_flags(true, true).is_err());
        options.flags = crate::types::permissions::IssuerPermissions::DISABLE_COLLATERAL_BIDDING;
        options.validate_flags(true, true).unwrap();
        assert!(options.validate_flags(true, false).is_err());
        options.flags = crate::types::permissions::IssuerPermissions::GLOBAL_SETTLE;
        // A bitasset-only flag is rejected for a UIA.
        assert!(options.validate_flags(false, true).is_err());
        options.validate_flags(true, true).unwrap();
    }

    #[test]
    fn asset_options_serialization() {
        let options = AssetOptions::default();
        let bytes = pack(&options).unwrap();
        assert_eq!(unpack::<AssetOptions>(&bytes).unwrap(), options);
        // max_supply, max_market_fee are int64; permissions and flags u16.
        assert_eq!(&bytes[..8], &MAX_SHARE_SUPPLY.to_le_bytes());
        assert_eq!(&bytes[8..10], &[0, 0]); // market fee percent
        let variant = to_variant(&options, 200).unwrap();
        assert_eq!(AssetOptions::from_variant(&variant, 200).unwrap(), options);
        let object = variant.get_object().unwrap();
        assert_eq!(
            object.index("max_supply").unwrap().as_int64().unwrap(),
            MAX_SHARE_SUPPLY
        );
    }

    #[test]
    fn bitasset_options_default_and_validation() {
        let options = BitassetOptions::default();
        options.validate().unwrap();
        assert_eq!(options.feed_lifetime_sec, 86_400);
        assert_eq!(options.minimum_feeds, 1);
        assert_eq!(options.force_settlement_delay_sec, 86_400);
        assert_eq!(options.force_settlement_offset_percent, 0);
        assert_eq!(options.maximum_force_settlement_volume, 2_000);
        assert_eq!(options.get_black_swan_response_method(), 0);

        let mut bad = options.clone();
        bad.minimum_feeds = 0;
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.force_settlement_offset_percent = 10_001;
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.maximum_force_settlement_volume = 10_001;
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.extensions.value.margin_call_fee_ratio = Some((MAX_COLLATERAL_RATIO + 1) as u16);
        assert!(bad.validate().is_err());
        let setters: [fn(&mut BitassetOptions); 3] = [
            |o| o.extensions.value.initial_collateral_ratio = Some(1000),
            |o| o.extensions.value.maintenance_collateral_ratio = Some(0),
            |o| o.extensions.value.maximum_short_squeeze_ratio = Some(32_001),
        ];
        for set in setters {
            let mut bad = options.clone();
            set(&mut bad);
            assert!(bad.validate().is_err());
        }
        let mut bad = options.clone();
        bad.extensions.value.force_settle_fee_percent = Some(10_001);
        assert!(bad.validate().is_err());
        let mut bad = options.clone();
        bad.extensions.value.black_swan_response_method = Some(4);
        assert!(bad.validate().is_err());
        bad.extensions.value.black_swan_response_method = Some(3);
        bad.validate().unwrap();
        assert_eq!(bad.get_black_swan_response_method(), 3);
        assert_eq!(
            BlackSwanResponseType::from_u8(2),
            Some(BlackSwanResponseType::IndividualSettlementToFund)
        );
        assert_eq!(BlackSwanResponseType::from_u8(9), None);
    }

    #[test]
    fn bitasset_options_serialization() {
        let options = BitassetOptions::default();
        let bytes = pack(&options).unwrap();
        assert_eq!(unpack::<BitassetOptions>(&bytes).unwrap(), options);
        let variant = to_variant(&options, 200).unwrap();
        assert_eq!(
            BitassetOptions::from_variant(&variant, 200).unwrap(),
            options
        );

        let mut options = BitassetOptions::default();
        options.extensions.value.initial_collateral_ratio = Some(2000);
        options.extensions.value.black_swan_response_method = Some(1);
        let bytes = pack(&options).unwrap();
        assert_eq!(unpack::<BitassetOptions>(&bytes).unwrap(), options);
    }

    #[test]
    fn asset_create_validation() {
        let mut op = AssetCreateOperation::default();
        op.symbol = "ABC".to_string();
        op.common_options.core_exchange_rate = Price::new(asset(1, 0), asset(1, 1));
        op.validate().unwrap();

        op.symbol = "bad".to_string();
        assert!(op.validate().is_err());
        op.symbol = "ABC".to_string();
        op.precision = 13;
        assert!(op.validate().is_err());
        op.precision = 12;
        op.validate().unwrap();
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
    }

    #[test]
    fn asset_create_prediction_market_checks() {
        use crate::types::permissions::IssuerPermissions;
        let mut op = AssetCreateOperation::default();
        op.symbol = "ABC".to_string();
        op.common_options.core_exchange_rate = Price::new(asset(1, 0), asset(1, 1));
        op.is_prediction_market = true;
        assert!(op.validate().is_err());
        op.bitasset_opts = Some(BitassetOptions::default());
        assert!(op.validate().is_err());
        op.common_options.issuer_permissions |= IssuerPermissions::GLOBAL_SETTLE;
        op.validate().unwrap();
        op.bitasset_opts
            .as_mut()
            .unwrap()
            .extensions
            .value
            .black_swan_response_method = Some(0);
        assert!(op.validate().is_err());
        op.bitasset_opts
            .as_mut()
            .unwrap()
            .extensions
            .value
            .black_swan_response_method = None;
        op.common_options.issuer_permissions |= IssuerPermissions::DISABLE_BSRM_UPDATE;
        assert!(op.validate().is_err());
        op.common_options.issuer_permissions &= !IssuerPermissions::DISABLE_BSRM_UPDATE;
        op.validate().unwrap();
    }

    #[test]
    fn asset_create_fee() {
        let mut op = AssetCreateOperation::default();
        op.symbol = "ABC".to_string();
        let params = AssetCreateFeeParams::default();
        let fee = op.calculate_fee(&params, None).unwrap();
        // symbol3 plus the data fee of an empty-ish operation.
        assert!(fee.get() >= params.symbol3 as i64);
        op.symbol = "ABCD".to_string();
        let fee4 = op.calculate_fee(&params, None).unwrap();
        assert!(fee4.get() >= params.symbol4 as i64);
        op.symbol = "ABCDE".to_string();
        let fee5 = op.calculate_fee(&params, None).unwrap();
        assert!(fee5.get() >= params.long_symbol as i64);
        op.symbol = "A.B".to_string();
        let sub = op.calculate_fee(&params, Some(7)).unwrap();
        assert!(sub.get() >= 7);
        // A sub-asset fee is ignored without a dot.
        op.symbol = "ABC".to_string();
        let plain = op.calculate_fee(&params, Some(7)).unwrap();
        assert!(plain.get() >= params.symbol3 as i64);

        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<AssetCreateOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            AssetCreateOperation::from_variant(&variant, 200).unwrap(),
            op
        );
    }

    #[test]
    fn asset_update_validation() {
        let mut op = AssetUpdateOperation::default();
        op.asset_to_update = aid(1);
        op.new_options.core_exchange_rate = Price::new(asset(1, 1), asset(1, 0));
        op.validate().unwrap();
        op.new_issuer = Some(op.issuer);
        assert!(op.validate().is_err());
        op.new_issuer = Some(account(1));
        op.validate().unwrap();
        op.extensions.value.new_precision = Some(13);
        assert!(op.validate().is_err());
        op.extensions.value.new_precision = Some(12);
        op.extensions.value.skip_core_exchange_rate = Some(false);
        assert!(op.validate().is_err());
        op.extensions.value.skip_core_exchange_rate = Some(true);
        op.validate().unwrap();
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
    }

    #[test]
    fn asset_update_fee() {
        let op = AssetUpdateOperation::default();
        let params = AssetUpdateFeeParams::default();
        let fee = op.calculate_fee(&params).unwrap();
        assert!(fee.get() >= params.fee as i64);
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<AssetUpdateOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            AssetUpdateOperation::from_variant(&variant, 200).unwrap(),
            op
        );
    }

    #[test]
    fn asset_publish_feed_validation() {
        let mut op = AssetPublishFeedOperation::default();
        assert!(op.validate().is_err());
        op.feed.settlement_price = Price::new(asset(1, 1), asset(1, 2));
        op.feed.core_exchange_rate = Price::new(asset(1, 1), asset(2, 2));
        op.asset_id = aid(1);
        op.validate().unwrap();
        op.asset_id = aid(2);
        assert!(op.validate().is_err());
        op.asset_id = aid(1);
        op.extensions.value.initial_collateral_ratio = Some(1000);
        assert!(op.validate().is_err());
        op.extensions.value.initial_collateral_ratio = Some(2000);
        op.validate().unwrap();
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());

        // settlement_price and core_exchange_rate must share a base asset.
        let mut op = AssetPublishFeedOperation::default();
        op.feed.settlement_price = Price::new(asset(1, 1), asset(1, 2));
        op.feed.core_exchange_rate = Price::new(asset(1, 3), asset(2, 2));
        op.asset_id = aid(1);
        assert!(op.validate().is_err());
    }

    #[test]
    fn asset_publish_feed_serialization() {
        let mut op = AssetPublishFeedOperation::default();
        op.feed.settlement_price = Price::new(asset(1, 1), asset(1, 2));
        op.feed.core_exchange_rate = Price::new(asset(1, 1), asset(2, 2));
        op.asset_id = aid(1);
        op.extensions.value.initial_collateral_ratio = Some(2000);
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<AssetPublishFeedOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            AssetPublishFeedOperation::from_variant(&variant, 200).unwrap(),
            op
        );
    }

    #[test]
    fn asset_settle_operations() {
        let mut op = AssetSettleOperation::default();
        op.amount = asset(-1, 1);
        assert!(op.validate().is_err());
        op.amount = asset(0, 1);
        op.validate().unwrap();
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
        op.fee = asset(9, 0);
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<AssetSettleOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            AssetSettleOperation::from_variant(&variant, 200).unwrap(),
            op
        );

        let cancel = AssetSettleCancelOperation::new(
            ForceSettlementId::new(2).unwrap(),
            account(3),
            asset(4, 5),
        );
        assert!(cancel.validate().is_err());
        assert_eq!(cancel.fee_payer(), account(3));
        let bytes = pack(&cancel).unwrap();
        assert_eq!(
            unpack::<AssetSettleCancelOperation>(&bytes).unwrap(),
            cancel
        );
        let variant = to_variant(&cancel, 200).unwrap();
        assert_eq!(
            AssetSettleCancelOperation::from_variant(&variant, 200).unwrap(),
            cancel
        );
    }

    #[test]
    fn asset_global_settle_validation() {
        let mut op = AssetGlobalSettleOperation::default();
        op.asset_to_settle = aid(1);
        op.settle_price = Price::new(asset(1, 1), asset(1, 2));
        op.validate().unwrap();
        op.asset_to_settle = aid(2);
        assert!(op.validate().is_err());
        op.asset_to_settle = aid(1);
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
        op.fee = asset(1, 0);
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<AssetGlobalSettleOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            AssetGlobalSettleOperation::from_variant(&variant, 200).unwrap(),
            op
        );
    }

    #[test]
    fn asset_fund_fee_pool() {
        let mut op = AssetFundFeePoolOperation::default();
        op.amount = Safe::new(1);
        op.validate().unwrap();
        op.amount = Safe::new(0);
        assert!(op.validate().is_err());
        op.amount = Safe::new(1);
        op.fee = asset(1, 1);
        assert!(op.validate().is_err());
        op.fee = asset(1, 0);
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<AssetFundFeePoolOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            AssetFundFeePoolOperation::from_variant(&variant, 200).unwrap(),
            op
        );
    }

    #[test]
    fn asset_reserve_validation() {
        let mut op = AssetReserveOperation::default();
        op.amount_to_reserve = asset(1, 1);
        op.validate().unwrap();
        op.amount_to_reserve = asset(0, 1);
        assert!(op.validate().is_err());
        op.amount_to_reserve = asset(MAX_SHARE_SUPPLY + 1, 1);
        assert!(op.validate().is_err());
        op.amount_to_reserve = asset(1, 1);
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
        op.fee = asset(1, 0);
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<AssetReserveOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            AssetReserveOperation::from_variant(&variant, 200).unwrap(),
            op
        );
    }

    #[test]
    fn asset_claim_fees_and_pool() {
        let mut op = AssetClaimFeesOperation::default();
        op.amount_to_claim = asset(1, 1);
        op.validate().unwrap();
        op.extensions.value.claim_from_asset_id = Some(aid(1));
        assert!(op.validate().is_err());
        op.extensions.value.claim_from_asset_id = Some(aid(2));
        op.validate().unwrap();
        op.amount_to_claim = asset(0, 1);
        assert!(op.validate().is_err());
        op.amount_to_claim = asset(1, 1);
        op.fee = asset(-1, 0);
        assert!(op.validate().is_err());
        op.fee = asset(1, 0);
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<AssetClaimFeesOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            AssetClaimFeesOperation::from_variant(&variant, 200).unwrap(),
            op
        );

        let mut pool = AssetClaimPoolOperation::default();
        pool.amount_to_claim = asset(1, 0);
        pool.asset_id = aid(1);
        pool.validate().unwrap();
        pool.asset_id = aid(0);
        assert!(pool.validate().is_err());
        pool.asset_id = aid(1);
        pool.fee = asset(1, 1);
        assert!(pool.validate().is_err());
        pool.fee = asset(1, 2);
        pool.amount_to_claim = asset(1, 2);
        assert!(pool.validate().is_err());
        pool.amount_to_claim = asset(1, 0);
        pool.validate().unwrap();
        let bytes = pack(&pool).unwrap();
        assert_eq!(unpack::<AssetClaimPoolOperation>(&bytes).unwrap(), pool);
        let variant = to_variant(&pool, 200).unwrap();
        assert_eq!(
            AssetClaimPoolOperation::from_variant(&variant, 200).unwrap(),
            pool
        );
    }

    #[test]
    fn asset_update_issuer_and_bitasset() {
        let mut op = AssetUpdateIssuerOperation::default();
        assert!(op.validate().is_err());
        op.new_issuer = account(2);
        op.validate().unwrap();
        assert_eq!(
            op.get_required_owner_authorities(),
            IdSet::from_iter([op.issuer])
        );
        assert!(op.get_required_active_authorities().is_empty());
        let bytes = pack(&op).unwrap();
        assert_eq!(unpack::<AssetUpdateIssuerOperation>(&bytes).unwrap(), op);
        let variant = to_variant(&op, 200).unwrap();
        assert_eq!(
            AssetUpdateIssuerOperation::from_variant(&variant, 200).unwrap(),
            op
        );

        let mut update = AssetUpdateBitassetOperation::default();
        update.validate().unwrap();
        update.new_options.minimum_feeds = 0;
        assert!(update.validate().is_err());
        update.new_options.minimum_feeds = 1;
        update.fee = asset(-1, 0);
        assert!(update.validate().is_err());
        update.fee = asset(1, 0);
        let bytes = pack(&update).unwrap();
        assert_eq!(
            unpack::<AssetUpdateBitassetOperation>(&bytes).unwrap(),
            update
        );

        let mut producers = AssetUpdateFeedProducersOperation::default();
        producers.new_feed_producers.insert(account(1));
        producers.validate().unwrap();
        producers.fee = asset(-1, 0);
        assert!(producers.validate().is_err());
        producers.fee = asset(1, 0);
        let bytes = pack(&producers).unwrap();
        assert_eq!(
            unpack::<AssetUpdateFeedProducersOperation>(&bytes).unwrap(),
            producers
        );
    }

    #[test]
    fn fee_param_defaults_match_the_cpp() {
        assert_eq!(AssetCreateFeeParams::default().symbol3, 50_000_000_000);
        assert_eq!(AssetCreateFeeParams::default().symbol4, 30_000_000_000);
        assert_eq!(AssetCreateFeeParams::default().long_symbol, 500_000_000);
        assert_eq!(AssetCreateFeeParams::default().price_per_kbyte, 10);
        assert_eq!(AssetGlobalSettleFeeParams::default().fee, 50_000_000);
        assert_eq!(AssetSettleFeeParams::default().fee, 10_000_000);
        assert_eq!(AssetFundFeePoolFeeParams::default().fee, 100_000);
        assert_eq!(AssetUpdateFeeParams::default().fee, 50_000_000);
        assert_eq!(AssetUpdateFeeParams::default().price_per_kbyte, 10);
        assert_eq!(AssetUpdateBitassetFeeParams::default().fee, 50_000_000);
        assert_eq!(AssetUpdateFeedProducersFeeParams::default().fee, 50_000_000);
        assert_eq!(AssetPublishFeedFeeParams::default().fee, 100_000);
        assert_eq!(AssetReserveFeeParams::default().fee, 2_000_000);
        assert_eq!(AssetClaimFeesFeeParams::default().fee, 2_000_000);
        assert_eq!(AssetClaimPoolFeeParams::default().fee, 2_000_000);
        assert_eq!(AssetUpdateIssuerFeeParams::default().fee, 2_000_000);
        assert_eq!(
            pack(&AssetSettleCancelFeeParams {}).unwrap(),
            Vec::<u8>::new()
        );
    }
}
