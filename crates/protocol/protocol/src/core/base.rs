//! `base_operation` and the operation-result values, ported from
//! `libraries/protocol/include/graphene/protocol/base.hpp` and the external
//! serializations in `operations.cpp`.
//!
//! `base_operation` is an abstract C++ class with virtual hooks. Its Rust
//! port is the [`BaseOperation`] trait: an operation payload provides
//! `fee_payer` and `validate`, and overrides the authority hooks when it needs
//! more than the fee payer's active authority. The operation union in
//! [`crate::core::operations`] implements it by dispatching to its alternative.
//!
//! The extension machinery of `base.hpp`/`ext.hpp` is defined once in
//! `protocol-asset::ext` (the lower layer that needs it) and re-exported here
//! under the same names so that `base` is the canonical import path.
//!
//! `calculate_data_fee` is the `base_operation::calculate_data_fee` static
//! method: `(uint128(bytes) * price_per_kbyte) / 1024`, asserted to fit
//! `GRAPHENE_MAX_SHARE_SUPPLY`.

use std::io::{Read, Write};

use fc_base::exception::Exception;
use fc_base::safe::Safe;
use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, VariantType};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack, check_depth};
use crate::types::ids::AccountId;
use crate::types::object_id::ObjectIdType;

pub use crate::asset::ext::{Extension, ExtensionValue, Extensions, FutureExtension};
pub use crate::impl_reflected;
pub use crate::auth::account::BuybackAccountOptions;
pub use crate::auth::authority::Authority;
pub use crate::auth::compat::{FlatSet, TimePointSec};
pub use crate::ops::common::{Asset, ShareType, assert_with, calculate_data_fee, pack_size_of};
pub use crate::ops::exceptions::ProtocolExceptionKind;

/// `future_extensions`: the `static_variant<void_t>` of `base.hpp`.
pub type FutureExtensions = FutureExtension;
/// `extensions_type`: the `flat_set<future_extensions>` of `base.hpp`.
pub type ExtensionsType = Extensions;

/// `base_operation`'s fee hook: the members of a `fee_params_t` that
/// `calculate_fee` reads by default.
pub trait FeeParameters {
    /// The base fee.
    fn fee(&self) -> u64;
}

/// `graphene::protocol::base_operation`.
///
/// Every operation has a fee payer and a validation; authority collection is
/// the fee payer's active authority unless the operation overrides a hook.
pub trait BaseOperation {
    /// `fee_payer()`.
    fn fee_payer(&self) -> AccountId;

    /// `validate()`; `Ok(())` when the operation is well formed.
    fn validate(&self) -> Result<(), Exception>;

    /// `get_required_active_authorities(a)`: nothing by default; the
    /// operation visitor adds the fee payer itself.
    fn get_required_active_authorities(&self, _active: &mut FlatSet<AccountId>) {}

    /// `get_required_owner_authorities(a)`: none by default.
    fn get_required_owner_authorities(&self, _owner: &mut FlatSet<AccountId>) {}

    /// `get_required_authorities(a)`: none by default.
    fn get_required_authorities(&self, _other: &mut Vec<Authority>) {}

    /// The template `calculate_fee(const T& params)`: by default the fee.
    fn calculate_fee<P: FeeParameters>(&self, params: &P) -> Result<ShareType, Exception> {
        Ok(Safe::new(params.fee() as i64))
    }

    /// `validate_parallel(skip)`: the C++ runs `validate()` and returns an
    /// empty optional (there is no parallel work to hand back).
    fn validate_parallel(&self, _skip: u32) -> Result<Option<()>, Exception> {
        self.validate()?;
        Ok(None)
    }
}

/// `void_result`: an empty reflected struct.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VoidResult;

impl Pack for VoidResult {
    fn pack<W: Write + ?Sized>(&self, _stream: &mut W, depth: u32) -> Result<(), PackError> {
        check_depth(depth)?;
        Ok(())
    }
}

impl Unpack for VoidResult {
    fn unpack<R: Read + ?Sized>(_stream: &mut R, depth: u32) -> Result<Self, PackError> {
        check_depth(depth)?;
        Ok(VoidResult)
    }
}

impl ToVariant for VoidResult {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(MutableVariantObject::new().as_variant())
    }
}

impl FromVariant for VoidResult {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        value.get_object()?;
        Ok(VoidResult)
    }
}

