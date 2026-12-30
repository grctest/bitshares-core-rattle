//! Core P2P messages, ported from
//! `libraries/net/include/graphene/net/core_messages.hpp`,
//! `libraries/net/core_messages.cpp` and the serialization support in
//! `libraries/fc`.
//!
//! Every C++ struct is reflected with
//! `FC_REFLECT_DERIVED_NO_TYPENAME(.., BOOST_PP_SEQ_NIL, (field)...)`, so the
//! wire form is the fields in declaration order and the variant form is an
//! object with the same field names. [`Pack`]/[`Unpack`] and
//! [`ToVariant`]/[`FromVariant`] are written by hand here, in that order.
//!
//! ## C++ to Rust names
//!
//! | C++ | Rust |
//! |---|---|
//! | `node_id_t` (`fc::ecc::public_key_data`) | [`NodeId`] ([`PublicKeyData`]) |
//! | `item_hash_t` (`fc::ripemd160`) | [`ItemHash`] ([`Ripemd160`]) |
//! | `core_message_type_enum` | [`CoreMessageType`] |
//! | `rejection_reason_code` | [`RejectionReasonCode`] |
//! | `peer_connection_direction` | [`PeerConnectionDirection`] |
//! | `firewalled_state` | [`FirewalledState`] |
//! | `firewall_check_result` | [`FirewallCheckResult`] |
//! | `fc::enum_type<uint8_t, E>` | `EnumType<u8, E>` |
//!
//! ## Mappings that need a note
//!
//! - **`node_id_t`** is a `zero_initialized_array<unsigned char, 33>` in C++.
//!   Its raw form is the 33 bytes and its variant form is a hex string
//!   (`to_variant(std::array<unsigned char, N>)`). [`PublicKeyData`] is the
//!   ported container, so the byte and hex conversions are helpers here.
//! - **`fc::ecc::compact_signature`** is a 65-byte
//!   `zero_initialized_array`, with the same hex variant form. The helpers
//!   use [`CompactSignature`].
//! - **`fc::ip::address` / `fc::ip::endpoint`** pack as their `uint32_t`
//!   address (a `uint16_t` port follows for an endpoint) and convert to their
//!   string form. `platform-net` ports the types but not their `fc::raw`
//!   hooks, so the helpers here provide them.
//! - **`fc::time_point`** packs as `int64_t` microseconds and converts to an
//!   ISO string; **`fc::time_point_sec`** packs as `uint32_t` seconds and
//!   converts to an ISO string; **`fc::microseconds`** packs as `int64_t` and
//!   converts to an integer.
//! - **`fc::oexception`** is `fc::optional<fc::exception>`. It maps to
//!   `Option<fc_base::exception::Exception>`: raw is a `bool` then the
//!   exception (`int64_t` code, `string` name, `string` what, `vector` of log
//!   messages); the variant form omits the field entirely when it is unset,
//!   and a present `null` also reads back as `None`, exactly like the C++
//!   optional conversions. The C++ visitor and the optional's own
//!   `from_variant` both decrement the depth, so a value exactly at the limit
//!   is rejected there and accepted here; this port decrements once per
//!   field, as the rest of the workspace does.
//! - **`fc::variant_object`** is [`VariantObject`]: raw is the variant object
//!   encoding (tag 7, varint count, key/value pairs) and the variant form is
//!   the object itself.
//! - A `static const core_message_type_enum type` becomes an inherent
//!   `TYPE` constant plus [`MessagePayload::MESSAGE_TYPE`], the `uint32_t`
//!   that the envelope stores.
//! - `fc::enum_type<uint8_t, E>` keeps its C++ shape as `EnumType<u8, E>`.
//!   An out-of-range byte is undefined behavior in the C++ cast; the
//!   [`IntEnum`] impls here document the fallback they choose.

use std::fmt;
use std::io::{Read, Write};

use fc_base::exception::{Exception, LogMessage};
use fc_base::time::{Microseconds, TimePoint, TimePointSec};
use fc_base::variant::{
    check_max_depth, FromVariant, ToVariant, Variant, VariantError, VariantType,
};
use fc_base::variant_object::{MutableVariantObject, VariantObject};
use fc_crypto::ecc::{CompactSignature, PublicKeyData};
use fc_crypto::hex;
use fc_io::enum_type::{EnumType, IntEnum};
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};
use fc_io::raw_variant::Variant as RawVariant;
use fc_io::varint::UnsignedInt;
use platform_net::ip::{Address, Endpoint};
use protocol::core::block::SignedBlock;
use protocol::core::transaction::{PrecomputableTransaction, SignedTransaction};
use protocol::types::hash_types::{BlockIdType, Ripemd160, Sha256};

use crate::message::MessagePayload;

/// `node_id_t`: `fc::ecc::public_key_data`, a 33-byte compressed key.
pub type NodeId = PublicKeyData;

/// `item_hash_t`: `fc::ripemd160`, a 20-byte hash.
pub type ItemHash = Ripemd160;

/// `core_protocol_version`, from `config.hpp`.
pub const CORE_PROTOCOL_VERSION: u32 = crate::config::NET_PROTOCOL_VERSION;

/// `FC_MAX_LOG_OBJECT_DEPTH`, the depth used when an exception's log messages
/// are converted to variants.
pub const FC_MAX_LOG_OBJECT_DEPTH: u32 = 200;

/// `core_message_type_enum`: the P2P message tags, with the C++ values.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CoreMessageType {
    TrxMessage = 1000,
    BlockMessage = 1001,
    CoreMessageTypeFirst = 5000,
    ItemIdsInventoryMessage = 5001,
    BlockchainItemIdsInventoryMessage = 5002,
    FetchBlockchainItemIdsMessage = 5003,
    FetchItemsMessage = 5004,
    ItemNotAvailableMessage = 5005,
    HelloMessage = 5006,
    ConnectionAcceptedMessage = 5007,
    ConnectionRejectedMessage = 5008,
    AddressRequestMessage = 5009,
    AddressMessage = 5010,
    ClosingConnectionMessage = 5011,
    CurrentTimeRequestMessage = 5012,
    CurrentTimeReplyMessage = 5013,
    CheckFirewallMessage = 5014,
    CheckFirewallReplyMessage = 5015,
    GetCurrentConnectionsRequestMessage = 5016,
    GetCurrentConnectionsReplyMessage = 5017,
    CoreMessageTypeLast = 5099,
}

impl CoreMessageType {
    /// Every enumerator, in declaration order.
    pub const ALL: [CoreMessageType; 21] = [
        CoreMessageType::TrxMessage,
        CoreMessageType::BlockMessage,
        CoreMessageType::CoreMessageTypeFirst,
        CoreMessageType::ItemIdsInventoryMessage,
        CoreMessageType::BlockchainItemIdsInventoryMessage,
        CoreMessageType::FetchBlockchainItemIdsMessage,
        CoreMessageType::FetchItemsMessage,
        CoreMessageType::ItemNotAvailableMessage,
        CoreMessageType::HelloMessage,
        CoreMessageType::ConnectionAcceptedMessage,
        CoreMessageType::ConnectionRejectedMessage,
        CoreMessageType::AddressRequestMessage,
        CoreMessageType::AddressMessage,
        CoreMessageType::ClosingConnectionMessage,
        CoreMessageType::CurrentTimeRequestMessage,
        CoreMessageType::CurrentTimeReplyMessage,
        CoreMessageType::CheckFirewallMessage,
        CoreMessageType::CheckFirewallReplyMessage,
        CoreMessageType::GetCurrentConnectionsRequestMessage,
        CoreMessageType::GetCurrentConnectionsReplyMessage,
        CoreMessageType::CoreMessageTypeLast,
    ];

    /// The numeric tag, `uint32_t(type)` in C++.
    pub const fn value(self) -> u32 {
        self as u32
    }

    /// The enumerator for a tag, or `None` for an unknown one.
    pub fn from_value(value: u32) -> Option<CoreMessageType> {
        match value {
            1000 => Some(CoreMessageType::TrxMessage),
            1001 => Some(CoreMessageType::BlockMessage),
            5000 => Some(CoreMessageType::CoreMessageTypeFirst),
            5001 => Some(CoreMessageType::ItemIdsInventoryMessage),
            5002 => Some(CoreMessageType::BlockchainItemIdsInventoryMessage),
            5003 => Some(CoreMessageType::FetchBlockchainItemIdsMessage),
            5004 => Some(CoreMessageType::FetchItemsMessage),
            5005 => Some(CoreMessageType::ItemNotAvailableMessage),
            5006 => Some(CoreMessageType::HelloMessage),
            5007 => Some(CoreMessageType::ConnectionAcceptedMessage),
            5008 => Some(CoreMessageType::ConnectionRejectedMessage),
            5009 => Some(CoreMessageType::AddressRequestMessage),
            5010 => Some(CoreMessageType::AddressMessage),
            5011 => Some(CoreMessageType::ClosingConnectionMessage),
            5012 => Some(CoreMessageType::CurrentTimeRequestMessage),
            5013 => Some(CoreMessageType::CurrentTimeReplyMessage),
            5014 => Some(CoreMessageType::CheckFirewallMessage),
            5015 => Some(CoreMessageType::CheckFirewallReplyMessage),
            5016 => Some(CoreMessageType::GetCurrentConnectionsRequestMessage),
            5017 => Some(CoreMessageType::GetCurrentConnectionsReplyMessage),
            5099 => Some(CoreMessageType::CoreMessageTypeLast),
            _ => None,
        }
    }

    /// `FC_REFLECT_ENUM`'s enumerator name.
    pub fn name(self) -> &'static str {
        match self {
            CoreMessageType::TrxMessage => "trx_message_type",
            CoreMessageType::BlockMessage => "block_message_type",
            CoreMessageType::CoreMessageTypeFirst => "core_message_type_first",
            CoreMessageType::ItemIdsInventoryMessage => "item_ids_inventory_message_type",
            CoreMessageType::BlockchainItemIdsInventoryMessage => {
                "blockchain_item_ids_inventory_message_type"
            }
            CoreMessageType::FetchBlockchainItemIdsMessage => {
                "fetch_blockchain_item_ids_message_type"
            }
            CoreMessageType::FetchItemsMessage => "fetch_items_message_type",
            CoreMessageType::ItemNotAvailableMessage => "item_not_available_message_type",
            CoreMessageType::HelloMessage => "hello_message_type",
            CoreMessageType::ConnectionAcceptedMessage => "connection_accepted_message_type",
            CoreMessageType::ConnectionRejectedMessage => "connection_rejected_message_type",
            CoreMessageType::AddressRequestMessage => "address_request_message_type",
            CoreMessageType::AddressMessage => "address_message_type",
            CoreMessageType::ClosingConnectionMessage => "closing_connection_message_type",
            CoreMessageType::CurrentTimeRequestMessage => "current_time_request_message_type",
            CoreMessageType::CurrentTimeReplyMessage => "current_time_reply_message_type",
            CoreMessageType::CheckFirewallMessage => "check_firewall_message_type",
            CoreMessageType::CheckFirewallReplyMessage => "check_firewall_reply_message_type",
            CoreMessageType::GetCurrentConnectionsRequestMessage => {
                "get_current_connections_request_message_type"
            }
            CoreMessageType::GetCurrentConnectionsReplyMessage => {
                "get_current_connections_reply_message_type"
            }
            CoreMessageType::CoreMessageTypeLast => "core_message_type_last",
        }
    }

    /// `FC_REFLECT_ENUM`'s `from_string`: an enumerator name or a decimal tag.
    pub fn from_name(text: &str) -> Option<CoreMessageType> {
        match text {
            "trx_message_type" => Some(CoreMessageType::TrxMessage),
            "block_message_type" => Some(CoreMessageType::BlockMessage),
            "core_message_type_first" => Some(CoreMessageType::CoreMessageTypeFirst),
            "item_ids_inventory_message_type" => Some(CoreMessageType::ItemIdsInventoryMessage),
            "blockchain_item_ids_inventory_message_type" => {
                Some(CoreMessageType::BlockchainItemIdsInventoryMessage)
            }
            "fetch_blockchain_item_ids_message_type" => {
                Some(CoreMessageType::FetchBlockchainItemIdsMessage)
            }
            "fetch_items_message_type" => Some(CoreMessageType::FetchItemsMessage),
            "item_not_available_message_type" => Some(CoreMessageType::ItemNotAvailableMessage),
            "hello_message_type" => Some(CoreMessageType::HelloMessage),
            "connection_accepted_message_type" => Some(CoreMessageType::ConnectionAcceptedMessage),
            "connection_rejected_message_type" => Some(CoreMessageType::ConnectionRejectedMessage),
            "address_request_message_type" => Some(CoreMessageType::AddressRequestMessage),
            "address_message_type" => Some(CoreMessageType::AddressMessage),
            "closing_connection_message_type" => Some(CoreMessageType::ClosingConnectionMessage),
            "current_time_request_message_type" => Some(CoreMessageType::CurrentTimeRequestMessage),
            "current_time_reply_message_type" => Some(CoreMessageType::CurrentTimeReplyMessage),
            "check_firewall_message_type" => Some(CoreMessageType::CheckFirewallMessage),
            "check_firewall_reply_message_type" => Some(CoreMessageType::CheckFirewallReplyMessage),
            "get_current_connections_request_message_type" => {
                Some(CoreMessageType::GetCurrentConnectionsRequestMessage)
            }
            "get_current_connections_reply_message_type" => {
                Some(CoreMessageType::GetCurrentConnectionsReplyMessage)
            }
            "core_message_type_last" => Some(CoreMessageType::CoreMessageTypeLast),
            _ => match text.parse::<u32>() {
                Ok(number) => CoreMessageType::from_value(number),
                Err(_) => None,
            },
        }
    }

    /// Whether a tag is in the reserved core range
    /// `[core_message_type_first, core_message_type_last]`.
    ///
    /// The node's dispatcher ignores an unhandled message in this range and
    /// treats every other type as an ordinary message.
    pub fn is_reserved(value: u32) -> bool {
        value >= CoreMessageType::CoreMessageTypeFirst.value()
            && value <= CoreMessageType::CoreMessageTypeLast.value()
    }
}

