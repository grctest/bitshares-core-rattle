//! Temporarily changing database state, port of
//! `libraries/chain/include/graphene/chain/db_with.hpp`.
//!
//! The C++ uses RAII objects whose destructors restore the state. In Rattle a
//! panic aborts, so there is no unwinding to restore on; the restore runs after
//! the callback returns, including when it returns an error.

use protocol::core::transaction::ProcessedTransaction;

use crate::database::{ChainError, Database};

/// `with_skip_flags(db, skip_flags, callback)`: run with these skip flags and
/// put the old ones back afterwards.
pub fn with_skip_flags<R>(
    db: &mut Database,
    skip_flags: u32,
    callback: impl FnOnce(&mut Database) -> R,
) -> R {
    let old_skip_flags = db.node_properties().skip_flags;
    db.node_properties().skip_flags = skip_flags;
    let result = callback(db);
    db.node_properties().skip_flags = old_skip_flags;
    result
}

/// `without_pending_transactions(db, pending, callback)`: clear the pending
/// state, run the callback, then re-push the popped and pending transactions.
///
/// Transactions that no longer validate are culled (their errors are
/// ignored), as the C++ restorer does.
pub fn without_pending_transactions<R>(
    db: &mut Database,
    pending_transactions: Vec<ProcessedTransaction>,
    callback: impl FnOnce(&mut Database) -> Result<R, ChainError>,
) -> Result<R, ChainError> {
    db.clear_pending()?;
    let result = callback(db);
    restore_pending_transactions(db, pending_transactions);
    result
}

/// The destructor of `pending_transactions_restorer`.
fn restore_pending_transactions(db: &mut Database, pending_transactions: Vec<ProcessedTransaction>) {
    let popped: Vec<_> = db.popped_tx.drain(..).collect();
    for tx in popped {
        let Ok(id) = tx.id() else {
            continue;
        };
        if !db.is_known_transaction(&id) {
            // Ignore invalid transactions.
            let _ = db._push_transaction(&tx);
        }
    }
    for tx in pending_transactions {
        let Ok(id) = tx.precomputable.id() else {
            continue;
        };
        if !db.is_known_transaction(&id) {
            // Ignore invalid transactions.
            let _ = db._push_transaction(&tx.precomputable);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::database::{ChainError, Database};
    use protocol::core::transaction::{PrecomputableTransaction, SignedTransaction};

    #[test]
    fn skip_flags_are_restored() {
        let mut db = Database::new();
        db.node_properties().skip_flags = 3;

        let seen = with_skip_flags(&mut db, 7, |db| db.node_properties().skip_flags);
        assert_eq!(seen, 7);
        assert_eq!(db.node_properties().skip_flags, 3);

        // The callback's error is returned and the flags are still restored.
        let result: Result<(), ChainError> = with_skip_flags(&mut db, 9, |_| {
            Err(ChainError::Chain("callback failed".to_string()))
        });
        assert!(result.is_err());
        assert_eq!(db.node_properties().skip_flags, 3);
    }

    #[test]
    fn without_pending_transactions_clears_and_restores() {
        let mut db = Database::new();
        // A transaction that cannot be re-applied is dropped, not fatal.
        db.popped_tx
            .push_back(PrecomputableTransaction::new(SignedTransaction::default()));

        let value = without_pending_transactions(&mut db, Vec::new(), |_| {
            Ok::<u32, ChainError>(42)
        })
        .unwrap();
        assert_eq!(value, 42);
        // The popped queue was drained, and the failed re-push left no
        // pending transaction behind.
        assert!(db.popped_tx.is_empty());
        assert!(db.pending_tx.is_empty());
    }
}
