//! The P2P message envelope, ported from
//! `libraries/net/include/graphene/net/message.hpp` and `libraries/net/message.cpp`.
//!
//! A [`Message`] is an 8-byte [`MessageHeader`] (a little-endian `size` and
//! `msg_type`) followed by `size` payload bytes. The header is always present
//! because the smallest encrypted packet is 8 bytes (blowfish), and the type
//! rides along in it because almost every channel has one.
//!
//! ## Two forms of a message
//!
//! The reflected C++ form of `message` is the header fields followed by
//! `std::vector<char> data`, so [`Pack`]/[`Unpack`] here write a varint length
//! before the payload. The network framing in `message_oriented_connection.cpp`
//! is different: it copies the 8 header bytes and then exactly `size` payload
//! bytes, padded to a 16-byte boundary, with no length prefix. Both are
//! represented:
//!
//! - [`Pack`]/[`Unpack`] for [`Message`] are the reflected form.
//! - [`Message::check_size`] and [`MessageHeader::check_size`] are the read
//!   loop's `FC_ASSERT( m.size.value() <= MAX_MESSAGE_SIZE )`.
//!
//! The C++ read loop rejects an oversized header before reading the payload;
//! the send path only logs when the message is too large, so
//! [`Message::from_payload`] does not enforce the limit either.
//!
//! ## Unknown message types
//!
//! The envelope never validates `msg_type`: it is just a `uint32_t`. A typed
//! read is [`Message::as_message`], whose `FC_ASSERT( msg_type.value() ==
//! T::type )` becomes [`MessageError::UnexpectedType`]. The node's dispatcher
//! (`node.cpp`) ignores an unhandled type between `core_message_type_first`
//! and `core_message_type_last` and treats anything else as an ordinary
//! message; [`CoreMessageType`](crate::core_messages::CoreMessageType) keeps
//! that range.
//!
//! ## Variant form
//!
//! `FC_REFLECT_DERIVED_NO_TYPENAME( message, (message_header), (data) )`
//! flattens the base, so the object is `{ "size", "msg_type", "data" }` with
//! `data` as a hexadecimal string (`to_variant(std::vector<char>)`). The
//! integer fields are written as `uint64` variants, as every `uint32_t` is.

use std::fmt;
use std::io::{Read, Write};

use fc_base::variant::{
    check_max_depth, FromVariant, ToVariant, Variant, VariantError, VariantType,
};
use fc_base::variant_object::MutableVariantObject;
use fc_crypto::hex;
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};
use fc_io::varint::UnsignedInt;
use protocol::types::hash_types::Ripemd160;

use crate::config::MAX_MESSAGE_SIZE;

/// `sizeof(message_header)`: two little-endian `uint32_t`.
pub const MESSAGE_HEADER_SIZE: usize = 8;

/// `message_hash_type`: the id of a message, `fc::ripemd160`.
pub type MessageHashType = Ripemd160;

/// `message_header`: the fixed 8-byte prefix of every message.
///
/// The C++ fields are `boost::endian::little_uint32_buf_t`, so they are
/// `uint32_t` values on the wire in little-endian order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct MessageHeader {
    /// Number of bytes in the message, capped at [`MAX_MESSAGE_SIZE`].
    pub size: u32,
    /// The message type; every channel gets a 32-bit type specifier.
    pub msg_type: u32,
}

impl MessageHeader {
    /// A header with these values.
    pub fn new(size: u32, msg_type: u32) -> Self {
        MessageHeader { size, msg_type }
    }

    /// The read loop's size assertion.
    pub fn check_size(&self) -> Result<(), MessageError> {
        check_message_size(self.size)
    }
}

/// `FC_ASSERT( m.size.value() <= MAX_MESSAGE_SIZE )`, as a `Result`.
pub fn check_message_size(size: u32) -> Result<(), MessageError> {
    if size as usize <= MAX_MESSAGE_SIZE {
        Ok(())
    } else {
        Err(MessageError::MessageTooLarge {
            size,
            max: MAX_MESSAGE_SIZE,
        })
    }
}

/// A message envelope: the header plus the payload bytes.
///
/// The C++ `message` inherits from `message_header`; the Rust port composes the
/// [`MessageHeader`] instead, like the other inheritance ports in this
/// workspace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    /// The 8-byte header.
    pub header: MessageHeader,
    /// The payload, `std::vector<char>` in C++.
    pub data: Vec<u8>,
}

impl Message {
    /// An envelope with an explicit header and payload.
    pub fn new(header: MessageHeader, data: Vec<u8>) -> Self {
        Message { header, data }
    }

    /// An envelope whose `size` is the payload length.
    pub fn with_data(msg_type: u32, data: Vec<u8>) -> Self {
        let size = data.len() as u32;
        Message {
            header: MessageHeader { size, msg_type },
            data,
        }
    }