impl fmt::Display for CoreMessageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl ToVariant for CoreMessageType {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(self.name().to_string()))
    }
}

impl FromVariant for CoreMessageType {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        match value {
            Variant::String(text) => CoreMessageType::from_name(text).ok_or(
                VariantError::BadCast {
                    from: VariantType::String,
                    to: "core_message_type_enum",
                },
            ),
            other => {
                let number = other.as_uint64()?;
                if number > u32::MAX as u64 {
                    return Err(VariantError::BadCast {
                        from: VariantType::Uint64,
                        to: "core_message_type_enum",
                    });
                }
                CoreMessageType::from_value(number as u32).ok_or(VariantError::BadCast {
                    from: VariantType::Uint64,
                    to: "core_message_type_enum",
                })
            }
        }
    }
}

/// The `FC_REFLECT_ENUM` conversions shared by the small wire enums.
///
/// The C++ enums are wrapped in `fc::enum_type<uint8_t, E>` for serialization,
/// which is [`IntEnum<u8>`] here, and reflected for the variant form, which
/// is the enumerator name as a string (or a decimal number on input).
pub trait ReflectedEnum: Copy + IntEnum<u8> + 'static {
    /// The C++ enum name, used in conversion errors.
    const TYPE_NAME: &'static str;
    /// Every enumerator, in declaration order.
    const VALUES: &'static [Self];

    /// `reflector<E>::to_fc_string`: the enumerator name.
    fn name(self) -> &'static str;

    /// The enumerator with this byte, if it is a declared one.
    fn from_value(value: u8) -> Option<Self>;

    /// `reflector<E>::from_string` by name.
    fn from_name(name: &str) -> Option<Self> {
        for value in Self::VALUES {
            if value.name() == name {
                return Some(*value);
            }
        }
        None
    }

    /// `reflector<E>::from_int`: only declared values are accepted.
    fn from_int64(value: i64) -> Option<Self> {
        if value >= 0 && value <= i64::from(u8::MAX) {
            Self::from_value(value as u8)
        } else {
            None
        }
    }
}

/// `rejection_reason_code`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RejectionReasonCode {
    #[default]
    Unspecified = 0,
    DifferentChain = 1,
    AlreadyConnected = 2,
    ConnectedToSelf = 3,
    NotAcceptingConnections = 4,
    Blocked = 5,
    InvalidHelloMessage = 6,
    ClientTooOld = 7,
}

impl IntEnum<u8> for RejectionReasonCode {
    /// The C++ cast accepts any byte and leaves an undeclared value as an
    /// invalid enum (undefined behavior). This port falls back to
    /// [`RejectionReasonCode::Unspecified`].
    fn from_int(value: u8) -> Self {
        match RejectionReasonCode::from_value(value) {
            Some(reason) => reason,
            None => RejectionReasonCode::Unspecified,
        }
    }

    fn to_int(&self) -> u8 {
        *self as u8
    }
}

impl ReflectedEnum for RejectionReasonCode {
    const TYPE_NAME: &'static str = "graphene::net::rejection_reason_code";
    const VALUES: &'static [Self] = &[
        RejectionReasonCode::Unspecified,
        RejectionReasonCode::DifferentChain,
        RejectionReasonCode::AlreadyConnected,
        RejectionReasonCode::ConnectedToSelf,
        RejectionReasonCode::NotAcceptingConnections,
        RejectionReasonCode::Blocked,
        RejectionReasonCode::InvalidHelloMessage,
        RejectionReasonCode::ClientTooOld,
    ];

    fn name(self) -> &'static str {
        match self {
            RejectionReasonCode::Unspecified => "unspecified",
            RejectionReasonCode::DifferentChain => "different_chain",
            RejectionReasonCode::AlreadyConnected => "already_connected",
            RejectionReasonCode::ConnectedToSelf => "connected_to_self",
            RejectionReasonCode::NotAcceptingConnections => "not_accepting_connections",
            RejectionReasonCode::Blocked => "blocked",
            RejectionReasonCode::InvalidHelloMessage => "invalid_hello_message",
            RejectionReasonCode::ClientTooOld => "client_too_old",
        }
    }

    fn from_value(value: u8) -> Option<Self> {
        match value {
            0 => Some(RejectionReasonCode::Unspecified),
            1 => Some(RejectionReasonCode::DifferentChain),
            2 => Some(RejectionReasonCode::AlreadyConnected),
            3 => Some(RejectionReasonCode::ConnectedToSelf),
            4 => Some(RejectionReasonCode::NotAcceptingConnections),
            5 => Some(RejectionReasonCode::Blocked),
            6 => Some(RejectionReasonCode::InvalidHelloMessage),
            7 => Some(RejectionReasonCode::ClientTooOld),
            _ => None,
        }
    }
}

/// `peer_connection_direction`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PeerConnectionDirection {
    #[default]
    Unknown = 0,
    Inbound = 1,
    Outbound = 2,
}

impl IntEnum<u8> for PeerConnectionDirection {
    /// The C++ cast accepts any byte; this port keeps
    /// [`PeerConnectionDirection::Unknown`] for an undeclared one.
    fn from_int(value: u8) -> Self {
        match PeerConnectionDirection::from_value(value) {
            Some(direction) => direction,
            None => PeerConnectionDirection::Unknown,
        }
    }

    fn to_int(&self) -> u8 {
        *self as u8
    }
}

impl ReflectedEnum for PeerConnectionDirection {
    const TYPE_NAME: &'static str = "graphene::net::peer_connection_direction";
    const VALUES: &'static [Self] = &[
        PeerConnectionDirection::Unknown,
        PeerConnectionDirection::Inbound,
        PeerConnectionDirection::Outbound,
    ];

    fn name(self) -> &'static str {
        match self {
            PeerConnectionDirection::Unknown => "unknown",
            PeerConnectionDirection::Inbound => "inbound",
            PeerConnectionDirection::Outbound => "outbound",
        }
    }

    fn from_value(value: u8) -> Option<Self> {
        match value {
            0 => Some(PeerConnectionDirection::Unknown),
            1 => Some(PeerConnectionDirection::Inbound),
            2 => Some(PeerConnectionDirection::Outbound),
            _ => None,
        }
    }
}

/// `firewalled_state`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FirewalledState {
    #[default]
    Unknown = 0,
    Firewalled = 1,
    NotFirewalled = 2,
}

impl IntEnum<u8> for FirewalledState {
    /// The C++ cast accepts any byte; this port keeps
    /// [`FirewalledState::Unknown`] for an undeclared one.
    fn from_int(value: u8) -> Self {
        match FirewalledState::from_value(value) {
            Some(state) => state,
            None => FirewalledState::Unknown,
        }
    }

    fn to_int(&self) -> u8 {
        *self as u8
    }
}

impl ReflectedEnum for FirewalledState {
    const TYPE_NAME: &'static str = "graphene::net::firewalled_state";
    const VALUES: &'static [Self] = &[
        FirewalledState::Unknown,
        FirewalledState::Firewalled,
        FirewalledState::NotFirewalled,
    ];

    fn name(self) -> &'static str {
        match self {
            FirewalledState::Unknown => "unknown",
            FirewalledState::Firewalled => "firewalled",
            FirewalledState::NotFirewalled => "not_firewalled",
        }
    }

    fn from_value(value: u8) -> Option<Self> {
        match value {
            0 => Some(FirewalledState::Unknown),
            1 => Some(FirewalledState::Firewalled),
            2 => Some(FirewalledState::NotFirewalled),
            _ => None,
        }
    }
}

/// `firewall_check_result`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FirewallCheckResult {
    #[default]
    UnableToCheck = 0,
    UnableToConnect = 1,
    ConnectionSuccessful = 2,
}

impl IntEnum<u8> for FirewallCheckResult {
    /// The C++ cast accepts any byte; this port keeps
    /// [`FirewallCheckResult::UnableToCheck`] for an undeclared one.
    fn from_int(value: u8) -> Self {
        match FirewallCheckResult::from_value(value) {
            Some(result) => result,
            None => FirewallCheckResult::UnableToCheck,
        }
    }

    fn to_int(&self) -> u8 {
        *self as u8
    }
}

impl ReflectedEnum for FirewallCheckResult {
    const TYPE_NAME: &'static str = "graphene::net::firewall_check_result";
    const VALUES: &'static [Self] = &[
        FirewallCheckResult::UnableToCheck,
        FirewallCheckResult::UnableToConnect,
        FirewallCheckResult::ConnectionSuccessful,
    ];

    fn name(self) -> &'static str {
        match self {
            FirewallCheckResult::UnableToCheck => "unable_to_check",
            FirewallCheckResult::UnableToConnect => "unable_to_connect",
            FirewallCheckResult::ConnectionSuccessful => "connection_successful",
        }
    }

    fn from_value(value: u8) -> Option<Self> {
        match value {
            0 => Some(FirewallCheckResult::UnableToCheck),
            1 => Some(FirewallCheckResult::UnableToConnect),
            2 => Some(FirewallCheckResult::ConnectionSuccessful),
            _ => None,
        }
    }
}

/// `item_id`: an item type and its hash.
///
/// The C++ `std::hash` specialization hashes the object's bytes with
/// `fc::city_hash_size_t`; the derived Rust [`Hash`] is the equivalent
/// container key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ItemId {
    pub item_type: u32,
    pub item_hash: ItemHash,
}

impl ItemId {
    pub fn new(item_type: u32, item_hash: ItemHash) -> Self {
        ItemId {
            item_type,
            item_hash,
        }
    }
}

impl Pack for ItemId {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.item_type.pack(stream, child)?;
        self.item_hash.pack(stream, child)
    }
}

