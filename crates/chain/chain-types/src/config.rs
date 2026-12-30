//! Chain configuration constants, from
//! `libraries/chain/include/graphene/chain/config.hpp`.

/// Minimum number of undo records kept.
pub const MIN_UNDO_HISTORY: usize = 10;
/// Maximum number of undo records kept.
pub const MAX_UNDO_HISTORY: usize = 10_000;
/// Maximum nesting of objects during serialization.
pub const MAX_NESTED_OBJECTS: usize = 200;
/// The database version stamped into the object database.
pub const CURRENT_DB_VERSION: &str = "20230906";
/// How much a missed block count grows by.
pub const RECENTLY_MISSED_COUNT_INCREMENT: u32 = 4;
/// How much a missed block count shrinks by.
pub const RECENTLY_MISSED_COUNT_DECREMENT: u32 = 3;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_match_the_cpp() {
        assert_eq!(MIN_UNDO_HISTORY, 10);
        assert_eq!(MAX_UNDO_HISTORY, 10000);
        assert_eq!(MAX_NESTED_OBJECTS, 200);
        assert_eq!(CURRENT_DB_VERSION, "20230906");
        assert_eq!(RECENTLY_MISSED_COUNT_INCREMENT, 4);
        assert_eq!(RECENTLY_MISSED_COUNT_DECREMENT, 3);
        assert!(MIN_UNDO_HISTORY < MAX_UNDO_HISTORY);
    }
}