    /// `message(const T& m)`: `msg_type = T::type`, `data = fc::raw::pack(m)`
    /// and `size = data.size()`.
    ///
    /// The C++ constructor is not size-limited; the send path only warns.
    pub fn from_payload<T: MessagePayload + Pack>(value: &T) -> Result<Self, MessageError> {
        let data = fc_io::raw::pack(value)?;
        Ok(Message::with_data(T::MESSAGE_TYPE, data))
    }

    /// `size`.
    pub fn size(&self) -> u32 {
        self.header.size
    }

    /// `msg_type`.
    pub fn msg_type(&self) -> u32 {
        self.header.msg_type
    }

    /// The read loop's size assertion.
    pub fn check_size(&self) -> Result<(), MessageError> {
        self.header.check_size()
    }

    /// Whether the envelope is larger than [`MAX_MESSAGE_SIZE`].
    pub fn exceeds_max_size(&self) -> bool {
        self.header.size as usize > MAX_MESSAGE_SIZE
    }

    /// Whether the envelope's type is `T::type`.
    pub fn is_type<T: MessagePayload>(&self) -> bool {
        self.header.msg_type == T::MESSAGE_TYPE
    }

    /// `message_hash_type id() const`: RIPEMD-160 of the payload.
    pub fn id(&self) -> MessageHashType {
        Ripemd160::hash(&self.data)
    }

    /// `message::as<T>()`: check the type, then unpack the payload.
    ///
    /// The C++ asserts the type and unpacks from the payload bytes (trailing
    /// bytes are ignored, as everywhere in `fc::raw`).
    pub fn as_message<T: MessagePayload + Unpack>(&self) -> Result<T, MessageError> {
        if self.header.msg_type != T::MESSAGE_TYPE {
            return Err(MessageError::UnexpectedType {
                expected: T::MESSAGE_TYPE,
                actual: self.header.msg_type,
            });
        }
        fc_io::raw::unpack::<T>(&self.data).map_err(MessageError::Pack)
    }
}

/// `T::type`: the message type that a payload struct names.
pub trait MessagePayload {
    /// The `static const core_message_type_enum type` of the C++ struct, as a
    /// plain `uint32_t` so that this module stays independent of the message
    /// list.
    const MESSAGE_TYPE: u32;
}

/// A failed envelope operation.
#[derive(Debug)]
pub enum MessageError {
    /// The header's `size` is above [`MAX_MESSAGE_SIZE`].
    MessageTooLarge {
        /// The size in the header.
        size: u32,
        /// The configured maximum.
        max: usize,
    },
    /// `msg_type.value() == T::type` failed.
    UnexpectedType {
        /// The type that `T` names.
        expected: u32,
        /// The type in the envelope.
        actual: u32,
    },
    /// The payload did not unpack.
    Pack(PackError),
}

impl fmt::Display for MessageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MessageError::MessageTooLarge { size, max } => {
                write!(f, "message size {size} exceeds MAX_MESSAGE_SIZE {max}")
            }
            MessageError::UnexpectedType { expected, actual } => write!(
                f,
                "error unpacking network message: {} !=? {}",
                expected, actual
            ),
            MessageError::Pack(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for MessageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            MessageError::Pack(error) => Some(error),
            _ => None,
        }
    }
}

impl From<PackError> for MessageError {
    fn from(error: PackError) -> Self {
        MessageError::Pack(error)
    }
}

impl Pack for MessageHeader {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.size.pack(stream, child)?;
        self.msg_type.pack(stream, child)
    }
}