impl Unpack for ItemId {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(ItemId {
            item_type: Unpack::unpack(stream, child)?,
            item_hash: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for ItemId {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("item_type", self.item_type.to_variant(depth)?);
        object.push("item_hash", self.item_hash.to_variant(depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for ItemId {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = ItemId::default();
        if let Some(item) = object.get("item_type") {
            result.item_type = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("item_hash") {
            result.item_hash = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

// ---------------------------------------------------------------------------
// Field helpers for fc types whose serialization lives outside this crate.
// ---------------------------------------------------------------------------

/// `fc::raw` for `fc::ip::address`: the host-order `uint32_t`.
fn pack_address<W: Write + ?Sized>(
    value: &Address,
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    let child = check_depth(depth)?;
    value.to_u32().pack(stream, child)
}

fn unpack_address<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Address, PackError> {
    let child = check_depth(depth)?;
    Ok(Address::from_u32(u32::unpack(stream, child)?))
}

/// `fc::raw` for `fc::ip::endpoint`: the address, then the `uint16_t` port.
fn pack_endpoint<W: Write + ?Sized>(
    value: &Endpoint,
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    let child = check_depth(depth)?;
    pack_address(&value.address(), stream, child)?;
    value.port().pack(stream, child)
}

fn unpack_endpoint<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Endpoint, PackError> {
    let child = check_depth(depth)?;
    let address = unpack_address(stream, child)?;
    let port = u16::unpack(stream, child)?;
    Ok(Endpoint::new(address, port))
}

fn address_to_variant(value: &Address, _max_depth: u32) -> Result<Variant, VariantError> {
    Ok(Variant::String(value.to_string()))
}

fn address_from_variant(value: &Variant, _max_depth: u32) -> Result<Address, VariantError> {
    let text = value.as_string()?;
    Address::from_string(&text).map_err(|_| VariantError::BadCast {
        from: VariantType::String,
        to: "fc::ip::address",
    })
}

fn endpoint_to_variant(value: &Endpoint, _max_depth: u32) -> Result<Variant, VariantError> {
    Ok(Variant::String(value.to_string()))
}

fn endpoint_from_variant(value: &Variant, _max_depth: u32) -> Result<Endpoint, VariantError> {
    let text = value.as_string()?;
    Endpoint::from_string(&text).map_err(|_| VariantError::BadCast {
        from: VariantType::String,
        to: "fc::ip::endpoint",
    })
}

/// `fc::raw` for `node_id_t` (`std::array<unsigned char, 33>`): the bytes.
fn pack_node_id<W: Write + ?Sized>(
    value: &NodeId,
    stream: &mut W,
    _depth: u32,
) -> Result<(), PackError> {
    stream.write_all(&value.0).map_err(PackError::Io)
}

fn unpack_node_id<R: Read + ?Sized>(stream: &mut R, _depth: u32) -> Result<NodeId, PackError> {
    let mut bytes = [0u8; 33];
    stream.read_exact(&mut bytes).map_err(PackError::Io)?;
    Ok(PublicKeyData::new(bytes))
}

fn node_id_to_variant(value: &NodeId, _max_depth: u32) -> Result<Variant, VariantError> {
    Ok(Variant::String(value.to_hex()))
}

fn node_id_from_variant(value: &Variant, _max_depth: u32) -> Result<NodeId, VariantError> {
    let text = value.as_string()?;
    // from_variant(std::array<unsigned char, N>): zero-fill, then decode at
    // most N bytes of hex.
    if text.is_empty() {
        return Ok(PublicKeyData::default());
    }
    PublicKeyData::from_hex(&text).map_err(|_| VariantError::BadCast {
        from: VariantType::String,
        to: "public_key_data",
    })
}

/// `fc::raw` for `fc::ecc::compact_signature`
/// (`std::array<unsigned char, 65>`): the bytes.
fn pack_compact_signature<W: Write + ?Sized>(
    value: &CompactSignature,
    stream: &mut W,
    _depth: u32,
) -> Result<(), PackError> {
    stream.write_all(&value.0).map_err(PackError::Io)
}

fn unpack_compact_signature<R: Read + ?Sized>(
    stream: &mut R,
    _depth: u32,
) -> Result<CompactSignature, PackError> {
    let mut bytes = [0u8; 65];
    stream.read_exact(&mut bytes).map_err(PackError::Io)?;
    Ok(CompactSignature::new(bytes))
}

fn compact_signature_to_variant(
    value: &CompactSignature,
    _max_depth: u32,
) -> Result<Variant, VariantError> {
    Ok(Variant::String(hex::to_hex(&value.0)))
}

fn compact_signature_from_variant(
    value: &Variant,
    _max_depth: u32,
) -> Result<CompactSignature, VariantError> {
    let text = value.as_string()?;
    let mut bytes = [0u8; 65];
    if !text.is_empty() {
        hex::from_hex(text.as_bytes(), &mut bytes).map_err(|_| VariantError::BadCast {
            from: VariantType::String,
            to: "compact_signature",
        })?;
    }
    Ok(CompactSignature::new(bytes))
}

/// `fc::raw` for `fc::time_point`: `int64_t` microseconds.
fn pack_time_point<W: Write + ?Sized>(
    value: &TimePoint,
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    value.time_since_epoch().count().pack(stream, depth)
}

fn unpack_time_point<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<TimePoint, PackError> {
    // The C++ reads into a uint64_t and converts to microseconds (wrapping on
    // x86-64); `as i64` keeps those bits.
    let micros = u64::unpack(stream, depth)? as i64;
    Ok(TimePoint::new(Microseconds::new(micros)))
}

fn time_point_to_variant(value: &TimePoint, max_depth: u32) -> Result<Variant, VariantError> {
    value.to_variant(max_depth)
}

fn time_point_from_variant(value: &Variant, _max_depth: u32) -> Result<TimePoint, VariantError> {
    TimePoint::from_variant(value).map_err(|_| VariantError::BadCast {
        from: value.get_type(),
        to: "fc::time_point",
    })
}

/// `fc::raw` for `fc::time_point_sec`: `uint32_t` seconds.
fn pack_time_point_sec<W: Write + ?Sized>(
    value: &TimePointSec,
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    value.sec_since_epoch().pack(stream, depth)
}

fn unpack_time_point_sec<R: Read + ?Sized>(
    stream: &mut R,
    depth: u32,
) -> Result<TimePointSec, PackError> {
    Ok(TimePointSec::new(u32::unpack(stream, depth)?))
}

fn time_point_sec_to_variant(
    value: &TimePointSec,
    max_depth: u32,
) -> Result<Variant, VariantError> {
    value.to_variant(max_depth)
}

fn time_point_sec_from_variant(
    value: &Variant,
    _max_depth: u32,
) -> Result<TimePointSec, VariantError> {
    TimePointSec::from_variant(value).map_err(|_| VariantError::BadCast {
        from: value.get_type(),
        to: "fc::time_point_sec",
    })
}

/// `fc::raw` for `fc::microseconds`: `int64_t` count.
fn pack_microseconds<W: Write + ?Sized>(
    value: &Microseconds,
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    value.count().pack(stream, depth)
}

fn unpack_microseconds<R: Read + ?Sized>(
    stream: &mut R,
    depth: u32,
) -> Result<Microseconds, PackError> {
    // As for time_point: the C++ reads a uint64_t and converts.
    Ok(Microseconds::new(u64::unpack(stream, depth)? as i64))
}

/// `fc::raw` for `fc::exception`: code, name, what, then the log messages.
fn pack_exception<W: Write + ?Sized>(
    value: &Exception,
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    let child = check_depth(depth)?;
    value.code().pack(stream, child)?;
    value.name().pack(stream, child)?;
    value.what().pack(stream, child)?;
    let log = value.get_log();
    // std::vector<log_message> consumes one more level for its length and
    // elements.
    let log_depth = check_depth(child)?;
    UnsignedInt(log.len() as u64).pack(stream, log_depth)?;
    for message in log {
        pack_log_message(message, stream, log_depth)?;
    }
    Ok(())
}

fn unpack_exception<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Exception, PackError> {
    let child = check_depth(depth)?;
    let code = i64::unpack(stream, child)?;
    let name = String::unpack(stream, child)?;
    let what = String::unpack(stream, child)?;
    let log_depth = check_depth(child)?;
    let count = UnsignedInt::unpack(stream, log_depth)?.0;
    let mut exception = Exception::with_details(code, name, what);
    for _ in 0..count {
        exception.append_log(unpack_log_message(stream, log_depth)?);
    }
    Ok(exception)
}

/// `fc::raw` for `fc::log_message`: one raw variant of `to_variant(msg)`.
fn pack_log_message<W: Write + ?Sized>(
    value: &LogMessage,
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    let child = check_depth(depth)?;
    let variant = value
        .to_variant(core::cmp::min(child, FC_MAX_LOG_OBJECT_DEPTH))
        .map_err(|_| PackError::InvalidVariant)?;
    pack_variant(&variant, stream, child)
}

fn unpack_log_message<R: Read + ?Sized>(
    stream: &mut R,
    depth: u32,
) -> Result<LogMessage, PackError> {
    let child = check_depth(depth)?;
    let variant = unpack_variant(stream, child)?;
    LogMessage::from_variant(&variant, core::cmp::min(child, FC_MAX_LOG_OBJECT_DEPTH))
        .map_err(|_| PackError::InvalidVariant)
}

/// `fc::raw` for `fc::optional<fc::exception>`: a bool, then the exception.
fn pack_optional_exception<W: Write + ?Sized>(
    value: &Option<Exception>,
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    let child = check_depth(depth)?;
    value.is_some().pack(stream, child)?;
    match value {
        Some(error) => pack_exception(error, stream, child),
        None => Ok(()),
    }
}

fn unpack_optional_exception<R: Read + ?Sized>(
    stream: &mut R,
    depth: u32,
) -> Result<Option<Exception>, PackError> {
    let child = check_depth(depth)?;
    if bool::unpack(stream, child)? {
        Ok(Some(unpack_exception(stream, child)?))
    } else {
        Ok(None)
    }
}

/// `fc::raw` for `fc::variant_object`: tag 7, the count, then each pair.
fn pack_variant_object<W: Write + ?Sized>(
    value: &VariantObject,
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    let child = check_depth(depth)?;
    UnsignedInt(value.size() as u64).pack(stream, child)?;
    for entry in value.iter() {
        entry.key().pack(stream, child)?;
        pack_variant(entry.value(), stream, child)?;
    }
    Ok(())
}

fn unpack_variant_object<R: Read + ?Sized>(
    stream: &mut R,
    depth: u32,
) -> Result<VariantObject, PackError> {
    let child = check_depth(depth)?;
    let size = UnsignedInt::unpack(stream, child)?.0;
    // The C++ unpacks into a mutable_variant_object and calls set(), so a
    // duplicate key replaces the earlier value.
    let mut object = MutableVariantObject::new();
    for _ in 0..size {
        let key = String::unpack(stream, child)?;
        let value = unpack_variant(stream, child)?;
        object.set(key, value);
    }
    Ok(object.into_object())
}

/// `fc::raw` for one `fc::variant`, with the C++ tag bytes.
fn pack_variant<W: Write + ?Sized>(
    value: &Variant,
    stream: &mut W,
    depth: u32,
) -> Result<(), PackError> {
    let child = check_depth(depth)?;
    let tag: u8 = match value {
        Variant::Null => 0,
        Variant::Int64(_) => 1,
        Variant::Uint64(_) => 2,
        Variant::Double(_) => 3,
        Variant::Bool(_) => 4,
        Variant::String(_) => 5,
        Variant::Array(_) => 6,
        Variant::Object(_) => 7,
        Variant::Blob(_) => 8,
    };
    tag.pack(stream, child)?;
    match value {
        Variant::Null => Ok(()),
        Variant::Int64(number) => number.pack(stream, child),
        Variant::Uint64(number) => number.pack(stream, child),
        // raw_variant's visitor has no double or blob handler.
        Variant::Double(_) => Err(PackError::DoubleNotSupported),
        Variant::Bool(flag) => flag.pack(stream, child),
        Variant::String(text) => text.pack(stream, child),
        Variant::Array(items) => {
            let array_depth = check_depth(child)?;
            UnsignedInt(items.len() as u64).pack(stream, array_depth)?;
            for item in items {
                pack_variant(item, stream, array_depth)?;
            }
            Ok(())
        }
        Variant::Object(object) => pack_variant_object(object, stream, child),
        Variant::Blob(_) => Err(PackError::InvalidVariant),
    }
}

fn unpack_variant<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Variant, PackError> {
    let raw = RawVariant::unpack(stream, depth)?;
    Ok(variant_from_raw(raw))
}

fn variant_from_raw(value: RawVariant) -> Variant {
    match value {
        RawVariant::Null => Variant::Null,
        RawVariant::Int64(number) => Variant::Int64(number),
        RawVariant::Uint64(number) => Variant::Uint64(number),
        RawVariant::Double(number) => Variant::Double(number),
        RawVariant::Bool(flag) => Variant::Bool(flag),
        RawVariant::String(text) => Variant::String(text),
        RawVariant::Array(items) => {
            Variant::Array(items.into_iter().map(variant_from_raw).collect())
        }
        RawVariant::Object(object) => {
            let mut result = MutableVariantObject::new();
            for (key, item) in object.into_entries() {
                result.set(key, variant_from_raw(item));
            }
            Variant::Object(result.into_object())
        }
        RawVariant::Blob(bytes) => Variant::Blob(bytes.into()),
    }
}

/// The C++ `to_variant(fc::enum_type<IntType, EnumType>)`: the enum itself.
fn enum_field_to_variant<E: ReflectedEnum>(
    value: &EnumType<u8, E>,
    _max_depth: u32,
) -> Result<Variant, VariantError> {
    Ok(Variant::String(value.value.name().to_string()))
}

/// The C++ `from_variant(fc::enum_type<IntType, EnumType>)`: the enum itself.
fn enum_field_from_variant<E: ReflectedEnum>(
    value: &Variant,
    _max_depth: u32,
) -> Result<EnumType<u8, E>, VariantError> {
    Ok(EnumType::new(enum_from_variant(value)?))
}

/// `FC_REFLECT_ENUM`'s `to_fc_string`.
fn enum_to_variant<E: ReflectedEnum>(value: E) -> Variant {
    Variant::String(value.name().to_string())
}

/// `FC_REFLECT_ENUM`'s `from_variant`: a name, or a number that must be a
/// declared enumerator.
fn enum_from_variant<E: ReflectedEnum>(value: &Variant) -> Result<E, VariantError> {
    match value {
        Variant::String(text) => {
            if let Some(found) = E::from_name(text) {
                return Ok(found);
            }
            let number = text.parse::<i64>().map_err(|_| VariantError::BadCast {
                from: VariantType::String,
                to: E::TYPE_NAME,
            })?;
            E::from_int64(number).ok_or(VariantError::BadCast {
                from: VariantType::String,
                to: E::TYPE_NAME,
            })
        }
        other => {
            let number = other.as_int64()?;
            E::from_int64(number).ok_or(VariantError::BadCast {
                from: VariantType::Int64,
                to: E::TYPE_NAME,
            })
        }
    }
}

// ---------------------------------------------------------------------------
// Messages
// ---------------------------------------------------------------------------

/// `trx_message`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrxMessage {
    pub trx: PrecomputableTransaction,
}

impl TrxMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::TrxMessage;

    /// `trx_message(const signed_transaction&)`.
    pub fn new(signed_trx: SignedTransaction) -> Self {
        TrxMessage {
            trx: PrecomputableTransaction::new(signed_trx),
        }
    }
}

impl MessagePayload for TrxMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::TrxMessage.value();
}

impl Pack for TrxMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.trx.pack(stream, child)
    }
}

impl Unpack for TrxMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(TrxMessage {
            trx: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for TrxMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("trx", self.trx.to_variant(depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for TrxMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = TrxMessage::default();
        if let Some(item) = object.get("trx") {
            result.trx = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `block_message`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BlockMessage {
    pub block: SignedBlock,
    pub block_id: BlockIdType,
}

impl BlockMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::BlockMessage;

    /// `block_message(const signed_block&)`: the id is computed from the
    /// signed header, which is where the C++ `signed_block::id()` comes from.
    pub fn new(block: SignedBlock) -> Result<Self, Exception> {
        let block_id = block.header.id()?;
        Ok(BlockMessage { block, block_id })
    }
}

impl MessagePayload for BlockMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::BlockMessage.value();
}

impl Pack for BlockMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.block.pack(stream, child)?;
        self.block_id.pack(stream, child)
    }
}

impl Unpack for BlockMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(BlockMessage {
            block: Unpack::unpack(stream, child)?,
            block_id: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for BlockMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("block", self.block.to_variant(depth)?);
        object.push("block_id", self.block_id.to_variant(depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for BlockMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = BlockMessage::default();
        if let Some(item) = object.get("block") {
            result.block = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("block_id") {
            result.block_id = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `item_ids_inventory_message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ItemIdsInventoryMessage {
    pub item_type: u32,
    pub item_hashes_available: Vec<ItemHash>,
}

impl ItemIdsInventoryMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::ItemIdsInventoryMessage;

    pub fn new(item_type: u32, item_hashes_available: Vec<ItemHash>) -> Self {
        ItemIdsInventoryMessage {
            item_type,
            item_hashes_available,
        }
    }
}

impl MessagePayload for ItemIdsInventoryMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::ItemIdsInventoryMessage.value();
}

impl Pack for ItemIdsInventoryMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.item_type.pack(stream, child)?;
        self.item_hashes_available.pack(stream, child)
    }
}

impl Unpack for ItemIdsInventoryMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(ItemIdsInventoryMessage {
            item_type: Unpack::unpack(stream, child)?,
            item_hashes_available: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for ItemIdsInventoryMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("item_type", self.item_type.to_variant(depth)?);
        object.push(
            "item_hashes_available",
            self.item_hashes_available.to_variant(depth)?,
        );
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for ItemIdsInventoryMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = ItemIdsInventoryMessage::default();
        if let Some(item) = object.get("item_type") {
            result.item_type = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("item_hashes_available") {
            result.item_hashes_available = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `blockchain_item_ids_inventory_message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BlockchainItemIdsInventoryMessage {
    pub total_remaining_item_count: u32,
    pub item_type: u32,
    pub item_hashes_available: Vec<ItemHash>,
}

impl BlockchainItemIdsInventoryMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::BlockchainItemIdsInventoryMessage;

    pub fn new(
        total_remaining_item_count: u32,
        item_type: u32,
        item_hashes_available: Vec<ItemHash>,
    ) -> Self {
        BlockchainItemIdsInventoryMessage {
            total_remaining_item_count,
            item_type,
            item_hashes_available,
        }
    }
}

impl MessagePayload for BlockchainItemIdsInventoryMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::BlockchainItemIdsInventoryMessage.value();
}

impl Pack for BlockchainItemIdsInventoryMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.total_remaining_item_count.pack(stream, child)?;
        self.item_type.pack(stream, child)?;
        self.item_hashes_available.pack(stream, child)
    }
}

impl Unpack for BlockchainItemIdsInventoryMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(BlockchainItemIdsInventoryMessage {
            total_remaining_item_count: Unpack::unpack(stream, child)?,
            item_type: Unpack::unpack(stream, child)?,
            item_hashes_available: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for BlockchainItemIdsInventoryMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push(
            "total_remaining_item_count",
            self.total_remaining_item_count.to_variant(depth)?,
        );
        object.push("item_type", self.item_type.to_variant(depth)?);
        object.push(
            "item_hashes_available",
            self.item_hashes_available.to_variant(depth)?,
        );
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for BlockchainItemIdsInventoryMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = BlockchainItemIdsInventoryMessage::default();
        if let Some(item) = object.get("total_remaining_item_count") {
            result.total_remaining_item_count = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("item_type") {
            result.item_type = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("item_hashes_available") {
            result.item_hashes_available = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `fetch_blockchain_item_ids_message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchBlockchainItemIdsMessage {
    pub item_type: u32,
    pub blockchain_synopsis: Vec<ItemHash>,
}

impl FetchBlockchainItemIdsMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::FetchBlockchainItemIdsMessage;

    pub fn new(item_type: u32, blockchain_synopsis: Vec<ItemHash>) -> Self {
        FetchBlockchainItemIdsMessage {
            item_type,
            blockchain_synopsis,
        }
    }
}

impl MessagePayload for FetchBlockchainItemIdsMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::FetchBlockchainItemIdsMessage.value();
}

impl Pack for FetchBlockchainItemIdsMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.item_type.pack(stream, child)?;
        self.blockchain_synopsis.pack(stream, child)
    }
}

impl Unpack for FetchBlockchainItemIdsMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(FetchBlockchainItemIdsMessage {
            item_type: Unpack::unpack(stream, child)?,
            blockchain_synopsis: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for FetchBlockchainItemIdsMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("item_type", self.item_type.to_variant(depth)?);
        object.push(
            "blockchain_synopsis",
            self.blockchain_synopsis.to_variant(depth)?,
        );
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for FetchBlockchainItemIdsMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = FetchBlockchainItemIdsMessage::default();
        if let Some(item) = object.get("item_type") {
            result.item_type = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("blockchain_synopsis") {
            result.blockchain_synopsis = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `fetch_items_message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FetchItemsMessage {
    pub item_type: u32,
    pub items_to_fetch: Vec<ItemHash>,
}

impl FetchItemsMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::FetchItemsMessage;

    pub fn new(item_type: u32, items_to_fetch: Vec<ItemHash>) -> Self {
        FetchItemsMessage {
            item_type,
            items_to_fetch,
        }
    }
}

impl MessagePayload for FetchItemsMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::FetchItemsMessage.value();
}

impl Pack for FetchItemsMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.item_type.pack(stream, child)?;
        self.items_to_fetch.pack(stream, child)
    }
}

impl Unpack for FetchItemsMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(FetchItemsMessage {
            item_type: Unpack::unpack(stream, child)?,
            items_to_fetch: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for FetchItemsMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("item_type", self.item_type.to_variant(depth)?);
        object.push("items_to_fetch", self.items_to_fetch.to_variant(depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for FetchItemsMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = FetchItemsMessage::default();
        if let Some(item) = object.get("item_type") {
            result.item_type = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("items_to_fetch") {
            result.items_to_fetch = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `item_not_available_message`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ItemNotAvailableMessage {
    pub requested_item: ItemId,
}

impl ItemNotAvailableMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::ItemNotAvailableMessage;

    pub fn new(requested_item: ItemId) -> Self {
        ItemNotAvailableMessage { requested_item }
    }
}

impl MessagePayload for ItemNotAvailableMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::ItemNotAvailableMessage.value();
}

impl Pack for ItemNotAvailableMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.requested_item.pack(stream, child)
    }
}

impl Unpack for ItemNotAvailableMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(ItemNotAvailableMessage {
            requested_item: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for ItemNotAvailableMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("requested_item", self.requested_item.to_variant(depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for ItemNotAvailableMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = ItemNotAvailableMessage::default();
        if let Some(item) = object.get("requested_item") {
            result.requested_item = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `hello_message`.
#[derive(Clone, Debug, Default)]
pub struct HelloMessage {
    pub user_agent: String,
    pub core_protocol_version: u32,
    pub inbound_address: Address,
    pub inbound_port: u16,
    pub outbound_port: u16,
    pub node_public_key: NodeId,
    pub signed_shared_secret: CompactSignature,
    pub chain_id: Sha256,
    pub user_data: VariantObject,
}

impl HelloMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::HelloMessage;

    #[allow(clippy::too_many_arguments)]
    pub fn new(
        user_agent: String,
        core_protocol_version: u32,
        inbound_address: Address,
        inbound_port: u16,
        outbound_port: u16,
        node_public_key: NodeId,
        signed_shared_secret: CompactSignature,
        chain_id: Sha256,
        user_data: VariantObject,
    ) -> Self {
        HelloMessage {
            user_agent,
            core_protocol_version,
            inbound_address,
            inbound_port,
            outbound_port,
            node_public_key,
            signed_shared_secret,
            chain_id,
            user_data,
        }
    }
}

impl PartialEq for HelloMessage {
    /// `VariantObject` has no `PartialEq` in `fc-base`; compare its entries
    /// structurally, like `fc::variant_object`'s vector of entries.
    fn eq(&self, other: &Self) -> bool {
        self.user_agent == other.user_agent
            && self.core_protocol_version == other.core_protocol_version
            && self.inbound_address == other.inbound_address
            && self.inbound_port == other.inbound_port
            && self.outbound_port == other.outbound_port
            && self.node_public_key == other.node_public_key
            && self.signed_shared_secret == other.signed_shared_secret
            && self.chain_id == other.chain_id
            && variant_objects_equal(&self.user_data, &other.user_data)
    }
}

impl MessagePayload for HelloMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::HelloMessage.value();
}

impl Pack for HelloMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.user_agent.pack(stream, child)?;
        self.core_protocol_version.pack(stream, child)?;
        pack_address(&self.inbound_address, stream, child)?;
        self.inbound_port.pack(stream, child)?;
        self.outbound_port.pack(stream, child)?;
        pack_node_id(&self.node_public_key, stream, child)?;
        pack_compact_signature(&self.signed_shared_secret, stream, child)?;
        self.chain_id.pack(stream, child)?;
        pack_variant_object(&self.user_data, stream, child)
    }
}

impl Unpack for HelloMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(HelloMessage {
            user_agent: Unpack::unpack(stream, child)?,
            core_protocol_version: Unpack::unpack(stream, child)?,
            inbound_address: unpack_address(stream, child)?,
            inbound_port: Unpack::unpack(stream, child)?,
            outbound_port: Unpack::unpack(stream, child)?,
            node_public_key: unpack_node_id(stream, child)?,
            signed_shared_secret: unpack_compact_signature(stream, child)?,
            chain_id: Unpack::unpack(stream, child)?,
            user_data: unpack_variant_object(stream, child)?,
        })
    }
}

impl ToVariant for HelloMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("user_agent", self.user_agent.to_variant(depth)?);
        object.push(
            "core_protocol_version",
            self.core_protocol_version.to_variant(depth)?,
        );
        object.push(
            "inbound_address",
            address_to_variant(&self.inbound_address, depth)?,
        );
        object.push("inbound_port", self.inbound_port.to_variant(depth)?);
        object.push("outbound_port", self.outbound_port.to_variant(depth)?);
        object.push(
            "node_public_key",
            node_id_to_variant(&self.node_public_key, depth)?,
        );
        object.push(
            "signed_shared_secret",
            compact_signature_to_variant(&self.signed_shared_secret, depth)?,
        );
        object.push("chain_id", self.chain_id.to_variant(depth)?);
        object.push("user_data", self.user_data.to_variant(depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for HelloMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = HelloMessage::default();
        if let Some(item) = object.get("user_agent") {
            result.user_agent = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("core_protocol_version") {
            result.core_protocol_version = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("inbound_address") {
            result.inbound_address = address_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("inbound_port") {
            result.inbound_port = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("outbound_port") {
            result.outbound_port = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("node_public_key") {
            result.node_public_key = node_id_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("signed_shared_secret") {
            result.signed_shared_secret = compact_signature_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("chain_id") {
            result.chain_id = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("user_data") {
            result.user_data = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `connection_accepted_message`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConnectionAcceptedMessage;

impl ConnectionAcceptedMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::ConnectionAcceptedMessage;
}

impl MessagePayload for ConnectionAcceptedMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::ConnectionAcceptedMessage.value();
}

impl Pack for ConnectionAcceptedMessage {
    fn pack<W: Write + ?Sized>(&self, _stream: &mut W, depth: u32) -> Result<(), PackError> {
        check_depth(depth)?;
        Ok(())
    }
}

impl Unpack for ConnectionAcceptedMessage {
    fn unpack<R: Read + ?Sized>(_stream: &mut R, depth: u32) -> Result<Self, PackError> {
        check_depth(depth)?;
        Ok(ConnectionAcceptedMessage)
    }
}

impl ToVariant for ConnectionAcceptedMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        Ok(MutableVariantObject::new().into_object().as_variant())
    }
}

impl FromVariant for ConnectionAcceptedMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        value.get_object()?;
        Ok(ConnectionAcceptedMessage)
    }
}

/// `connection_rejected_message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConnectionRejectedMessage {
    pub user_agent: String,
    pub core_protocol_version: u32,
    pub remote_endpoint: Endpoint,
    pub reason_code: EnumType<u8, RejectionReasonCode>,
    pub reason_string: String,
}

impl ConnectionRejectedMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::ConnectionRejectedMessage;

    pub fn new(
        user_agent: String,
        core_protocol_version: u32,
        remote_endpoint: Endpoint,
        reason_code: RejectionReasonCode,
        reason_string: String,
    ) -> Self {
        ConnectionRejectedMessage {
            user_agent,
            core_protocol_version,
            remote_endpoint,
            reason_code: EnumType::new(reason_code),
            reason_string,
        }
    }
}

impl MessagePayload for ConnectionRejectedMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::ConnectionRejectedMessage.value();
}

impl Pack for ConnectionRejectedMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.user_agent.pack(stream, child)?;
        self.core_protocol_version.pack(stream, child)?;
        pack_endpoint(&self.remote_endpoint, stream, child)?;
        self.reason_code.pack(stream, child)?;
        self.reason_string.pack(stream, child)
    }
}

impl Unpack for ConnectionRejectedMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(ConnectionRejectedMessage {
            user_agent: Unpack::unpack(stream, child)?,
            core_protocol_version: Unpack::unpack(stream, child)?,
            remote_endpoint: unpack_endpoint(stream, child)?,
            reason_code: Unpack::unpack(stream, child)?,
            reason_string: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for ConnectionRejectedMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("user_agent", self.user_agent.to_variant(depth)?);
        object.push(
            "core_protocol_version",
            self.core_protocol_version.to_variant(depth)?,
        );
        object.push(
            "remote_endpoint",
            endpoint_to_variant(&self.remote_endpoint, depth)?,
        );
        object.push(
            "reason_code",
            enum_field_to_variant(&self.reason_code, depth)?,
        );
        object.push("reason_string", self.reason_string.to_variant(depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for ConnectionRejectedMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = ConnectionRejectedMessage::default();
        if let Some(item) = object.get("user_agent") {
            result.user_agent = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("core_protocol_version") {
            result.core_protocol_version = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("remote_endpoint") {
            result.remote_endpoint = endpoint_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("reason_code") {
            result.reason_code = enum_field_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("reason_string") {
            result.reason_string = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `address_request_message`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AddressRequestMessage;

impl AddressRequestMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::AddressRequestMessage;
}

impl MessagePayload for AddressRequestMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::AddressRequestMessage.value();
}

impl Pack for AddressRequestMessage {
    fn pack<W: Write + ?Sized>(&self, _stream: &mut W, depth: u32) -> Result<(), PackError> {
        check_depth(depth)?;
        Ok(())
    }
}

impl Unpack for AddressRequestMessage {
    fn unpack<R: Read + ?Sized>(_stream: &mut R, depth: u32) -> Result<Self, PackError> {
        check_depth(depth)?;
        Ok(AddressRequestMessage)
    }
}

impl ToVariant for AddressRequestMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        Ok(MutableVariantObject::new().into_object().as_variant())
    }
}

impl FromVariant for AddressRequestMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        value.get_object()?;
        Ok(AddressRequestMessage)
    }
}

/// `address_info`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AddressInfo {
    pub remote_endpoint: Endpoint,
    pub last_seen_time: TimePointSec,
    pub latency: Microseconds,
    pub node_id: NodeId,
    pub direction: EnumType<u8, PeerConnectionDirection>,
    pub firewalled: EnumType<u8, FirewalledState>,
}

impl AddressInfo {
    pub fn new(
        remote_endpoint: Endpoint,
        last_seen_time: TimePointSec,
        latency: Microseconds,
        node_id: NodeId,
        direction: PeerConnectionDirection,
        firewalled: FirewalledState,
    ) -> Self {
        AddressInfo {
            remote_endpoint,
            last_seen_time,
            latency,
            node_id,
            direction: EnumType::new(direction),
            firewalled: EnumType::new(firewalled),
        }
    }
}

impl Pack for AddressInfo {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        pack_endpoint(&self.remote_endpoint, stream, child)?;
        pack_time_point_sec(&self.last_seen_time, stream, child)?;
        pack_microseconds(&self.latency, stream, child)?;
        pack_node_id(&self.node_id, stream, child)?;
        self.direction.pack(stream, child)?;
        self.firewalled.pack(stream, child)
    }
}

impl Unpack for AddressInfo {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AddressInfo {
            remote_endpoint: unpack_endpoint(stream, child)?,
            last_seen_time: unpack_time_point_sec(stream, child)?,
            latency: unpack_microseconds(stream, child)?,
            node_id: unpack_node_id(stream, child)?,
            direction: Unpack::unpack(stream, child)?,
            firewalled: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AddressInfo {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push(
            "remote_endpoint",
            endpoint_to_variant(&self.remote_endpoint, depth)?,
        );
        object.push(
            "last_seen_time",
            time_point_sec_to_variant(&self.last_seen_time, depth)?,
        );
        object.push("latency", self.latency.to_variant(depth)?);
        object.push("node_id", node_id_to_variant(&self.node_id, depth)?);
        object.push("direction", enum_field_to_variant(&self.direction, depth)?);
        object.push("firewalled", enum_field_to_variant(&self.firewalled, depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for AddressInfo {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = AddressInfo::default();
        if let Some(item) = object.get("remote_endpoint") {
            result.remote_endpoint = endpoint_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("last_seen_time") {
            result.last_seen_time = time_point_sec_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("latency") {
            result.latency = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("node_id") {
            result.node_id = node_id_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("direction") {
            result.direction = enum_field_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("firewalled") {
            result.firewalled = enum_field_from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `address_message`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AddressMessage {
    pub addresses: Vec<AddressInfo>,
}

impl AddressMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::AddressMessage;
}

impl MessagePayload for AddressMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::AddressMessage.value();
}

impl Pack for AddressMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.addresses.pack(stream, child)
    }
}

impl Unpack for AddressMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(AddressMessage {
            addresses: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for AddressMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("addresses", self.addresses.to_variant(depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for AddressMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = AddressMessage::default();
        if let Some(item) = object.get("addresses") {
            result.addresses = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `closing_connection_message`.
///
/// The C++ `error` is `fc::oexception`, `fc::optional<fc::exception>`; here it
/// is `Option<Exception>`. See the module documentation for the mapping.
#[derive(Clone, Debug, Default)]
pub struct ClosingConnectionMessage {
    pub reason_for_closing: String,
    pub closing_due_to_error: bool,
    pub error: Option<Exception>,
}

impl ClosingConnectionMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::ClosingConnectionMessage;

    /// `closing_connection_message(reason, closing_due_to_error = false,
    /// error = fc::oexception())`.
    pub fn new(
        reason_for_closing: String,
        closing_due_to_error: bool,
        error: Option<Exception>,
    ) -> Self {
        ClosingConnectionMessage {
            reason_for_closing,
            closing_due_to_error,
            error,
        }
    }
}

impl PartialEq for ClosingConnectionMessage {
    /// `Exception` has no `PartialEq`; compare its variant form, which is the
    /// code, name, message and log stack.
    fn eq(&self, other: &Self) -> bool {
        self.reason_for_closing == other.reason_for_closing
            && self.closing_due_to_error == other.closing_due_to_error
            && match (&self.error, &other.error) {
                (None, None) => true,
                (Some(left), Some(right)) => exceptions_equal(left, right),
                _ => false,
            }
    }
}

impl MessagePayload for ClosingConnectionMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::ClosingConnectionMessage.value();
}

impl Pack for ClosingConnectionMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.reason_for_closing.pack(stream, child)?;
        self.closing_due_to_error.pack(stream, child)?;
        pack_optional_exception(&self.error, stream, child)
    }
}

impl Unpack for ClosingConnectionMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(ClosingConnectionMessage {
            reason_for_closing: Unpack::unpack(stream, child)?,
            closing_due_to_error: Unpack::unpack(stream, child)?,
            error: unpack_optional_exception(stream, child)?,
        })
    }
}

impl ToVariant for ClosingConnectionMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push(
            "reason_for_closing",
            self.reason_for_closing.to_variant(depth)?,
        );
        object.push(
            "closing_due_to_error",
            self.closing_due_to_error.to_variant(depth)?,
        );
        // The C++ visitor skips an unset optional member entirely.
        if let Some(error) = &self.error {
            object.push("error", error.to_variant(depth)?);
        }
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for ClosingConnectionMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = ClosingConnectionMessage::default();
        if let Some(item) = object.get("reason_for_closing") {
            result.reason_for_closing = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("closing_due_to_error") {
            result.closing_due_to_error = FromVariant::from_variant(item, depth)?;
        }
        // fc::optional's from_variant treats a present null as empty.
        if let Some(item) = object.get("error") {
            if !item.is_null() {
                result.error = Some(Exception::from_variant(item, depth)?);
            }
        }
        Ok(result)
    }
}

/// `current_time_request_message`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CurrentTimeRequestMessage {
    pub request_sent_time: TimePoint,
}

impl CurrentTimeRequestMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::CurrentTimeRequestMessage;

    pub fn new(request_sent_time: TimePoint) -> Self {
        CurrentTimeRequestMessage { request_sent_time }
    }
}

impl MessagePayload for CurrentTimeRequestMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::CurrentTimeRequestMessage.value();
}

impl Pack for CurrentTimeRequestMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        pack_time_point(&self.request_sent_time, stream, child)
    }
}

impl Unpack for CurrentTimeRequestMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CurrentTimeRequestMessage {
            request_sent_time: unpack_time_point(stream, child)?,
        })
    }
}

impl ToVariant for CurrentTimeRequestMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push(
            "request_sent_time",
            time_point_to_variant(&self.request_sent_time, depth)?,
        );
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for CurrentTimeRequestMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = CurrentTimeRequestMessage::default();
        if let Some(item) = object.get("request_sent_time") {
            result.request_sent_time = time_point_from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `current_time_reply_message`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CurrentTimeReplyMessage {
    pub request_sent_time: TimePoint,
    pub request_received_time: TimePoint,
    pub reply_transmitted_time: TimePoint,
}

impl CurrentTimeReplyMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::CurrentTimeReplyMessage;

    pub fn new(
        request_sent_time: TimePoint,
        request_received_time: TimePoint,
        reply_transmitted_time: TimePoint,
    ) -> Self {
        CurrentTimeReplyMessage {
            request_sent_time,
            request_received_time,
            reply_transmitted_time,
        }
    }
}

impl MessagePayload for CurrentTimeReplyMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::CurrentTimeReplyMessage.value();
}

impl Pack for CurrentTimeReplyMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        pack_time_point(&self.request_sent_time, stream, child)?;
        pack_time_point(&self.request_received_time, stream, child)?;
        pack_time_point(&self.reply_transmitted_time, stream, child)
    }
}

impl Unpack for CurrentTimeReplyMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CurrentTimeReplyMessage {
            request_sent_time: unpack_time_point(stream, child)?,
            request_received_time: unpack_time_point(stream, child)?,
            reply_transmitted_time: unpack_time_point(stream, child)?,
        })
    }
}

impl ToVariant for CurrentTimeReplyMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push(
            "request_sent_time",
            time_point_to_variant(&self.request_sent_time, depth)?,
        );
        object.push(
            "request_received_time",
            time_point_to_variant(&self.request_received_time, depth)?,
        );
        object.push(
            "reply_transmitted_time",
            time_point_to_variant(&self.reply_transmitted_time, depth)?,
        );
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for CurrentTimeReplyMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = CurrentTimeReplyMessage::default();
        if let Some(item) = object.get("request_sent_time") {
            result.request_sent_time = time_point_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("request_received_time") {
            result.request_received_time = time_point_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("reply_transmitted_time") {
            result.reply_transmitted_time = time_point_from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `check_firewall_message`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckFirewallMessage {
    pub node_id: NodeId,
    pub endpoint_to_check: Endpoint,
}

impl CheckFirewallMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::CheckFirewallMessage;
}

impl MessagePayload for CheckFirewallMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::CheckFirewallMessage.value();
}

impl Pack for CheckFirewallMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        pack_node_id(&self.node_id, stream, child)?;
        pack_endpoint(&self.endpoint_to_check, stream, child)
    }
}

impl Unpack for CheckFirewallMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CheckFirewallMessage {
            node_id: unpack_node_id(stream, child)?,
            endpoint_to_check: unpack_endpoint(stream, child)?,
        })
    }
}