/// `flat_set<object_id_type>`: a sorted, duplicate-free set.
///
/// `fc::flat_set` is a sorted vector. The protocol's `flat_set` of untyped
/// object ids needs a comparator that `protocol-auth`'s `SortKey` does not
/// provide for `ObjectIdType`, so this crate keeps the vector sorted itself
/// (by the packed number, which is `object_id::operator<`).
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectIdSet(Vec<ObjectIdType>);

impl ObjectIdSet {
    /// An empty set.
    pub fn new() -> Self {
        ObjectIdSet(Vec::new())
    }

    /// `flat_set::insert`: keeps the set sorted and ignores a duplicate.
    pub fn insert(&mut self, id: ObjectIdType) {
        match self.0.binary_search_by_key(&id.number, |item| item.number) {
            Ok(_) => {}
            Err(position) => self.0.insert(position, id),
        }
    }

    /// `flat_set::find(..) != end()`.
    pub fn contains(&self, id: &ObjectIdType) -> bool {
        self.0
            .binary_search_by_key(&id.number, |item| item.number)
            .is_ok()
    }

    /// `flat_set::erase`.
    pub fn remove(&mut self, id: &ObjectIdType) -> bool {
        match self.0.binary_search_by_key(&id.number, |item| item.number) {
            Ok(position) => {
                self.0.remove(position);
                true
            }
            Err(_) => false,
        }
    }

    /// The ids in order.
    pub fn iter(&self) -> std::slice::Iter<'_, ObjectIdType> {
        self.0.iter()
    }

    /// The ids in order.
    pub fn as_slice(&self) -> &[ObjectIdType] {
        &self.0
    }

    /// `size()`.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// `empty()`.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl FromIterator<ObjectIdType> for ObjectIdSet {
    fn from_iter<I: IntoIterator<Item = ObjectIdType>>(iter: I) -> Self {
        let mut set = ObjectIdSet::new();
        for id in iter {
            set.insert(id);
        }
        set
    }
}

impl Pack for ObjectIdSet {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.0.pack(stream, depth)
    }
}

impl Unpack for ObjectIdSet {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(Vec::<ObjectIdType>::unpack(stream, depth)?
            .into_iter()
            .collect())
    }
}

impl ToVariant for ObjectIdSet {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        self.0.to_variant(max_depth)
    }
}

impl FromVariant for ObjectIdSet {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        Ok(Vec::<ObjectIdType>::from_variant(value, max_depth)?
            .into_iter()
            .collect())
    }
}

/// `generic_operation_result`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GenericOperationResult {
    pub new_objects: ObjectIdSet,
    pub updated_objects: ObjectIdSet,
    pub removed_objects: ObjectIdSet,
}

impl Pack for GenericOperationResult {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.new_objects.pack(stream, child)?;
        self.updated_objects.pack(stream, child)?;
        self.removed_objects.pack(stream, child)
    }
}

