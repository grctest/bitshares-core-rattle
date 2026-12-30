//! The plugin's own database object: `exceeded_account_object`.
//!
//! Port of the object and indices from
//! `libraries/plugins/account_history/include/graphene/account_history/account_history_plugin.hpp`.
//!
//! It tracks accounts that exceeded the max-ops-per-account limit: the account
//! id and the height of the block containing the oldest operation still kept
//! for it. The C++ gives it the space id 4 (`ACCOUNT_HISTORY_SPACE_ID`).
//!
//! The three indices are the C++ `indexed_by` list: `by_id`, `by_account`
//! (unique on the account) and `by_block_num` (a composite of block number and
//! object id).

use protocol::types::ids::AccountId;
use db_core::object::{ObjectIdKind, ObjectIdType, TypedObjectId};

/// `ACCOUNT_HISTORY_SPACE_ID`.
pub const ACCOUNT_HISTORY_SPACE_ID: u8 = 4;

/// `enum account_history_object_type { exceeded_account_object_type = 0 }`.
pub const EXCEEDED_ACCOUNT_OBJECT_TYPE: u8 = 0;

/// The id kind of [`ExceededAccountObject`]: `4.0.x`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExceededAccountKind;

impl ObjectIdKind for ExceededAccountKind {
    const SPACE: u8 = ACCOUNT_HISTORY_SPACE_ID;
    const TYPE: u8 = EXCEEDED_ACCOUNT_OBJECT_TYPE;
    const NAME: &'static str = "exceeded_account";
}

/// `exceeded_account_id_type`.
pub type ExceededAccountId = TypedObjectId<ExceededAccountKind>;

chain_core::chain_object! {
    /// `exceeded_account_object`: an account over its history limit.
    pub struct ExceededAccountObject: ExceededAccountKind {
        /// `account_id_type account_id`: the account.
        account_id: AccountId,
        /// `uint32_t block_num`: the block of the oldest kept operation.
        block_num: u32,
    }
}

impl ExceededAccountObject {
    /// `get_id()` as the C++ `abstract_object` provides it.
    pub fn get_id(&self) -> ExceededAccountId {
        ExceededAccountId::from_object_id(self.base.id)
            .expect("the exceeded account id has its declared space and type")
    }
}

chain_core::index_spec!(
    ByExceededAccount for ExceededAccountObject: AccountId,
    OrderedUnique,
    "by_account",
    |o| o.account_id
);

/// The composite key of `by_block_num`: `(block_num, object id)`.
pub type ExceededBlockKey = (u32, ObjectIdType);

chain_core::index_spec!(
    ByExceededBlock for ExceededAccountObject: ExceededBlockKey,
    OrderedUnique,
    "by_block_num",
    |o| (o.block_num, o.base.id)
);

db_core::multi_index! {
    /// `exceeded_account_multi_idx_type`.
    pub struct ExceededAccountIndices for ExceededAccountObject {
        by_id: ordered_unique<ObjectIdType> = db_core::generic_index::ById,
        by_account: ordered_unique<AccountId> = ByExceededAccount,
        by_block_num: ordered_unique<ExceededBlockKey> = ByExceededBlock,
    }
}

/// `exceeded_account_index`.
db_core::concrete_generic_index!(ExceededAccountIndex, ExceededAccountObject, ExceededAccountIndices);

#[cfg(test)]
mod tests {
    use super::*;
    use db_core::generic_index::MultiIndex;
    use db_core::index::IndexTypeInfo;
    use fc_io::raw::{pack, unpack};

    fn object(instance: u64, account: u64, block_num: u32) -> ExceededAccountObject {
        let mut object = ExceededAccountObject::default();
        object.base.id = ExceededAccountId::new(instance).unwrap().to_object_id();
        object.account_id = AccountId::new(account).unwrap();
        object.block_num = block_num;
        object
    }

    #[test]
    fn ids_and_registration() {
        assert_eq!(ExceededAccountObject::default().base.id.to_string(), "4.0.0");
        assert_eq!(ExceededAccountKind::SPACE, 4);
        assert_eq!(ExceededAccountKind::TYPE, 0);
        assert_eq!(ExceededAccountIndex::space_id(), 4);
        assert_eq!(ExceededAccountIndex::type_id(), 0);
    }

    #[test]
    fn object_packs_and_unpacks() {
        let object = object(3, 7, 42);
        let bytes = pack(&object).unwrap();
        let restored: ExceededAccountObject = unpack(&bytes).unwrap();
        assert_eq!(restored, object);
        assert_eq!(restored.get_id().to_string(), "4.0.3");
    }

    #[test]
    fn object_round_trips_through_a_variant() {
        use fc_base::variant::{FromVariant, ToVariant};

        let object = object(1, 2, 33);
        let variant = object.to_variant(3).unwrap();
        let restored = ExceededAccountObject::from_variant(&variant, 3).unwrap();
        assert_eq!(restored, object);
    }

    #[test]
    fn indices_track_account_and_block_order() {
        let mut indices = ExceededAccountIndices::new();
        indices.insert_object(object(0, 5, 10)).unwrap();
        indices.insert_object(object(1, 3, 20)).unwrap();
        indices.insert_object(object(2, 4, 10)).unwrap();

        assert_eq!(indices.by_id.len(), 3);
        // by_account: account ascending.
        let accounts: Vec<_> = indices
            .by_account
            .keys()
            .map(|account| account.instance)
            .collect();
        assert_eq!(accounts, vec![3, 4, 5]);
        // by_block_num: block number ascending, then id.
        let blocks: Vec<_> = indices.by_block_num.keys().cloned().collect();
        assert_eq!(blocks[0].0, 10);
        assert_eq!(blocks[1].0, 10);
        assert_eq!(blocks[2].0, 20);
        assert!(blocks[0].1 < blocks[1].1);
    }

    #[test]
    fn by_account_is_unique() {
        let mut indices = ExceededAccountIndices::new();
        indices.insert_object(object(0, 5, 10)).unwrap();
        assert!(indices.insert_object(object(1, 5, 20)).is_err());
    }
}
