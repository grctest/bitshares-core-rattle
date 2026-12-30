//! Special authorities, ported from
//! `libraries/protocol/include/graphene/protocol/special_authority.hpp` and
//! `libraries/protocol/special_authority.cpp`.
//!
//! A [`SpecialAuthority`] is a `static_variant` of "none" and "top holders of
//! an asset". On the wire it is the varint tag followed by the value.

use std::io::{Read, Write};

use fc_base::exception::{Exception, ExceptionKind};
use fc_base::variant::{
    check_max_depth, FromVariant, ToVariant, Variant, VariantError, VariantType,
};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw::{pack_static_variant, unpack_static_variant, StaticVariant};
use fc_io::raw_fwd::{check_depth, Error as PackError, Pack, Unpack};
use crate::types::ids::AssetId;

use crate::auth::compat::assert_with;

/// `graphene::protocol::no_special_authority`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NoSpecialAuthority;

impl Pack for NoSpecialAuthority {
    fn pack<W: Write + ?Sized>(&self, _stream: &mut W, depth: u32) -> Result<(), PackError> {
        check_depth(depth)?;
        Ok(())
    }
}

impl Unpack for NoSpecialAuthority {
    fn unpack<R: Read + ?Sized>(_stream: &mut R, depth: u32) -> Result<Self, PackError> {
        check_depth(depth)?;
        Ok(NoSpecialAuthority)
    }
}

impl ToVariant for NoSpecialAuthority {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        Ok(MutableVariantObject::new().as_variant())
    }
}

impl FromVariant for NoSpecialAuthority {
    fn from_variant(value: &Variant, _max_depth: u32) -> Result<Self, VariantError> {
        value.get_object()?;
        Ok(NoSpecialAuthority)
    }
}

/// `graphene::protocol::top_holders_special_authority`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TopHoldersSpecialAuthority {
    pub asset: AssetId,
    pub num_top_holders: u8,
}

impl Default for TopHoldersSpecialAuthority {
    fn default() -> Self {
        TopHoldersSpecialAuthority {
            asset: AssetId::default(),
            num_top_holders: 1,
        }
    }
}

impl Pack for TopHoldersSpecialAuthority {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        let child = check_depth(depth)?;
        self.asset.pack(stream, child)?;
        self.num_top_holders.pack(stream, child)
    }
}

impl Unpack for TopHoldersSpecialAuthority {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        let child = check_depth(depth)?;
        Ok(TopHoldersSpecialAuthority {
            asset: Unpack::unpack(stream, child)?,
            num_top_holders: Unpack::unpack(stream, child)?,
        })
    }
}

impl ToVariant for TopHoldersSpecialAuthority {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let mut object = MutableVariantObject::new();
        object
            .set("asset", self.asset.to_variant(max_depth - 1)?)
            .set(
                "num_top_holders",
                self.num_top_holders.to_variant(max_depth - 1)?,
            );
        Ok(object.as_variant())
    }
}

impl FromVariant for TopHoldersSpecialAuthority {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let object = value.get_object()?;
        let mut authority = TopHoldersSpecialAuthority::default();
        if let Some(asset) = object.get("asset") {
            authority.asset = AssetId::from_variant(asset, max_depth - 1)?;
        }
        if let Some(num) = object.get("num_top_holders") {
            authority.num_top_holders = u8::from_variant(num, max_depth - 1)?;
        }
        Ok(authority)
    }
}

/// `graphene::protocol::special_authority`, a `static_variant` of
/// [`NoSpecialAuthority`] and [`TopHoldersSpecialAuthority`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpecialAuthority {
    NoSpecialAuthority(NoSpecialAuthority),
    TopHolders(TopHoldersSpecialAuthority),
}

impl Default for SpecialAuthority {
    fn default() -> Self {
        SpecialAuthority::NoSpecialAuthority(NoSpecialAuthority)
    }
}

impl StaticVariant for SpecialAuthority {
    fn which(&self) -> u64 {
        match self {
            SpecialAuthority::NoSpecialAuthority(_) => 0,
            SpecialAuthority::TopHolders(_) => 1,
        }
    }