impl Unpack for MessageHeader {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(MessageHeader {
            size: Unpack::unpack(stream, child)?,
            msg_type: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for MessageHeader {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("size", self.size.to_variant(depth)?);
        object.push("msg_type", self.msg_type.to_variant(depth)?);
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for MessageHeader {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = MessageHeader::default();
        if let Some(item) = object.get("size") {
            result.size = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("msg_type") {
            result.msg_type = FromVariant::from_variant(item, depth)?;
        }
        Ok(result)
    }
}

impl Pack for Message {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        // FC_REFLECT_DERIVED flattens the base: its fields come first, at the
        // same depth as the derived fields.
        self.header.pack(stream, child)?;
        // std::vector<char>: varint length, then the bytes.
        let data_depth = check_depth(child)?;
        UnsignedInt(self.data.len() as u64).pack(stream, data_depth)?;
        stream.write_all(&self.data).map_err(PackError::Io)
    }
}

impl Unpack for Message {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        let header = MessageHeader::unpack(stream, child)?;
        let data_depth = check_depth(child)?;
        let length = UnsignedInt::unpack(stream, data_depth)?.0;
        fc_io::raw_fwd::check_array_size(length)?;
        let mut data = vec![0u8; length as usize];
        stream.read_exact(&mut data).map_err(PackError::Io)?;
        Ok(Message { header, data })
    }
}

impl ToVariant for Message {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let mut object = MutableVariantObject::new();
        object.push("size", self.header.size.to_variant(depth)?);
        object.push("msg_type", self.header.msg_type.to_variant(depth)?);
        // to_variant(std::vector<char>) is a hexadecimal string.
        object.push("data", Variant::String(hex::to_hex(&self.data)));
        Ok(object.into_object().as_variant())
    }
}

impl FromVariant for Message {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let depth = max_depth - 1;
        let object = value.get_object()?;
        let mut result = Message::default();
        if let Some(item) = object.get("size") {
            result.header.size = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("msg_type") {
            result.header.msg_type = FromVariant::from_variant(item, depth)?;
        }
        if let Some(item) = object.get("data") {
            result.data = hex_to_bytes(&item.as_string()?)?;
        }
        Ok(result)
    }
}

/// `from_variant(std::vector<char>)`: decode the hex text into exactly
/// `text.len() / 2` bytes.
fn hex_to_bytes(text: &str) -> Result<Vec<u8>, VariantError> {
    let mut bytes = vec![0u8; text.len() / 2];
    if !bytes.is_empty() {
        let written = hex::from_hex(text.as_bytes(), &mut bytes).map_err(|_| {
            VariantError::BadCast {
                from: VariantType::String,
                to: "std::vector<char>",
            }
        })?;
        if written != bytes.len() {
            return Err(VariantError::BadCast {
                from: VariantType::String,
                to: "std::vector<char>",
            });
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    /// A payload with one field, to exercise the envelope generically.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct TestPayload {
        value: u32,
    }

    impl MessagePayload for TestPayload {
        const MESSAGE_TYPE: u32 = 1000;
    }

    impl Pack for TestPayload {
        fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
            let child = check_depth(depth)?;
            self.value.pack(stream, child)
        }
    }

    impl Unpack for TestPayload {
        fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
            let child = check_depth(depth)?;
            Ok(TestPayload {
                value: Unpack::unpack(stream, child)?,
            })
        }
    }

    /// The empty `connection_accepted_message` shape.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    struct EmptyPayload;

    impl MessagePayload for EmptyPayload {
        const MESSAGE_TYPE: u32 = 5007;
    }

    impl Pack for EmptyPayload {
        fn pack<W: Write + ?Sized>(&self, _stream: &mut W, depth: u32) -> Result<(), PackError> {
            check_depth(depth)?;
            Ok(())
        }
    }

    impl Unpack for EmptyPayload {
        fn unpack<R: Read + ?Sized>(_stream: &mut R, depth: u32) -> Result<Self, PackError> {
            check_depth(depth)?;
            Ok(EmptyPayload)
        }
    }

    fn sample_message() -> Message {
        Message::with_data(1000, vec![1, 2, 3, 4, 5])
    }

    #[test]
    fn header_wire_is_two_little_endian_words() {
        let header = MessageHeader::new(0x1122_3344, 0x5566_7788);
        let bytes = pack(&header).unwrap();
        assert_eq!(bytes, vec![0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55]);
        assert_eq!(unpack::<MessageHeader>(&bytes).unwrap(), header);
        assert_eq!(bytes.len(), MESSAGE_HEADER_SIZE);
    }

