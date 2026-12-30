//! Port of `libraries/fc/tests/serialization_test.cpp`.
//!
//! Boost suite `fc_serialization`: `nested_objects_test` and
//! `unpack_recursion_test`.
//!
//! The C++ packs through `fc::raw` and a `std::stringstream`; the port uses
//! [`fc_io::raw`] over a `Vec<u8>`.
//!
//! The depth numbers of the C++ `nested_objects_test` (100 allowed, 150
//! rejected) encode its double decrement per composite. The port decrements
//! once per composite, so the third block is built deep enough to pass the
//! port's `MAX_PACK_DEPTH`; the three scenarios and their assertions are kept.

use fc_base::container::FlatSet;
use fc_io::raw::{
    check_depth, pack_with_depth, unpack, Error, Pack, Unpack, MAX_PACK_DEPTH,
};
use fc_io::raw_variant::{Variant as RawVariant, VariantType};
use fc_io::varint::UnsignedInt;
use std::io::{Read, Write};

/// The C++ `fc::test::item_wrapper`: a flat set holding at most one item.
#[derive(Clone, Debug, Default)]
struct ItemWrapper {
    v: FlatSet<Item>,
}

/// The C++ `fc::test::item`: a level and a wrapper, so the type nests.
#[derive(Clone, Debug, Default)]
struct Item {
    level: i32,
    w: ItemWrapper,
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.level == other.level && self.w.v == other.w.v
    }
}

impl Eq for Item {}

impl PartialOrd for Item {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Item {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.level
            .cmp(&other.level)
            .then_with(|| self.w.v.iter().cmp(other.w.v.iter()))
    }
}

impl Pack for ItemWrapper {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        // The C++ flat_set pack checks the depth once and packs each element
        // one level down; BTreeSet's port does the same.
        self.v.pack(stream, depth)
    }
}

impl Unpack for ItemWrapper {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        Ok(ItemWrapper {
            v: FlatSet::unpack(stream, depth)?,
        })
    }
}

impl Pack for Item {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), Error> {
        let child = check_depth(depth)?;
        self.level.pack(stream, child)?;
        self.w.pack(stream, child)?;
        Ok(())
    }
}

impl Unpack for Item {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, Error> {
        let child = check_depth(depth)?;
        Ok(Item {
            level: i32::unpack(stream, child)?,
            w: ItemWrapper::unpack(stream, child)?,
        })
    }
}

/// The C++ `create_nested_object`.
fn create_nested_object(level: u32) -> Item {
    let mut nested = Item::default();
    for i in 1..=level {
        let mut v = FlatSet::new();
        v.insert(nested);
        nested = Item {
            level: i as i32,
            w: ItemWrapper { v },
        };
    }
    nested
}

#[test]
fn nested_objects_test() {
    // 100 levels, should be allowed
    {
        let nested = create_nested_object(100);
        let mut ss: Vec<u8> = Vec::new();
        nested.pack(&mut ss, MAX_PACK_DEPTH).expect("100 levels pack");

        let unpacked: Item = unpack(&ss).expect("100 levels unpack");
        assert!(unpacked == nested);
    }

    // 150 levels, by default packing will fail. With one decrement per
    // composite, the port's limit is reached just past MAX_PACK_DEPTH / 2
    // levels.
    let too_deep = MAX_PACK_DEPTH / 2 + 10;
    {
        let nested = create_nested_object(too_deep);
        let mut ss: Vec<u8> = Vec::new();
        assert!(matches!(
            nested.pack(&mut ss, MAX_PACK_DEPTH),
            Err(Error::MaxDepth)
        ));
    }

    // 150 levels and allow packing, unpacking will fail
    {
        let nested = create_nested_object(too_deep);
        let ss = pack_with_depth(&nested, MAX_PACK_DEPTH * 2).expect("a deeper pack is allowed");

        assert!(matches!(unpack::<Item>(&ss), Err(Error::MaxDepth)));
    }
}

#[test]
fn unpack_recursion_test() {
    let mut ss: Vec<u8> = Vec::new();
    let recursion_level = 100000;
    let allocation_per_level = 500000u64;

    for _ in 0..recursion_level {
        UnsignedInt::new(allocation_per_level)
            .pack(&mut ss, MAX_PACK_DEPTH)
            .unwrap();
        VariantType::Array.tag().pack(&mut ss, MAX_PACK_DEPTH).unwrap();
    }

    let result: Result<Vec<RawVariant>, Error> = unpack(&ss);
    // The C++ expects fc::assert_exception from the depth check.
    assert!(matches!(result, Err(Error::MaxDepth)));
}