impl ToVariant for CheckFirewallMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("node_id", node_id_to_variant(&self.node_id, depth)?);
        object.push(
            "endpoint_to_check",
            endpoint_to_variant(&self.endpoint_to_check, depth)?,
        );
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for CheckFirewallMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = CheckFirewallMessage::default();
        if let Some(item) = object.get("node_id") {
            result.node_id = node_id_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("endpoint_to_check") {
            result.endpoint_to_check = endpoint_from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `check_firewall_reply_message`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CheckFirewallReplyMessage {
    pub node_id: NodeId,
    pub endpoint_checked: Endpoint,
    pub result: EnumType<u8, FirewallCheckResult>,
}

impl CheckFirewallReplyMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::CheckFirewallReplyMessage;
}

impl MessagePayload for CheckFirewallReplyMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::CheckFirewallReplyMessage.value();
}

impl Pack for CheckFirewallReplyMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        pack_node_id(&self.node_id, stream, child)?;
        pack_endpoint(&self.endpoint_checked, stream, child)?;
        self.result.pack(stream, child)
    }
}

impl Unpack for CheckFirewallReplyMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CheckFirewallReplyMessage {
            node_id: unpack_node_id(stream, child)?,
            endpoint_checked: unpack_endpoint(stream, child)?,
            result: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for CheckFirewallReplyMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("node_id", node_id_to_variant(&self.node_id, depth)?);
        object.push(
            "endpoint_checked",
            endpoint_to_variant(&self.endpoint_checked, depth)?,
        );
        object.push("result", enum_field_to_variant(&self.result, depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for CheckFirewallReplyMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = CheckFirewallReplyMessage::default();
        if let Some(item) = object.get("node_id") {
            result.node_id = node_id_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("endpoint_checked") {
            result.endpoint_checked = endpoint_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("result") {
            result.result = enum_field_from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `get_current_connections_request_message`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GetCurrentConnectionsRequestMessage;

impl GetCurrentConnectionsRequestMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::GetCurrentConnectionsRequestMessage;
}

impl MessagePayload for GetCurrentConnectionsRequestMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::GetCurrentConnectionsRequestMessage.value();
}

impl Pack for GetCurrentConnectionsRequestMessage {
    fn pack<W: Write + ?Sized>(&self, _stream: &mut W, depth: u32) -> Result<(), PackError> {
        check_depth(depth)?;
        Ok(())
    }
}

impl Unpack for GetCurrentConnectionsRequestMessage {
    fn unpack<R: Read + ?Sized>(_stream: &mut R, depth: u32) -> Result<Self, PackError> {
        check_depth(depth)?;
        Ok(GetCurrentConnectionsRequestMessage)
    }
}

impl ToVariant for GetCurrentConnectionsRequestMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        Ok(MutableVariantObject::new().into_object().as_variant())
    }
}

impl FromVariant for GetCurrentConnectionsRequestMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        value.get_object()?;
        Ok(GetCurrentConnectionsRequestMessage)
    }
}