impl Unpack for GenericOperationResult {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(GenericOperationResult {
            new_objects: Unpack::unpack(stream, child)?,
            updated_objects: Unpack::unpack(stream, child)?,
            removed_objects: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for GenericOperationResult {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("new_objects", self.new_objects.to_variant(depth)?)
            .set("updated_objects", self.updated_objects.to_variant(depth)?)
            .set("removed_objects", self.removed_objects.to_variant(depth)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for GenericOperationResult {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = GenericOperationResult::default();
        if let Some(item) = object.get("new_objects") {
            result.new_objects = ObjectIdSet::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("updated_objects") {
            result.updated_objects = ObjectIdSet::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("removed_objects") {
            result.removed_objects = ObjectIdSet::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `generic_exchange_operation_result`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GenericExchangeOperationResult {
    pub paid: Vec<Asset>,
    pub received: Vec<Asset>,
    pub fees: Vec<Asset>,
}

impl Pack for GenericExchangeOperationResult {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.paid.pack(stream, child)?;
        self.received.pack(stream, child)?;
        self.fees.pack(stream, child)
    }
}

impl Unpack for GenericExchangeOperationResult {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(GenericExchangeOperationResult {
            paid: Unpack::unpack(stream, child)?,
            received: Unpack::unpack(stream, child)?,
            fees: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for GenericExchangeOperationResult {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object
            .set("paid", self.paid.to_variant(depth)?)
            .set("received", self.received.to_variant(depth)?)
            .set("fees", self.fees.to_variant(depth)?);
        Ok(object.as_variant())
    }
}

impl FromVariant for GenericExchangeOperationResult {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        fc_base::variant::check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = GenericExchangeOperationResult::default();
        if let Some(item) = object.get("paid") {
            result.paid = Vec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("received") {
            result.received = Vec::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("fees") {
            result.fees = Vec::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `extendable_operation_result_dtl`: the optional members of the
/// `extendable_operation_result` extension.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtendableOperationResultDtl {
    pub impacted_accounts: Option<FlatSet<AccountId>>,
    pub new_objects: Option<ObjectIdSet>,
    pub updated_objects: Option<ObjectIdSet>,
    pub removed_objects: Option<ObjectIdSet>,
    pub paid: Option<Vec<Asset>>,
    pub received: Option<Vec<Asset>>,
    pub fees: Option<Vec<Asset>>,
}

crate::extension_value!(
    ExtendableOperationResultDtl,
    0 => impacted_accounts,
    1 => new_objects,
    2 => updated_objects,
    3 => removed_objects,
    4 => paid,
    5 => received,
    6 => fees,
);

/// `extendable_operation_result`: `extension<extendable_operation_result_dtl>`.
pub type ExtendableOperationResult = Extension<ExtendableOperationResultDtl>;

crate::impl_static_variant!(OperationResult, Void {
    Void => 0 => VoidResult,
    ObjectId => 1 => ObjectIdType,
    Asset => 2 => Asset,
    Generic => 3 => GenericOperationResult,
    GenericExchange => 4 => GenericExchangeOperationResult,
    Extendable => 5 => ExtendableOperationResult,
});

/// `graphene::protocol::signature_type`: `fc::ecc::compact_signature`, a
/// 65-byte recoverable signature.
///
/// The wire form is the 65 raw bytes; the JSON form is a lowercase hex
/// string, because the C++ reflects a `std::array<unsigned char, 65>`.
/// Signing and recovery are implemented through `platform_crypto` and used by
/// `core::transaction` and `core::block`.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SignatureType(pub [u8; 65]);

impl Default for SignatureType {
    fn default() -> Self {
        SignatureType([0u8; 65])
    }
}

impl SignatureType {
    /// The number of bytes in a compact signature.
    pub const SIZE: usize = 65;

    /// From raw bytes.
    pub fn new(bytes: [u8; 65]) -> Self {
        SignatureType(bytes)
    }

    /// The raw bytes.
    pub fn as_bytes(&self) -> &[u8; 65] {
        &self.0
    }
}

impl std::fmt::Debug for SignatureType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "SignatureType({})",
            crate::ops::common::to_hex(&self.0)
        )
    }
}

impl Pack for SignatureType {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        self.0.pack(stream, depth)
    }
}

impl Unpack for SignatureType {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        Ok(SignatureType(<[u8; 65]>::unpack(stream, depth)?))
    }
}

impl ToVariant for SignatureType {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(crate::ops::common::to_hex(&self.0)))
    }
}

impl FromVariant for SignatureType {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        let mut bytes = [0u8; 65];
        if !text.is_empty() {
            // `from_variant(std::array<unsigned char, N>)`: decode at most N
            // bytes of the hex text, leaving the rest zero.
            crate::ops::common::from_hex(text.as_bytes(), &mut bytes).ok_or(
                VariantError::BadCast {
                    from: VariantType::String,
                    to: "compact_signature",
                },
            )?;
        }
        Ok(SignatureType(bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    fn object_id(instance: u64) -> ObjectIdType {
        ObjectIdType::new(1, 2, instance).unwrap()
    }

    #[test]
    fn object_id_set_stays_sorted_and_unique() {
        let mut set = ObjectIdSet::new();
        set.insert(object_id(9));
        set.insert(object_id(2));
        set.insert(object_id(9));
        set.insert(object_id(5));
        assert_eq!(set.as_slice(), &[object_id(2), object_id(5), object_id(9)]);
        assert!(set.contains(&object_id(5)));
        assert!(set.remove(&object_id(5)));
        assert!(!set.remove(&object_id(5)));
        let bytes = pack(&set).unwrap();
        assert_eq!(unpack::<ObjectIdSet>(&bytes).unwrap(), set);
    }

    #[test]
    fn object_id_set_unpack_sorts_and_dedups_like_flat_set() {
        // Three ids out of order, one repeated: a varint count then the
        // little-endian packed numbers.
        let mut raw = vec![3u8];
        raw.extend_from_slice(&7u64.to_le_bytes());
        raw.extend_from_slice(&3u64.to_le_bytes());
        raw.extend_from_slice(&7u64.to_le_bytes());
        let set = unpack::<ObjectIdSet>(&raw).unwrap();
        assert_eq!(
            set.as_slice(),
            &[ObjectIdType { number: 3 }, ObjectIdType { number: 7 }]
        );
    }

    #[test]
    fn void_result_is_empty_bytes_and_empty_object() {
        assert_eq!(pack(&VoidResult).unwrap(), Vec::<u8>::new());
        assert_eq!(unpack::<VoidResult>(&[]).unwrap(), VoidResult);
        let variant = VoidResult.to_variant(3).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 0);
        assert_eq!(VoidResult::from_variant(&variant, 3).unwrap(), VoidResult);
        assert!(VoidResult::from_variant(&Variant::Int64(1), 3).is_err());
    }

    #[test]
    fn generic_operation_result_field_order() {
        let mut result = GenericOperationResult::default();
        result.new_objects.insert(object_id(2));
        result.updated_objects.insert(object_id(3));
        result.removed_objects.insert(object_id(4));
        let mut expected = vec![1u8];
        expected.extend_from_slice(&object_id(2).number.to_le_bytes());
        expected.push(1);
        expected.extend_from_slice(&object_id(3).number.to_le_bytes());
        expected.push(1);
        expected.extend_from_slice(&object_id(4).number.to_le_bytes());
        assert_eq!(pack(&result).unwrap(), expected);
        assert_eq!(unpack::<GenericOperationResult>(&expected).unwrap(), result);

        let variant = result.to_variant(20).unwrap();
        assert_eq!(
            GenericOperationResult::from_variant(&variant, 20).unwrap(),
            result
        );
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 3);
    }

    #[test]
    fn exchange_result_round_trips() {
        let asset = Asset::new(5, crate::types::ids::AssetId::new(1).unwrap());
        let result = GenericExchangeOperationResult {
            paid: vec![asset],
            received: vec![asset, asset],
            fees: vec![],
        };
        let bytes = pack(&result).unwrap();
        assert_eq!(
            unpack::<GenericExchangeOperationResult>(&bytes).unwrap(),
            result
        );
        let variant = result.to_variant(20).unwrap();
        assert_eq!(
            GenericExchangeOperationResult::from_variant(&variant, 20).unwrap(),
            result
        );
    }

    #[test]
    fn operation_result_is_a_static_variant() {
        assert_eq!(
            OperationResult::default(),
            OperationResult::Void(VoidResult)
        );
        assert_eq!(OperationResult::count(), 6);
        let values = [
            OperationResult::Void(VoidResult),
            OperationResult::ObjectId(object_id(1)),
            OperationResult::Asset(Asset::default()),
            OperationResult::Generic(GenericOperationResult::default()),
            OperationResult::GenericExchange(GenericExchangeOperationResult::default()),
            OperationResult::Extendable(ExtendableOperationResult::new()),
        ];
        for (tag, value) in values.iter().enumerate() {
            assert_eq!(value.which(), tag as u64);
            let bytes = pack(value).unwrap();
            assert_eq!(&unpack::<OperationResult>(&bytes).unwrap(), value);
            let variant = value.to_variant(20).unwrap();
            let array = variant.get_array().unwrap();
            assert_eq!(array[0].as_uint64().unwrap(), tag as u64);
            assert_eq!(&OperationResult::from_variant(&variant, 20).unwrap(), value);
        }
        // A short array leaves the default value.
        let short = Variant::Array(vec![]);
        assert_eq!(
            OperationResult::from_variant(&short, 20).unwrap(),
            OperationResult::default()
        );
    }

    #[test]
    fn signature_type_wire_and_variant() {
        let mut bytes = [0u8; 65];
        bytes[0] = 0x1f;
        bytes[64] = 0xab;
        let signature = SignatureType::new(bytes);
        let packed = pack(&signature).unwrap();
        assert_eq!(packed, bytes.to_vec());
        assert_eq!(unpack::<SignatureType>(&packed).unwrap(), signature);

        let variant = signature.to_variant(1).unwrap();
        let text = variant.as_string().unwrap();
        assert_eq!(text.len(), 130);
        assert!(text.starts_with("1f00"));
        assert!(text.ends_with("ab"));
        assert_eq!(SignatureType::from_variant(&variant, 1).unwrap(), signature);

        // An empty string is the zero signature; a short string zero-fills.
        assert_eq!(
            SignatureType::from_variant(&Variant::String(String::new()), 1).unwrap(),
            SignatureType::default()
        );
        let short = SignatureType::from_variant(&Variant::String("ff".to_string()), 1).unwrap();
        assert_eq!(short.0[0], 0xff);
        assert_eq!(short.0[1], 0);
        assert!(matches!(
            SignatureType::from_variant(&Variant::String("zz".to_string()), 1),
            Err(VariantError::BadCast { .. })
        ));
    }
}
