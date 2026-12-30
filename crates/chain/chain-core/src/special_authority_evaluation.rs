//! `evaluate_special_authority`: validate a special authority against the
//! database.
//!
//! Ported from `special_authority_evaluation.hpp` and
//! `special_authority_evaluation.cpp`. The C++ visitor calls `db.get(asset)`
//! to require that the asset exists; the Rust version goes through the
//! [`DatabaseView`] trait that the database wave implements.

use protocol::auth::special_authority::SpecialAuthority;

use crate::asset::AssetObject;
use crate::database::DatabaseView;
use crate::prelude::IndexError;

/// `evaluate_special_authority(db, auth)`.
///
/// A `top_holders_special_authority` must name an existing asset object;
/// `no_special_authority` always passes.
pub fn evaluate_special_authority(
    db: &dyn DatabaseView,
    auth: &SpecialAuthority,
) -> Result<(), IndexError> {
    match auth {
        SpecialAuthority::NoSpecialAuthority(_) => Ok(()),
        SpecialAuthority::TopHolders(authority) => {
            let id = authority.asset.to_object_id();
            let object = db.find_object(id).ok_or(IndexError::NotFound(id))?;
            if object.as_any().downcast_ref::<AssetObject>().is_none() {
                return Err(IndexError::WrongObjectType);
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::helpers::TimePointSec;
    use crate::prelude::*;
    use protocol::auth::special_authority::TopHoldersSpecialAuthority;
    use protocol::types::ids::AssetId;
    use protocol::types::object_id::ObjectIdType;

    #[derive(Default)]
    struct TestDatabase {
        objects: Vec<AssetObject>,
    }

    impl DatabaseView for TestDatabase {
        fn find_object(&self, id: ObjectIdType) -> Option<&dyn Object> {
            self.objects
                .iter()
                .find(|object| object.base.id == id)
                .map(|object| object as &dyn Object)
        }

        fn head_block_time(&self) -> TimePointSec {
            TimePointSec::default()
        }

        fn head_block_num(&self) -> u32 {
            0
        }
    }

    #[test]
    fn no_special_authority_always_passes() {
        let db = TestDatabase::default();
        assert!(evaluate_special_authority(&db, &SpecialAuthority::default()).is_ok());
    }

    #[test]
    fn top_holders_requires_the_asset() {
        let db = TestDatabase::default();
        let authority = SpecialAuthority::TopHolders(TopHoldersSpecialAuthority {
            asset: AssetId::new(1).unwrap(),
            num_top_holders: 5,
        });
        assert!(matches!(
            evaluate_special_authority(&db, &authority),
            Err(IndexError::NotFound(id)) if id == AssetId::new(1).unwrap().to_object_id()
        ));

        let mut db = TestDatabase::default();
        let mut asset = AssetObject::default();
        asset.base.id = AssetId::new(1).unwrap().to_object_id();
        db.objects.push(asset);
        assert!(evaluate_special_authority(&db, &authority).is_ok());
    }
}