    fn pack_body<W: Write + ?Sized>(
        &self,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError> {
        match self {
            SpecialAuthority::NoSpecialAuthority(value) => value.pack(stream, depth),
            SpecialAuthority::TopHolders(value) => value.pack(stream, depth),
        }
    }

    fn unpack_body<R: Read + ?Sized>(
        which: u64,
        stream: &mut R,
        depth: u32,
    ) -> Result<Self, PackError> {
        match which {
            0 => Ok(SpecialAuthority::NoSpecialAuthority(Unpack::unpack(
                stream, depth,
            )?)),
            1 => Ok(SpecialAuthority::TopHolders(Unpack::unpack(stream, depth)?)),
            other => Err(PackError::UnknownWhich(other)),
        }
    }
}

impl Pack for SpecialAuthority {
    fn pack<W: Write + ?Sized>(&self, stream: &mut W, depth: u32) -> Result<(), PackError> {
        pack_static_variant(stream, self, depth)
    }
}

impl Unpack for SpecialAuthority {
    fn unpack<R: Read + ?Sized>(stream: &mut R, depth: u32) -> Result<Self, PackError> {
        unpack_static_variant(stream, depth)
    }
}

impl ToVariant for SpecialAuthority {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        check_max_depth(max_depth)?;
        let body = match self {
            SpecialAuthority::NoSpecialAuthority(value) => value.to_variant(max_depth - 1)?,
            SpecialAuthority::TopHolders(value) => value.to_variant(max_depth - 1)?,
        };
        Ok(Variant::Array(vec![
            Variant::Uint64(StaticVariant::which(self)),
            body,
        ]))
    }
}

impl FromVariant for SpecialAuthority {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        check_max_depth(max_depth)?;
        let items = value.get_array()?;
        // fc's static_variant from_variant leaves the default when the array
        // has fewer than two elements.
        if items.len() < 2 {
            return Ok(SpecialAuthority::default());
        }
        let which = items[0].as_uint64()?;
        match which {
            0 => Ok(SpecialAuthority::NoSpecialAuthority(
                NoSpecialAuthority::from_variant(&items[1], max_depth - 1)?,
            )),
            1 => Ok(SpecialAuthority::TopHolders(
                TopHoldersSpecialAuthority::from_variant(&items[1], max_depth - 1)?,
            )),
            _ => Err(VariantError::BadCast {
                from: VariantType::Array,
                to: "special_authority",
            }),
        }
    }
}

/// `validate_special_authority`: a top-holders authority must name at least
/// one holder.
pub fn validate_special_authority(authority: &SpecialAuthority) -> Result<(), Exception> {
    match authority {
        SpecialAuthority::NoSpecialAuthority(_) => Ok(()),
        SpecialAuthority::TopHolders(top_holders) => {
            assert_with(top_holders.num_top_holders > 0, "num_top_holders must be positive")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn wire_format_is_the_tag_then_the_body() {
        let none = SpecialAuthority::NoSpecialAuthority(NoSpecialAuthority);
        assert_eq!(pack(&none).unwrap(), vec![0]);
        assert_eq!(unpack::<SpecialAuthority>(&[0]).unwrap(), none);

        let top = SpecialAuthority::TopHolders(TopHoldersSpecialAuthority {
            asset: AssetId::new(300).unwrap(),
            num_top_holders: 4,
        });
        let bytes = pack(&top).unwrap();
        let mut expected = vec![1];
        expected.extend_from_slice(&[0xac, 0x02]); // 300 as LEB128
        expected.push(4);
        assert_eq!(bytes, expected);
        assert_eq!(unpack::<SpecialAuthority>(&bytes).unwrap(), top);

        assert!(unpack::<SpecialAuthority>(&[2]).is_err());
    }

    #[test]
    fn variant_round_trips() {
        let top = SpecialAuthority::TopHolders(TopHoldersSpecialAuthority {
            asset: AssetId::new(7).unwrap(),
            num_top_holders: 2,
        });
        let variant = top.to_variant(2).unwrap();
        assert_eq!(variant.get_array().unwrap()[0].as_uint64().unwrap(), 1);
        assert_eq!(SpecialAuthority::from_variant(&variant, 2).unwrap(), top);

        let none = SpecialAuthority::NoSpecialAuthority(NoSpecialAuthority);
        let variant = none.to_variant(2).unwrap();
        assert_eq!(SpecialAuthority::from_variant(&variant, 2).unwrap(), none);
    }

    #[test]
    fn validation_requires_a_positive_holder_count() {
        assert!(validate_special_authority(&SpecialAuthority::default()).is_ok());
        let mut top = TopHoldersSpecialAuthority::default();
        assert!(validate_special_authority(&SpecialAuthority::TopHolders(top)).is_ok());
        top.num_top_holders = 0;
        let error =
            validate_special_authority(&SpecialAuthority::TopHolders(top)).unwrap_err();
        assert_eq!(error.kind(), ExceptionKind::Assert);
    }
}
