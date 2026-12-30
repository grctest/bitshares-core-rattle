//! `immutable_chain_parameters`, from
//! `libraries/chain/include/graphene/chain/immutable_chain_parameters.hpp`
//! and its reflection in `libraries/chain/small_objects.cpp`.

use fc_base::variant::{FromVariant, ToVariant, Variant, VariantError};
use fc_base::variant_object::MutableVariantObject;
use fc_io::raw_fwd::{Error as PackError, Pack, Unpack};

use protocol::types::config::{DEFAULT_MIN_COMMITTEE_MEMBER_COUNT, DEFAULT_MIN_WITNESS_COUNT};

/// Parameters that never change after genesis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImmutableChainParameters {
    pub min_committee_member_count: u16,
    pub min_witness_count: u16,
    pub num_special_accounts: u32,
    pub num_special_assets: u32,
}

impl Default for ImmutableChainParameters {
    fn default() -> Self {
        Self {
            min_committee_member_count: DEFAULT_MIN_COMMITTEE_MEMBER_COUNT as u16,
            min_witness_count: DEFAULT_MIN_WITNESS_COUNT as u16,
            num_special_accounts: 0,
            num_special_assets: 0,
        }
    }
}

impl Pack for ImmutableChainParameters {
    fn pack<W: std::io::Write + ?Sized>(
        &self,
        stream: &mut W,
        depth: u32,
    ) -> Result<(), PackError> {
        self.min_committee_member_count.pack(stream, depth)?;
        self.min_witness_count.pack(stream, depth)?;
        self.num_special_accounts.pack(stream, depth)?;
        self.num_special_assets.pack(stream, depth)?;
        Ok(())
    }
}

impl Unpack for ImmutableChainParameters {
    fn unpack<R: std::io::Read + ?Sized>(
        stream: &mut R,
        depth: u32,
    ) -> Result<Self, PackError> {
        Ok(Self {
            min_committee_member_count: Unpack::unpack(stream, depth)?,
            min_witness_count: Unpack::unpack(stream, depth)?,
            num_special_accounts: Unpack::unpack(stream, depth)?,
            num_special_assets: Unpack::unpack(stream, depth)?,
        })
    }
}

impl ToVariant for ImmutableChainParameters {
    fn to_variant(&self, max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object.push(
            "min_committee_member_count",
            self.min_committee_member_count.to_variant(max_depth)?,
        );
        object.push(
            "min_witness_count",
            self.min_witness_count.to_variant(max_depth)?,
        );
        object.push(
            "num_special_accounts",
            self.num_special_accounts.to_variant(max_depth)?,
        );
        object.push(
            "num_special_assets",
            self.num_special_assets.to_variant(max_depth)?,
        );
        Ok(Variant::Object(object.into_object()))
    }
}

impl FromVariant for ImmutableChainParameters {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        Ok(Self {
            min_committee_member_count: FromVariant::from_variant(
                object.index("min_committee_member_count")?,
                max_depth,
            )?,
            min_witness_count: FromVariant::from_variant(
                object.index("min_witness_count")?,
                max_depth,
            )?,
            num_special_accounts: FromVariant::from_variant(
                object.index("num_special_accounts")?,
                max_depth,
            )?,
            num_special_assets: FromVariant::from_variant(
                object.index("num_special_assets")?,
                max_depth,
            )?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fc_io::raw::{pack, unpack};

    #[test]
    fn defaults_match_the_config() {
        let params = ImmutableChainParameters::default();
        assert_eq!(params.min_committee_member_count, 11);
        assert_eq!(params.min_witness_count, 11);
        assert_eq!(params.num_special_accounts, 0);
        assert_eq!(params.num_special_assets, 0);
    }

    #[test]
    fn wire_format_is_field_order() {
        let params = ImmutableChainParameters {
            min_committee_member_count: 3,
            min_witness_count: 4,
            num_special_accounts: 5,
            num_special_assets: 6,
        };
        let bytes = pack(&params).unwrap();
        assert_eq!(
            bytes,
            vec![3, 0, 4, 0, 5, 0, 0, 0, 6, 0, 0, 0]
        );
        assert_eq!(unpack::<ImmutableChainParameters>(&bytes).unwrap(), params);
    }

    #[test]
    fn variant_round_trips() {
        use fc_base::variant::to_variant;
        let params = ImmutableChainParameters {
            min_committee_member_count: 1,
            min_witness_count: 2,
            num_special_accounts: 3,
            num_special_assets: 4,
        };
        let variant = to_variant(&params, 1).unwrap();
        let object = variant.get_object().unwrap();
        assert_eq!(object.size(), 4);
        assert_eq!(
            ImmutableChainParameters::from_variant(&variant, 1).unwrap(),
            params
        );
        let missing = Variant::Object(Default::default());
        assert!(ImmutableChainParameters::from_variant(&missing, 1).is_err());
    }
}