    #[test]
    fn header_variant_round_trip() {
        let header = MessageHeader::new(7, 1000);
        let variant = header.to_variant(5).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 2);
        assert_eq!(object.get("size"), Some(&Variant::Uint64(7)));
        assert_eq!(object.get("msg_type"), Some(&Variant::Uint64(1000)));
        assert_eq!(
            MessageHeader::from_variant(&variant, 5).unwrap(),
            header
        );
        // Missing fields stay at their defaults, as the C++ visitor leaves them.
        let empty = Variant::Object(Default::default());
        assert_eq!(
            MessageHeader::from_variant(&empty, 5).unwrap(),
            MessageHeader::default()
        );
    }

    #[test]
    fn message_wire_is_header_then_length_prefixed_payload() {
        let message = sample_message();
        let bytes = pack(&message).unwrap();
        assert_eq!(
            bytes,
            vec![5, 0, 0, 0, 0xe8, 0x03, 0, 0, 5, 1, 2, 3, 4, 5]
        );
        assert_eq!(unpack::<Message>(&bytes).unwrap(), message);
    }

    #[test]
    fn message_variant_round_trip() {
        let message = sample_message();
        let variant = message.to_variant(5).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 3);
        assert_eq!(object.get("size"), Some(&Variant::Uint64(5)));
        assert_eq!(object.get("msg_type"), Some(&Variant::Uint64(1000)));
        assert_eq!(
            object.get("data"),
            Some(&Variant::String("0102030405".to_string()))
        );
        let restored = Message::from_variant(&variant, 5).unwrap();
        assert_eq!(restored, message);
        assert!(variant.identical(&restored.to_variant(5).unwrap()));

        // The data field is the reflected std::vector<char> hex form.
        let mut odd = MutableVariantObject::new();
        odd.set("size", Variant::Uint64(0));
        odd.set("msg_type", Variant::Uint64(0));
        odd.set("data", Variant::String("abc".to_string()));
        let odd = odd.into_object().as_variant();
        // "abc" is three nibbles: one full byte, with the trailing nibble lost
        // because the target is sized to len/2.
        assert_eq!(Message::from_variant(&odd, 5).unwrap().data, vec![0xab]);
        let mut bad = MutableVariantObject::new();
        bad.set("data", Variant::String("zz".to_string()));
        let bad = bad.into_object().as_variant();
        assert!(matches!(
            Message::from_variant(&bad, 5),
            Err(VariantError::BadCast { .. })
        ));
    }

    #[test]
    fn max_message_size_is_enforced() {
        let limit = MAX_MESSAGE_SIZE as u32;
        assert!(check_message_size(limit).is_ok());
        assert!(check_message_size(0).is_ok());
        assert_eq!(
            check_message_size(limit + 1).unwrap_err().to_string(),
            format!("message size {} exceeds MAX_MESSAGE_SIZE {}", limit + 1, MAX_MESSAGE_SIZE)
        );
        let header = MessageHeader::new(limit, 1);
        assert!(header.check_size().is_ok());
        let header = MessageHeader::new(limit + 1, 1);
        assert!(header.check_size().is_err());
        let mut message = sample_message();
        assert!(!message.exceeds_max_size());
        assert!(message.check_size().is_ok());
        message.header.size = limit + 1;
        assert!(message.exceeds_max_size());
        assert!(message.check_size().is_err());
    }

    #[test]
    fn truncated_envelopes_are_errors() {
        let bytes = pack(&sample_message()).unwrap();
        // A partial header.
        assert!(unpack::<MessageHeader>(&bytes[..7]).is_err());
        assert!(unpack::<Message>(&bytes[..7]).is_err());
        // The payload length says five but only three bytes follow.
        assert!(unpack::<Message>(&bytes[..bytes.len() - 2]).is_err());
        // The data length prefix is missing.
        assert!(unpack::<Message>(&bytes[..9]).is_err());
    }

    #[test]
    fn payload_type_check_and_unpack() {
        let message = Message::from_payload(&TestPayload { value: 42 }).unwrap();
        assert_eq!(message.msg_type(), TestPayload::MESSAGE_TYPE);
        assert_eq!(message.size(), 4);
        assert!(message.is_type::<TestPayload>());
        assert!(!message.is_type::<EmptyPayload>());
        assert_eq!(
            message.as_message::<TestPayload>().unwrap(),
            TestPayload { value: 42 }
        );
        let error = message.as_message::<EmptyPayload>().unwrap_err();
        assert!(matches!(
            error,
            MessageError::UnexpectedType {
                expected: 5007,
                actual: 1000
            }
        ));

        let empty = Message::from_payload(&EmptyPayload).unwrap();
        assert_eq!(empty.size(), 0);
        assert_eq!(empty.as_message::<EmptyPayload>().unwrap(), EmptyPayload);

        // A payload that is too short for its type.
        let short = Message::with_data(TestPayload::MESSAGE_TYPE, vec![1, 2]);
        assert!(short.as_message::<TestPayload>().is_err());
    }

    #[test]
    fn unknown_message_types_still_parse() {
        // The envelope carries any type value; only a typed read checks it.
        let unknown = Message::with_data(1234, vec![9, 9]);
        let bytes = pack(&unknown).unwrap();
        assert_eq!(unpack::<Message>(&bytes).unwrap(), unknown);
        assert!(unknown.as_message::<TestPayload>().is_err());
        // The reserved core range is not special to the envelope.
        let reserved = Message::with_data(5050, Vec::new());
        assert_eq!(unpack::<Message>(&pack(&reserved).unwrap()).unwrap(), reserved);
    }

    #[test]
    fn message_id_hashes_only_the_payload() {
        let message = sample_message();
        assert_eq!(message.id(), Ripemd160::hash(&message.data));
        let mut other = message.clone();
        other.header.msg_type = 77;
        assert_eq!(other.id(), message.id());
        other.data.push(6);
        assert_ne!(other.id(), message.id());
    }

    #[test]
    fn variant_depth_limits_are_checked() {
        assert!(sample_message().to_variant(0).is_err());
        assert!(Message::from_variant(&Variant::Null, 0).is_err());
    }
}
