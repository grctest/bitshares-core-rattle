//! Vote ids, ported from `libraries/protocol/include/graphene/protocol/vote.hpp`
//! and `libraries/protocol/vote.cpp`.
//!
//! A [`VoteIdType`] packs a type in the low 8 bits and an instance in the
//! upper 24 bits of a `uint32_t`. On the wire it is that `uint32_t`; in JSON it
//! is the string `"type:instance"`.

use std::fmt;
use std::io::{Read, Write};

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError, VariantType};
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};

/// `vote_id_type::vote_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum VoteType {
    Committee = 0,
    Witness = 1,
    Worker = 2,
}

impl VoteType {
    /// `VOTE_TYPE_COUNT`.
    pub const COUNT: u8 = 3;

    /// The C++ enum value.
    pub fn value(self) -> u8 {
        self as u8
    }

    /// The name that `FC_REFLECT_ENUM` gives this value.
    pub fn name(self) -> &'static str {
        match self {
            VoteType::Committee => "committee",
            VoteType::Witness => "witness",
            VoteType::Worker => "worker",
        }
    }

    /// A known enumerator for a raw value, if there is one.
    pub fn from_value(value: u8) -> Option<VoteType> {
        match value {
            0 => Some(VoteType::Committee),
            1 => Some(VoteType::Witness),
            2 => Some(VoteType::Worker),
            _ => None,
        }
    }
}

impl fmt::Display for VoteType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// `graphene::protocol::vote_id_type`.
///
/// The C++ `type()` returns the enum even for a value that has no enumerator;
/// this port returns the raw byte from [`VoteIdType::type_`] and the checked
/// [`VoteIdType::vote_type`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct VoteIdType {
    /// Lower 8 bits are the type; the upper 24 bits are the instance.
    pub content: u32,
}

impl VoteIdType {
    pub fn new() -> Self {
        VoteIdType::default()
    }

    /// `static_variant`-free constructor: `vote_type(type, instance)`.
    pub fn with_type(vote_type: VoteType, instance: u32) -> Self {
        VoteIdType {
            content: (instance << 8) | vote_type.value() as u32,
        }
    }

    /// `vote_id_type(const std::string&)`: `"type:instance"`.
    ///
    /// The C++ uses `std::stoul`, which accepts leading whitespace and a sign
    /// and throws on anything else; this port parses each part as a `u32` and
    /// reports a malformed string as an error.
    pub fn parse(serial: &str) -> Result<Self, VoteIdError> {
        let colon = serial.find(':').ok_or(VoteIdError::MissingColon)?;
        let type_part = serial[..colon]
            .trim()
            .parse::<u32>()
            .map_err(|_| VoteIdError::InvalidType)?;
        let instance_part = serial[colon + 1..]
            .trim()
            .parse::<u32>()
            .map_err(|_| VoteIdError::InvalidInstance)?;
        // `vote_type(std::stoul(...))` casts without checking the range, and
        // the constructor ORs the whole enum value in, so a type above 255
        // spills into the instance bits. This port keeps that.
        Ok(VoteIdType {
            content: (instance_part << 8) | type_part,
        })
    }

    /// `set_type`.
    pub fn set_type(&mut self, vote_type: VoteType) {
        self.content &= 0xffff_ff00;
        self.content |= vote_type.value() as u32 & 0xff;
    }

    /// `type()`: the raw low byte.
    pub fn type_(&self) -> u8 {
        (self.content & 0xff) as u8
    }

    /// `type()` as a checked enumerator.
    pub fn vote_type(&self) -> Option<VoteType> {
        VoteType::from_value(self.type_())
    }

    /// `set_instance`: the C++ asserts that the instance fits 24 bits.
    ///
    /// # Panics
    ///
    /// Like the C++ `assert`, if `instance >= 0x01000000`.
    pub fn set_instance(&mut self, instance: u32) {
        assert!(instance < 0x0100_0000);
        self.content &= 0xff;
        self.content |= instance << 8;
    }

    /// `instance()`.
    pub fn instance(&self) -> u32 {
        self.content >> 8
    }

    /// `operator std::string()`: `"type:instance"`.
    pub fn to_serial_string(&self) -> String {
        format!("{}:{}", self.type_(), self.instance())
    }
}

/// Why a vote id string could not be parsed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoteIdError {
    MissingColon,
    InvalidType,
    InvalidInstance,
}

impl fmt::Display for VoteIdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VoteIdError::MissingColon => f.write_str("missing ':' in vote id"),
            VoteIdError::InvalidType => f.write_str("invalid vote type"),
            VoteIdError::InvalidInstance => f.write_str("invalid vote instance"),
        }
    }
}

impl std::error::Error for VoteIdError {}

/// The C++ implicit conversion to `uint32_t` yields the instance.
impl From<VoteIdType> for u32 {
    fn from(value: VoteIdType) -> u32 {
        value.instance()
    }
}