/// `current_connection_data`.
#[derive(Clone, Debug, Default)]
pub struct CurrentConnectionData {
    /// In seconds.
    pub connection_duration: u32,
    pub remote_endpoint: Endpoint,
    pub node_id: NodeId,
    pub clock_offset: Microseconds,
    pub round_trip_delay: Microseconds,
    pub connection_direction: EnumType<u8, PeerConnectionDirection>,
    pub firewalled: EnumType<u8, FirewalledState>,
    pub user_data: VariantObject,
}

impl PartialEq for CurrentConnectionData {
    fn eq(&self, other: &Self) -> bool {
        self.connection_duration == other.connection_duration
            && self.remote_endpoint == other.remote_endpoint
            && self.node_id == other.node_id
            && self.clock_offset == other.clock_offset
            && self.round_trip_delay == other.round_trip_delay
            && self.connection_direction == other.connection_direction
            && self.firewalled == other.firewalled
            && variant_objects_equal(&self.user_data, &other.user_data)
    }
}

impl Pack for CurrentConnectionData {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.connection_duration.pack(stream, child)?;
        pack_endpoint(&self.remote_endpoint, stream, child)?;
        pack_node_id(&self.node_id, stream, child)?;
        pack_microseconds(&self.clock_offset, stream, child)?;
        pack_microseconds(&self.round_trip_delay, stream, child)?;
        self.connection_direction.pack(stream, child)?;
        self.firewalled.pack(stream, child)?;
        pack_variant_object(&self.user_data, stream, child)
    }
}

