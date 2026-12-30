//! Asset issuer permission flags and masks, from the
//! `asset_issuer_permission_flags` enum in
//! `libraries/protocol/include/graphene/protocol/types.hpp`.
//!
//! The "enable" bits grant an issuer a capability; the "disable" bits take one
//! away. The masks below are consensus constants, so their exact values are
//! tested.

/// A set of issuer permission bits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct IssuerPermissions(pub u16);

impl IssuerPermissions {
    pub const CHARGE_MARKET_FEE: u16 = 0x01;
    pub const WHITE_LIST: u16 = 0x02;
    pub const OVERRIDE_AUTHORITY: u16 = 0x04;
    pub const TRANSFER_RESTRICTED: u16 = 0x08;
    pub const DISABLE_FORCE_SETTLE: u16 = 0x10;
    pub const GLOBAL_SETTLE: u16 = 0x20;
    pub const DISABLE_CONFIDENTIAL: u16 = 0x40;
    pub const WITNESS_FED_ASSET: u16 = 0x80;
    pub const COMMITTEE_FED_ASSET: u16 = 0x100;
    pub const LOCK_MAX_SUPPLY: u16 = 0x200;
    pub const DISABLE_NEW_SUPPLY: u16 = 0x400;
    pub const DISABLE_MCR_UPDATE: u16 = 0x800;
    pub const DISABLE_ICR_UPDATE: u16 = 0x1000;
    pub const DISABLE_MSSR_UPDATE: u16 = 0x2000;
    pub const DISABLE_BSRM_UPDATE: u16 = 0x4000;
    pub const DISABLE_COLLATERAL_BIDDING: u16 = 0x8000;

    pub fn new(bits: u16) -> Self {
        Self(bits)
    }

    pub fn bits(self) -> u16 {
        self.0
    }

    pub fn contains(self, flag: u16) -> bool {
        self.0 & flag == flag
    }

    pub fn intersects(self, mask: u16) -> bool {
        self.0 & mask != 0
    }

    pub fn insert(&mut self, flag: u16) {
        self.0 |= flag;
    }

    pub fn remove(&mut self, flag: u16) {
        self.0 &= !flag;
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Every bit that can appear in an issuer permission field.
pub const ASSET_ISSUER_PERMISSION_MASK: u16 = 0xffff;
/// The "enable" bits for non-UIA assets.
pub const ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK: u16 = 0x01ff;
/// The "disable" bits for non-UIA assets.
pub const ASSET_ISSUER_PERMISSION_DISABLE_BITS_MASK: u16 = 0xfe00;
/// The bits usable by UIA assets.
pub const UIA_ASSET_ISSUER_PERMISSION_MASK: u16 = 0x064f;
/// The default UIA permissions before hf48/75.
pub const DEFAULT_UIA_ASSET_ISSUER_PERMISSION: u16 = 0x004f;
/// Bits allowed for non-UIA assets but not for UIA assets.
pub const NON_UIA_ONLY_ISSUER_PERMISSION_MASK: u16 =
    ASSET_ISSUER_PERMISSION_MASK ^ UIA_ASSET_ISSUER_PERMISSION_MASK;
/// Bits that are permissions only, never flags.
pub const PERMISSION_ONLY_MASK: u16 = 0x7820;
/// The bits usable as flags for non-UIA assets.
pub const VALID_FLAGS_MASK: u16 =
    ASSET_ISSUER_PERMISSION_MASK & !PERMISSION_ONLY_MASK;
/// The bits usable as flags for UIA assets.
pub const UIA_VALID_FLAGS_MASK: u16 = UIA_ASSET_ISSUER_PERMISSION_MASK;

/// The reserved id spaces, from `enum reserved_spaces`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReservedSpace {
    /// 0.x.y: relative to the current object.
    RelativeProtocol = 0,
    /// 1.x.y: protocol objects.
    Protocol = 1,
    /// 2.x.y: implementation objects.
    Implementation = 2,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_match_the_cpp_constants() {
        assert_eq!(ASSET_ISSUER_PERMISSION_MASK, 0xffff);
        assert_eq!(ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK, 0x01ff);
        assert_eq!(ASSET_ISSUER_PERMISSION_DISABLE_BITS_MASK, 0xfe00);
        assert_eq!(
            ASSET_ISSUER_PERMISSION_ENABLE_BITS_MASK
                | ASSET_ISSUER_PERMISSION_DISABLE_BITS_MASK,
            ASSET_ISSUER_PERMISSION_MASK
        );
        assert_eq!(UIA_ASSET_ISSUER_PERMISSION_MASK, 0x064f);
        assert_eq!(DEFAULT_UIA_ASSET_ISSUER_PERMISSION, 0x004f);
        assert_eq!(NON_UIA_ONLY_ISSUER_PERMISSION_MASK, 0xf9b0);
        assert_eq!(PERMISSION_ONLY_MASK, 0x7820);
        assert_eq!(VALID_FLAGS_MASK, 0x87df);
        assert_eq!(UIA_VALID_FLAGS_MASK, 0x064f);
        assert_eq!(
            UIA_ASSET_ISSUER_PERMISSION_MASK & !UIA_ASSET_ISSUER_PERMISSION_MASK,
            0
        );
        assert_eq!(
            UIA_ASSET_ISSUER_PERMISSION_MASK | NON_UIA_ONLY_ISSUER_PERMISSION_MASK,
            ASSET_ISSUER_PERMISSION_MASK
        );
    }

    #[test]
    fn permission_set_operations() {
        let mut p = IssuerPermissions::default();
        assert!(p.is_empty());
        p.insert(IssuerPermissions::CHARGE_MARKET_FEE);
        p.insert(IssuerPermissions::WHITE_LIST);
        assert_eq!(p.bits(), 0x03);
        assert!(p.contains(IssuerPermissions::WHITE_LIST));
        assert!(!p.contains(IssuerPermissions::GLOBAL_SETTLE));
        assert!(p.intersects(0x02));
        assert!(!p.intersects(0x20));
        p.remove(IssuerPermissions::WHITE_LIST);
        assert_eq!(p.bits(), 0x01);
    }

    #[test]
    fn reserved_spaces_are_stable() {
        assert_eq!(ReservedSpace::RelativeProtocol as u8, 0);
        assert_eq!(ReservedSpace::Protocol as u8, 1);
        assert_eq!(ReservedSpace::Implementation as u8, 2);
    }
}