/// The C++ assignment from `uint32_t` sets the instance.
impl From<u32> for VoteIdType {
    fn from(instance: u32) -> Self {
        let mut value = VoteIdType::default();
        value.set_instance(instance);
        value
    }
}

/// `flat_set<vote_id_type>` in the C++ orders with `operator<`, which does not
/// exist on the struct: the implicit conversion to `uint32_t` makes the built-
/// in comparison apply, so two votes with the same instance but different
/// types compare equal and one of them is dropped from the set.
impl PartialOrd for VoteIdType {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for VoteIdType {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.instance().cmp(&other.instance())
    }
}

impl crate::auth::compat::SortKey for VoteIdType {
    fn sort_cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.cmp(other)
    }
}

impl fmt::Display for VoteIdType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_serial_string())
    }
}

impl Pack for VoteIdType {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.content.pack(stream, child)
    }
}

impl Unpack for VoteIdType {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(VoteIdType {
            content: u32::unpack(stream, child)?,
        })
    }
}

impl ToVariant for VoteIdType {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(Variant::String(self.to_serial_string()))
    }
}

impl FromVariant for VoteIdType {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        let text = value.as_string()?;
        VoteIdType::parse(&text).map_err(|_| VariantError::BadCast {
            from: VariantType::String,
            to: "vote_id_type",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn type_and_instance_split_the_content() {
        let vote = VoteIdType::with_type(VoteType::Witness, 5);
        assert_eq!(vote.content, (5 << 8) | 1);
        assert_eq!(vote.type_(), 1);
        assert_eq!(vote.vote_type(), Some(VoteType::Witness));
        assert_eq!(vote.instance(), 5);
        // The implicit uint32_t conversion yields the instance.
        assert_eq!(u32::from(vote), 5);

        let mut vote = vote;
        vote.set_type(VoteType::Committee);
        assert_eq!(vote.content, 5 << 8);
        vote.set_instance(7);
        assert_eq!(vote.content, (7 << 8) | 0);
    }

    #[test]
    fn string_form_round_trips() {
        let vote = VoteIdType::with_type(VoteType::Worker, 0x12_3456);
        assert_eq!(vote.to_string(), "2:1193046");
        assert_eq!(VoteIdType::parse(&vote.to_string()).unwrap(), vote);
        assert_eq!(VoteIdType::parse("1:5").unwrap().content, 5 << 8 | 1);
        assert_eq!(VoteIdType::parse("no colon"), Err(VoteIdError::MissingColon));
        assert_eq!(VoteIdType::parse("x:5"), Err(VoteIdError::InvalidType));
        assert_eq!(VoteIdType::parse("1:x"), Err(VoteIdError::InvalidInstance));
    }

    #[test]
    fn wire_format_is_the_content() {
        let vote = VoteIdType::with_type(VoteType::Committee, 300);
        let bytes = pack(&vote).unwrap();
        assert_eq!(bytes, vote.content.to_le_bytes().to_vec());
        assert_eq!(unpack::<VoteIdType>(&bytes).unwrap(), vote);
    }

    #[test]
    fn variant_is_the_serial_string() {
        let vote = VoteIdType::with_type(VoteType::Witness, 9);
        let variant = vote.to_variant(1).unwrap();
        assert_eq!(variant.as_string().unwrap(), "1:9");
        assert_eq!(VoteIdType::from_variant(&variant, 1).unwrap(), vote);
    }

    #[test]
    fn the_cpp_set_ordering_collapses_equal_instances() {
        use crate::auth::compat::FlatSet;
        use std::collections::BTreeSet;

        let committee = VoteIdType::with_type(VoteType::Committee, 4);
        let witness = VoteIdType::with_type(VoteType::Witness, 4);
        assert_ne!(committee, witness);
        assert_eq!(committee.cmp(&witness), std::cmp::Ordering::Equal);

        // The C++ flat_set only uses `<` (through the conversion to
        // uint32_t), so one of the two is kept.
        let set: FlatSet<VoteIdType> = [committee, witness].into_iter().collect();
        assert_eq!(set.len(), 1);

        let mut btree = BTreeSet::new();
        btree.insert(committee);
        btree.insert(witness);
        assert_eq!(btree.len(), 1);
        // `BTreeSet::collect` deduplicates by PartialEq after sorting, and
        // PartialEq still distinguishes the two contents.
        let collected: BTreeSet<VoteIdType> = [committee, witness].into_iter().collect();
        assert_eq!(collected.len(), 2);
    }

    #[test]
    #[should_panic]
    fn instance_must_fit_24_bits() {
        let mut vote = VoteIdType::default();
        vote.set_instance(0x00ff_ffff);
        assert_eq!(vote.instance(), 0x00ff_ffff);
        vote.set_instance(0x0100_0000);
    }
}