impl Unpack for CurrentConnectionData {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(CurrentConnectionData {
            connection_duration: Unpack::unpack(stream, child)?,
            remote_endpoint: unpack_endpoint(stream, child)?,
            node_id: unpack_node_id(stream, child)?,
            clock_offset: unpack_microseconds(stream, child)?,
            round_trip_delay: unpack_microseconds(stream, child)?,
            connection_direction: Unpack::unpack(stream, child)?,
            firewalled: Unpack::unpack(stream, child)?,
            user_data: unpack_variant_object(stream, child)?,
        })
    }
}

impl ToVariant for CurrentConnectionData {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push(
            "connection_duration",
            self.connection_duration.to_variant(depth)?,
        );
        object.push(
            "remote_endpoint",
            endpoint_to_variant(&self.remote_endpoint, depth)?,
        );
        object.push("node_id", node_id_to_variant(&self.node_id, depth)?);
        object.push("clock_offset", self.clock_offset.to_variant(depth)?);
        object.push("round_trip_delay", self.round_trip_delay.to_variant(depth)?);
        object.push(
            "connection_direction",
            enum_field_to_variant(&self.connection_direction, depth)?,
        );
        object.push("firewalled", enum_field_to_variant(&self.firewalled, depth)?);
        object.push("user_data", self.user_data.to_variant(depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for CurrentConnectionData {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = CurrentConnectionData::default();
        if let Some(item) = object.get("connection_duration") {
            result.connection_duration = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("remote_endpoint") {
            result.remote_endpoint = endpoint_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("node_id") {
            result.node_id = node_id_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("clock_offset") {
            result.clock_offset = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("round_trip_delay") {
            result.round_trip_delay = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("connection_direction") {
            result.connection_direction = enum_field_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("firewalled") {
            result.firewalled = enum_field_from_variant(item, depth)?;
        }
        if let Some(item) = object.get("user_data") {
            result.user_data = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// `get_current_connections_reply_message`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GetCurrentConnectionsReplyMessage {
    pub upload_rate_one_minute: u32,
    pub download_rate_one_minute: u32,
    pub upload_rate_fifteen_minutes: u32,
    pub download_rate_fifteen_minutes: u32,
    pub upload_rate_one_hour: u32,
    pub download_rate_one_hour: u32,
    pub current_connections: Vec<CurrentConnectionData>,
}

impl GetCurrentConnectionsReplyMessage {
    pub const TYPE: CoreMessageType = CoreMessageType::GetCurrentConnectionsReplyMessage;
}

impl MessagePayload for GetCurrentConnectionsReplyMessage {
    const MESSAGE_TYPE: u32 = CoreMessageType::GetCurrentConnectionsReplyMessage.value();
}

impl Pack for GetCurrentConnectionsReplyMessage {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.upload_rate_one_minute.pack(stream, child)?;
        self.download_rate_one_minute.pack(stream, child)?;
        self.upload_rate_fifteen_minutes.pack(stream, child)?;
        self.download_rate_fifteen_minutes.pack(stream, child)?;
        self.upload_rate_one_hour.pack(stream, child)?;
        self.download_rate_one_hour.pack(stream, child)?;
        self.current_connections.pack(stream, child)
    }
}

impl Unpack for GetCurrentConnectionsReplyMessage {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(GetCurrentConnectionsReplyMessage {
            upload_rate_one_minute: Unpack::unpack(stream, child)?,
            download_rate_one_minute: Unpack::unpack(stream, child)?,
            upload_rate_fifteen_minutes: Unpack::unpack(stream, child)?,
            download_rate_fifteen_minutes: Unpack::unpack(stream, child)?,
            upload_rate_one_hour: Unpack::unpack(stream, child)?,
            download_rate_one_hour: Unpack::unpack(stream, child)?,
            current_connections: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for GetCurrentConnectionsReplyMessage {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push(
            "upload_rate_one_minute",
            self.upload_rate_one_minute.to_variant(depth)?,
        );
        object.push(
            "download_rate_one_minute",
            self.download_rate_one_minute.to_variant(depth)?,
        );
        object.push(
            "upload_rate_fifteen_minutes",
            self.upload_rate_fifteen_minutes.to_variant(depth)?,
        );
        object.push(
            "download_rate_fifteen_minutes",
            self.download_rate_fifteen_minutes.to_variant(depth)?,
        );
        object.push(
            "upload_rate_one_hour",
            self.upload_rate_one_hour.to_variant(depth)?,
        );
        object.push(
            "download_rate_one_hour",
            self.download_rate_one_hour.to_variant(depth)?,
        );
        object.push(
            "current_connections",
            self.current_connections.to_variant(depth)?,
        );
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for GetCurrentConnectionsReplyMessage {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = GetCurrentConnectionsReplyMessage::default();
        if let Some(item) = object.get("upload_rate_one_minute") {
            result.upload_rate_one_minute = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("download_rate_one_minute") {
            result.download_rate_one_minute = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("upload_rate_fifteen_minutes") {
            result.upload_rate_fifteen_minutes = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("download_rate_fifteen_minutes") {
            result.download_rate_fifteen_minutes = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("upload_rate_one_hour") {
            result.upload_rate_one_hour = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("download_rate_one_hour") {
            result.download_rate_one_hour = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("current_connections") {
            result.current_connections = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

/// Structural equality of two variant objects, since `fc-base`'s
/// [`VariantObject`] has no `PartialEq`.
fn variant_objects_equal(left: &VariantObject, right: &VariantObject) -> bool {
    if left.size() != right.size() {
        return false;
    }
    for (a, b) in left.iter().zip(right.iter()) {
        if a.key() != b.key() || !a.value().identical(b.value()) {
            return false;
        }
    }
    true
}

/// `Exception` has no `PartialEq`; compare its variant form.
fn exceptions_equal(left: &Exception, right: &Exception) -> bool {
    match (left.to_variant(200), right.to_variant(200)) {
        (Ok(a), Ok(b)) => a.identical(&b),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_base::exception::{data, ExceptionKind, LogContext};
    use fc_io::raw::{pack, unpack};

    fn item_hash(byte: u8) -> ItemHash {
        Ripemd160::from_bytes([byte; 20])
    }

    fn node_id(byte: u8) -> NodeId {
        let mut bytes = [byte; 33];
        bytes[0] = 0x02;
        PublicKeyData::new(bytes)
    }

    fn signature(byte: u8) -> CompactSignature {
        CompactSignature::new([byte; 65])
    }

    fn endpoint() -> Endpoint {
        Endpoint::from_string("192.168.1.2:8080").unwrap()
    }

    fn user_data() -> VariantObject {
        let mut object = MutableVariantObject::new();
        object.set("version", Variant::String("7.0".to_string()));
        object.set("count", Variant::Uint64(3));
        object.set(
            "nested",
            Variant::Array(vec![Variant::Bool(true), Variant::Null]),
        );
        object.into_object()
    }

    fn exception() -> Exception {
        let mut error = Exception::from_kind(ExceptionKind::Assert);
        error.append_log(LogMessage::with_data(
            LogContext {
                file: "node.cpp".to_string(),
                line: 7,
                method: "on_message".to_string(),
                thread_name: "p2p".to_string(),
                ..LogContext::default()
            },
            "bad ${x}",
            data(&[("x", Variant::Int64(3))]),
        ));
        error
    }

    fn check_wire<T: Pack + Unpack + PartialEq + fmt::Debug>(value: &T) {
        let bytes = pack(value).unwrap();
        let restored: T = unpack(&bytes).unwrap();
        assert_eq!(&restored, value, "wire value");
        assert_eq!(pack(&restored).unwrap(), bytes, "wire bytes");
    }

    fn check_variant<T: ToVariant + FromVariant>(value: &T) {
        let variant = value.to_variant(50).unwrap();
        let restored = T::from_variant(&variant, 50).unwrap();
        let again = restored.to_variant(50).unwrap();
        assert!(variant.identical(&again), "variant round trip: {variant:?}");
    }

    fn check_both<T: Pack + Unpack + ToVariant + FromVariant + PartialEq + fmt::Debug>(value: &T) {
        check_wire(value);
        check_variant(value);
    }

    fn check_enum<E: ReflectedEnum + PartialEq + fmt::Debug>(values: &[E]) {
        for value in values {
            // The variant is the enumerator name, both ways.
            let variant = enum_to_variant(*value);
            assert_eq!(variant.as_string().unwrap(), value.name());
            assert_eq!(enum_from_variant::<E>(&variant).unwrap(), *value);
            // The numeric string form is accepted too.
            let number = value.to_int().to_string();
            assert_eq!(enum_from_variant::<E>(&Variant::String(number)).unwrap(), *value);
            // fc::enum_type packs as the underlying uint8_t.
            let wrapped: EnumType<u8, E> = EnumType::new(*value);
            let bytes = pack(&wrapped).unwrap();
            assert_eq!(bytes, vec![value.to_int()]);
            assert_eq!(unpack::<EnumType<u8, E>>(&bytes).unwrap(), wrapped);
            // The reflected enum_type variant is the enum's variant.
            assert_eq!(
                enum_field_to_variant(&wrapped, 5).unwrap(),
                variant
            );
            assert_eq!(enum_field_from_variant::<E>(&variant, 5).unwrap(), wrapped);
        }
    }

    #[test]
    fn core_message_type_tags_match_the_cpp() {
        assert_eq!(CoreMessageType::TrxMessage.value(), 1000);
        assert_eq!(CoreMessageType::BlockMessage.value(), 1001);
        assert_eq!(CoreMessageType::CoreMessageTypeFirst.value(), 5000);
        assert_eq!(CoreMessageType::ItemIdsInventoryMessage.value(), 5001);
        assert_eq!(
            CoreMessageType::BlockchainItemIdsInventoryMessage.value(),
            5002
        );
        assert_eq!(CoreMessageType::FetchBlockchainItemIdsMessage.value(), 5003);
        assert_eq!(CoreMessageType::FetchItemsMessage.value(), 5004);
        assert_eq!(CoreMessageType::ItemNotAvailableMessage.value(), 5005);
        assert_eq!(CoreMessageType::HelloMessage.value(), 5006);
        assert_eq!(CoreMessageType::ConnectionAcceptedMessage.value(), 5007);
        assert_eq!(CoreMessageType::ConnectionRejectedMessage.value(), 5008);
        assert_eq!(CoreMessageType::AddressRequestMessage.value(), 5009);
        assert_eq!(CoreMessageType::AddressMessage.value(), 5010);
        assert_eq!(CoreMessageType::ClosingConnectionMessage.value(), 5011);
        assert_eq!(CoreMessageType::CurrentTimeRequestMessage.value(), 5012);
        assert_eq!(CoreMessageType::CurrentTimeReplyMessage.value(), 5013);
        assert_eq!(CoreMessageType::CheckFirewallMessage.value(), 5014);
        assert_eq!(CoreMessageType::CheckFirewallReplyMessage.value(), 5015);
        assert_eq!(
            CoreMessageType::GetCurrentConnectionsRequestMessage.value(),
            5016
        );
        assert_eq!(
            CoreMessageType::GetCurrentConnectionsReplyMessage.value(),
            5017
        );
        assert_eq!(CoreMessageType::CoreMessageTypeLast.value(), 5099);
        assert_eq!(CoreMessageType::ALL.len(), 21);
    }

    #[test]
    fn core_message_type_lookup_and_names() {
        for message_type in CoreMessageType::ALL {
            assert_eq!(
                CoreMessageType::from_value(message_type.value()),
                Some(message_type)
            );
            assert_eq!(
                CoreMessageType::from_name(message_type.name()),
                Some(message_type)
            );
            assert_eq!(
                CoreMessageType::from_name(&message_type.value().to_string()),
                Some(message_type)
            );
            // The variant form is the name.
            let variant = message_type.to_variant(1).unwrap();
            assert_eq!(
                CoreMessageType::from_variant(&variant, 1).unwrap(),
                message_type
            );
        }
        // Unknown tags: 0, in-between values and the future range.
        assert_eq!(CoreMessageType::from_value(0), None);
        assert_eq!(CoreMessageType::from_value(1002), None);
        assert_eq!(CoreMessageType::from_value(5000 + 18), None);
        assert_eq!(CoreMessageType::from_value(5100), None);
        assert_eq!(CoreMessageType::from_name("nope"), None);
        assert_eq!(CoreMessageType::from_name("1002"), None);
        assert!(CoreMessageType::from_variant(&Variant::String("nope".into()), 1).is_err());
        // The reserved range is 5000..=5099, even for unassigned tags.
        assert!(!CoreMessageType::is_reserved(1001));
        assert!(CoreMessageType::is_reserved(5000));
        assert!(CoreMessageType::is_reserved(5050));
        assert!(CoreMessageType::is_reserved(5099));
        assert!(!CoreMessageType::is_reserved(5100));
    }

    #[test]
    fn rejection_reason_conversions() {
        check_enum(&[
            RejectionReasonCode::Unspecified,
            RejectionReasonCode::DifferentChain,
            RejectionReasonCode::AlreadyConnected,
            RejectionReasonCode::ConnectedToSelf,
            RejectionReasonCode::NotAcceptingConnections,
            RejectionReasonCode::Blocked,
            RejectionReasonCode::InvalidHelloMessage,
            RejectionReasonCode::ClientTooOld,
        ]);
        assert_eq!(RejectionReasonCode::Unspecified.to_int(), 0);
        assert_eq!(RejectionReasonCode::ClientTooOld.to_int(), 7);
        assert_eq!(
            RejectionReasonCode::from_int(200),
            RejectionReasonCode::Unspecified
        );
        assert_eq!(RejectionReasonCode::from_int64(2), Some(RejectionReasonCode::AlreadyConnected));
        assert_eq!(RejectionReasonCode::from_int64(8), None);
        assert!(enum_from_variant::<RejectionReasonCode>(&Variant::String("bogus".into())).is_err());
        assert!(enum_from_variant::<RejectionReasonCode>(&Variant::String("99".into())).is_err());
        assert_eq!(
            enum_from_variant::<RejectionReasonCode>(&Variant::Int64(5)).unwrap(),
            RejectionReasonCode::Blocked
        );
    }

    #[test]
    fn direction_and_firewall_conversions() {
        check_enum(&[
            PeerConnectionDirection::Unknown,
            PeerConnectionDirection::Inbound,
            PeerConnectionDirection::Outbound,
        ]);
        check_enum(&[
            FirewalledState::Unknown,
            FirewalledState::Firewalled,
            FirewalledState::NotFirewalled,
        ]);
        check_enum(&[
            FirewallCheckResult::UnableToCheck,
            FirewallCheckResult::UnableToConnect,
            FirewallCheckResult::ConnectionSuccessful,
        ]);
        assert_eq!(
            PeerConnectionDirection::from_int(9),
            PeerConnectionDirection::Unknown
        );
        assert_eq!(FirewalledState::from_int(9), FirewalledState::Unknown);
        assert_eq!(
            FirewallCheckResult::from_int(9),
            FirewallCheckResult::UnableToCheck
        );
    }

    #[test]
    fn item_id_round_trip() {
        let item = ItemId::new(1001, item_hash(0xab));
        check_both(&item);
        // The wire form is the type then the 20 hash bytes.
        let bytes = pack(&item).unwrap();
        assert_eq!(&bytes[..4], &1001u32.to_le_bytes());
        assert_eq!(&bytes[4..], &[0xab; 20]);
        assert_eq!(ItemId::default().item_type, 0);
    }

    #[test]
    fn trx_message_round_trip() {
        let message = TrxMessage::new(SignedTransaction::default());
        check_both(&message);
        assert_eq!(TrxMessage::TYPE, CoreMessageType::TrxMessage);
        assert_eq!(TrxMessage::MESSAGE_TYPE, 1000);
    }

    #[test]
    fn block_message_round_trip() {
        let message = BlockMessage::new(SignedBlock::default()).unwrap();
        check_both(&message);
        assert_eq!(message.block_id, message.block.header.id().unwrap());
        assert_eq!(BlockMessage::MESSAGE_TYPE, 1001);
    }

    #[test]
    fn item_ids_inventory_round_trip() {
        let message = ItemIdsInventoryMessage::new(
            1000,
            vec![item_hash(1), item_hash(2), item_hash(3)],
        );
        check_both(&message);
        assert_eq!(ItemIdsInventoryMessage::MESSAGE_TYPE, 5001);
    }

    #[test]
    fn blockchain_item_ids_inventory_round_trip() {
        let message =
            BlockchainItemIdsInventoryMessage::new(42, 1001, vec![item_hash(4), item_hash(5)]);
        check_both(&message);
        // Declaration order: total, type, hashes.
        let bytes = pack(&message).unwrap();
        assert_eq!(&bytes[..4], &42u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &1001u32.to_le_bytes());
        assert_eq!(BlockchainItemIdsInventoryMessage::MESSAGE_TYPE, 5002);
    }

    #[test]
    fn fetch_blockchain_item_ids_round_trip() {
        let message = FetchBlockchainItemIdsMessage::new(1001, vec![item_hash(6)]);
        check_both(&message);
        assert_eq!(FetchBlockchainItemIdsMessage::MESSAGE_TYPE, 5003);
    }

    #[test]
    fn fetch_items_round_trip() {
        let message = FetchItemsMessage::new(1000, vec![item_hash(7), item_hash(8)]);
        check_both(&message);
        assert_eq!(FetchItemsMessage::MESSAGE_TYPE, 5004);
    }

    #[test]
    fn item_not_available_round_trip() {
        let message = ItemNotAvailableMessage::new(ItemId::new(1001, item_hash(9)));
        check_both(&message);
        assert_eq!(ItemNotAvailableMessage::MESSAGE_TYPE, 5005);
    }

    #[test]
    fn hello_message_round_trip() {
        let message = HelloMessage::new(
            "BitShares/7.0".to_string(),
            CORE_PROTOCOL_VERSION,
            Address::from_string("10.0.0.1").unwrap(),
            1776,
            1777,
            node_id(2),
            signature(0x11),
            Sha256::from_bytes([0x33; 32]),
            user_data(),
        );
        check_both(&message);
        // Field order on the wire: agent, version, address, ports, key,
        // signature, chain id, then the variant object.
        let bytes = pack(&message).unwrap();
        let mut expected = Vec::new();
        "BitShares/7.0".pack(&mut expected, 100).unwrap();
        CORE_PROTOCOL_VERSION.pack(&mut expected, 100).unwrap();
        Address::from_string("10.0.0.1").unwrap().to_u32().pack(&mut expected, 100).unwrap();
        1776u16.pack(&mut expected, 100).unwrap();
        1777u16.pack(&mut expected, 100).unwrap();
        assert_eq!(&bytes[..expected.len()], &expected[..]);
        assert_eq!(HelloMessage::MESSAGE_TYPE, 5006);
    }

    #[test]
    fn empty_messages_round_trip() {
        check_both(&ConnectionAcceptedMessage);
        check_both(&AddressRequestMessage);
        check_both(&GetCurrentConnectionsRequestMessage);
        assert_eq!(ConnectionAcceptedMessage::MESSAGE_TYPE, 5007);
        assert_eq!(AddressRequestMessage::MESSAGE_TYPE, 5009);
        assert_eq!(GetCurrentConnectionsRequestMessage::MESSAGE_TYPE, 5016);
        // Empty payloads are zero bytes on the wire.
        assert!(pack(&ConnectionAcceptedMessage).unwrap().is_empty());
        assert!(pack(&AddressRequestMessage).unwrap().is_empty());
    }

    #[test]
    fn connection_rejected_round_trip() {
        let message = ConnectionRejectedMessage::new(
            "BitShares/7.0".to_string(),
            CORE_PROTOCOL_VERSION,
            endpoint(),
            RejectionReasonCode::AlreadyConnected,
            "already connected".to_string(),
        );
        check_both(&message);
        assert_eq!(message.reason_code.value, RejectionReasonCode::AlreadyConnected);
        // The reason code is one byte after the endpoint's 4 + 2 bytes.
        let bytes = pack(&message).unwrap();
        let agent_len = 1 + "BitShares/7.0".len();
        let position = agent_len + 4 + 4 + 2;
        assert_eq!(bytes[position], 2);
        assert_eq!(ConnectionRejectedMessage::MESSAGE_TYPE, 5008);
    }

    #[test]
    fn address_info_and_message_round_trip() {
        let info = AddressInfo::new(
            endpoint(),
            TimePointSec::new(1_234_567_890),
            Microseconds::new(1_500),
            node_id(3),
            PeerConnectionDirection::Inbound,
            FirewalledState::NotFirewalled,
        );
        check_both(&info);
        assert_eq!(info.direction.value, PeerConnectionDirection::Inbound);
        let message = AddressMessage {
            addresses: vec![info, AddressInfo::default()],
        };
        check_both(&message);
        assert_eq!(AddressMessage::MESSAGE_TYPE, 5010);
    }

    #[test]
    fn closing_connection_round_trip() {
        let without_error = ClosingConnectionMessage::new("bye".to_string(), false, None);
        check_both(&without_error);
        // An unset optional is omitted from the variant object.
        let variant = without_error.to_variant(20).unwrap();
        assert!(!variant.get_object().unwrap().contains("error"));

        let with_error = ClosingConnectionMessage::new(
            "boom".to_string(),
            true,
            Some(exception()),
        );
        check_both(&with_error);
        // A present null reads back as None, like fc::optional.
        let mut null = MutableVariantObject::new();
        null.set("error", Variant::Null);
        assert!(ClosingConnectionMessage::from_variant(&null.into_object().as_variant(), 20)
            .unwrap()
            .error
            .is_none());
        assert_eq!(ClosingConnectionMessage::MESSAGE_TYPE, 5011);
    }

    #[test]
    fn current_time_messages_round_trip() {
        let request = CurrentTimeRequestMessage::new(TimePoint::new(Microseconds::new(
            1_000_000,
        )));
        check_both(&request);
        // time_point packs as int64 microseconds.
        assert_eq!(
            pack(&request).unwrap(),
            1_000_000i64.to_le_bytes().to_vec()
        );

        let reply = CurrentTimeReplyMessage::new(
            TimePoint::new(Microseconds::new(1_000_000)),
            TimePoint::new(Microseconds::new(2_000_000)),
            TimePoint::new(Microseconds::new(3_000_000)),
        );
        check_both(&reply);
        assert_eq!(CurrentTimeRequestMessage::MESSAGE_TYPE, 5012);
        assert_eq!(CurrentTimeReplyMessage::MESSAGE_TYPE, 5013);
    }

    #[test]
    fn check_firewall_round_trip() {
        let message = CheckFirewallMessage {
            node_id: node_id(4),
            endpoint_to_check: endpoint(),
        };
        check_both(&message);
        let reply = CheckFirewallReplyMessage {
            node_id: node_id(5),
            endpoint_checked: endpoint(),
            result: EnumType::new(FirewallCheckResult::ConnectionSuccessful),
        };
        check_both(&reply);
        assert_eq!(reply.result.value, FirewallCheckResult::ConnectionSuccessful);
        assert_eq!(CheckFirewallMessage::MESSAGE_TYPE, 5014);
        assert_eq!(CheckFirewallReplyMessage::MESSAGE_TYPE, 5015);
    }

    #[test]
    fn current_connection_data_and_reply_round_trip() {
        let data = CurrentConnectionData {
            connection_duration: 3600,
            remote_endpoint: endpoint(),
            node_id: node_id(6),
            clock_offset: Microseconds::new(-250),
            round_trip_delay: Microseconds::new(500),
            connection_direction: EnumType::new(PeerConnectionDirection::Outbound),
            firewalled: EnumType::new(FirewalledState::Firewalled),
            user_data: user_data(),
        };
        check_both(&data);

        let reply = GetCurrentConnectionsReplyMessage {
            upload_rate_one_minute: 1,
            download_rate_one_minute: 2,
            upload_rate_fifteen_minutes: 3,
            download_rate_fifteen_minutes: 4,
            upload_rate_one_hour: 5,
            download_rate_one_hour: 6,
            current_connections: vec![data, CurrentConnectionData::default()],
        };
        check_both(&reply);
        assert_eq!(GetCurrentConnectionsReplyMessage::MESSAGE_TYPE, 5017);
    }

    #[test]
    fn variant_objects_of_hello_round_trip() {
        let mut message = HelloMessage::default();
        message.user_data = user_data();
        let variant = message.to_variant(20).unwrap();
        let restored = HelloMessage::from_variant(&variant, 20).unwrap();
        assert!(variant_objects_equal(&message.user_data, &restored.user_data));
        assert_eq!(restored, message);
    }

    #[test]
    fn address_and_endpoint_wire_bytes_match_the_cpp() {
        // The address packs as its host-order uint32_t in little-endian:
        // 1.2.3.4 is 0x01020304, so the bytes are 04 03 02 01.
        let address = Address::from_string("1.2.3.4").unwrap();
        let mut bytes = Vec::new();
        pack_address(&address, &mut bytes, 10).unwrap();
        assert_eq!(bytes, vec![4, 3, 2, 1]);
        assert_eq!(unpack_address(&mut bytes.as_slice(), 10).unwrap(), address);

        // The endpoint adds the uint16_t port, 8080 = 0x1f90.
        let endpoint = Endpoint::from_string("1.2.3.4:8080").unwrap();
        let mut bytes = Vec::new();
        pack_endpoint(&endpoint, &mut bytes, 10).unwrap();
        assert_eq!(bytes, vec![4, 3, 2, 1, 0x90, 0x1f]);
        assert_eq!(unpack_endpoint(&mut bytes.as_slice(), 10).unwrap(), endpoint);
        // And the variant form is the string.
        assert_eq!(
            endpoint_to_variant(&endpoint, 1).unwrap().as_string().unwrap(),
            "1.2.3.4:8080"
        );
        assert_eq!(
            endpoint_from_variant(&Variant::String("1.2.3.4:8080".into()), 1).unwrap(),
            endpoint
        );
    }

    #[test]
    fn truncated_payloads_are_errors() {
        let hello = HelloMessage::new(
            "agent".to_string(),
            106,
            Address::from_string("1.2.3.4").unwrap(),
            1,
            2,
            node_id(1),
            signature(1),
            Sha256::default(),
            user_data(),
        );
        let bytes = pack(&hello).unwrap();
        for cut in [1, 4, 8, 16, 32, bytes.len() - 1] {
            assert!(
                unpack::<HelloMessage>(&bytes[..bytes.len() - cut]).is_err(),
                "cut {cut}"
            );
        }
        // The block message carries a nested transaction list.
        let block = BlockMessage::new(SignedBlock::default()).unwrap();
        let bytes = pack(&block).unwrap();
        assert!(unpack::<BlockMessage>(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn variant_errors_are_reported() {
        // A string where an object is expected.
        assert!(HelloMessage::from_variant(&Variant::String("x".into()), 20).is_err());
        // An unparsable endpoint.
        let mut object = MutableVariantObject::new();
        object.set("remote_endpoint", Variant::String("not an endpoint".into()));
        assert!(AddressInfo::from_variant(&object.into_object().as_variant(), 20).is_err());
        // A bad enum name.
        let mut object = MutableVariantObject::new();
        object.set("direction", Variant::String("sideways".into()));
        assert!(AddressInfo::from_variant(&object.into_object().as_variant(), 20).is_err());
        // A depth of zero is always rejected.
        assert!(HelloMessage::default().to_variant(0).is_err());
        assert!(HelloMessage::from_variant(&Variant::Null, 0).is_err());
    }
}
