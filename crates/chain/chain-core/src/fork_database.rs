//! The fork database: every known block, as a tree of branches.
//!
//! Port of `libraries/chain/include/graphene/chain/fork_database.hpp` and
//! `libraries/chain/fork_database.cpp`.
//!
//! The C++ keeps `shared_ptr<fork_item>` in a boost multi-index with a
//! `hashed_unique` index by block id and an `ordered_non_unique` index by block
//! number, and links each item to its parent with a `weak_ptr`. Here:
//!
//! - `shared_ptr`/`weak_ptr` are [`Rc`]/[`Weak`] of `RefCell<ForkItem>`, since
//!   the database runs single-threaded and the witnesses cache is written
//!   after an item is already shared.
//! - The two boost indices are two `BTreeMap`s: id -> item, and number ->
//!   items in insertion order (the C++ `ordered_non_unique`). The first item
//!   of a number is the one `find(num)` returns, as in boost.
//!
//! Deliberate difference: the C++ logs before rethrowing; this crate has no
//! logger, so the error value carries the same message.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use protocol::auth::compat::PublicKey;
use protocol::core::block::{SignedBlock, num_from_id};
use protocol::types::hash_types::BlockIdType;
use protocol::types::ids::WitnessId;

use crate::database::ChainError;
use crate::helpers::TimePointSec;

/// `fork_item`: one block of a branch.
pub struct ForkItem {
    /// `prev`: the parent, as a weak link.
    pub prev: Option<Weak<RefCell<ForkItem>>>,
    /// `num`, initialized in the constructor from the block.
    pub num: u32,
    /// `id`, initialized in the constructor from the block.
    pub id: BlockIdType,
    /// The block itself.
    pub data: SignedBlock,
    /// Witness signing keys scheduled *after* the block has been applied.
    pub scheduled_witnesses: Option<Vec<(WitnessId, PublicKey)>>,
    /// `next_block_aslot`.
    pub next_block_aslot: u64,
    /// `next_block_time`.
    pub next_block_time: TimePointSec,
}

impl ForkItem {
    /// `fork_item(signed_block d)`: `num(d.block_num())`, `id(d.id())`.
    pub fn new(data: SignedBlock) -> Result<Self, ChainError> {
        let num = data.header.block_num();
        let id = data
            .header
            .id()
            .map_err(ChainError::Exception)?;
        Ok(ForkItem {
            prev: None,
            num,
            id,
            data,
            scheduled_witnesses: None,
            next_block_aslot: 0,
            next_block_time: TimePointSec::default(),
        })
    }

    /// `previous_id()`.
    pub fn previous_id(&self) -> BlockIdType {
        self.data.header.header.previous
    }
}

/// `item_ptr`: a shared fork item.
pub type ItemPtr = Rc<RefCell<ForkItem>>;

/// `fork_database::branch_type`.
pub type BranchType = Vec<ItemPtr>;

/// `fork_database`: the tree of known blocks and the current head.
pub struct ForkDatabase {
    /// `_max_size`, default 1024.
    max_size: u32,
    /// `_index.get<block_id>()`.
    index_by_id: BTreeMap<BlockIdType, ItemPtr>,
    /// `_index.get<block_num>()`, in insertion order per number.
    index_by_num: BTreeMap<u32, Vec<ItemPtr>>,
    /// `_head`.
    head: Option<ItemPtr>,
}

impl Default for ForkDatabase {
    fn default() -> Self {
        Self::new()
    }
}

impl ForkDatabase {
    /// `fork_database()`: an empty database.
    pub fn new() -> Self {
        ForkDatabase {
            max_size: 1024,
            index_by_id: BTreeMap::new(),
            index_by_num: BTreeMap::new(),
            head: None,
        }
    }

    /// `MAX_BLOCK_REORDERING`: the maximum number of blocks that may be
    /// skipped in an out-of-order push.
    pub const MAX_BLOCK_REORDERING: i32 = 1024;

    /// `reset()`.
    pub fn reset(&mut self) {
        self.head = None;
        self.index_by_id.clear();
        self.index_by_num.clear();
    }

    /// `head()`.
    pub fn head(&self) -> Option<ItemPtr> {
        self.head.clone()
    }

    /// `set_head(h)`.
    pub fn set_head(&mut self, h: ItemPtr) {
        self.head = Some(h);
    }

    /// `set_max_size(s)`.
    pub fn set_max_size(&mut self, s: u32) {
        self.max_size = s;
        if self.head.is_none() {
            return;
        }
        let head_num = self.head.as_ref().expect("checked").borrow().num;
        let minimum = std::cmp::max(0i64, head_num as i64 - self.max_size as i64);
        while let Some((&num, _)) = self.index_by_num.iter().next() {
            if (num as i64) < minimum {
                self.erase_first_from_num();
            } else {
                break;
            }
        }
    }

    /// `start_block(b)`: the first block of a new fork database.
    pub fn start_block(&mut self, b: SignedBlock) -> Result<(), ChainError> {
        let item = Rc::new(RefCell::new(ForkItem::new(b)?));
        self.insert_index(item.clone());
        self.head = Some(item);
        Ok(())
    }

    /// `pop_block()`: move the head to its parent.
    pub fn pop_block(&mut self) -> Result<(), ChainError> {
        let head = self
            .head
            .clone()
            .ok_or_else(|| ChainError::Chain("no block to pop".to_string()))?;
        let prev = head
            .borrow()
            .prev
            .as_ref()
            .and_then(Weak::upgrade)
            .ok_or_else(|| ChainError::Chain("popping block would leave head block null".to_string()))?;
        self.head = Some(prev);
        Ok(())
    }

    /// `push_block(b)`: insert a block and return the new head (the longest
    /// fork).
    pub fn push_block(&mut self, b: &SignedBlock) -> Result<ItemPtr, ChainError> {
        let item = Rc::new(RefCell::new(ForkItem::new(b.clone())?));
        self._push_block(item)?;
        Ok(self.head.clone().expect("push_block always leaves a head"))
    }

    /// `_push_block(item)`.
    fn _push_block(&mut self, item: ItemPtr) -> Result<(), ChainError> {
        if let Some(head) = &self.head {
            // Make sure the block is within the range that we are caching.
            let head_num = head.borrow().num;
            let minimum = std::cmp::max(0i64, head_num as i64 - self.max_size as i64);
            let item_num = item.borrow().num;
            if (item_num as i64) <= minimum {
                return Err(ChainError::Chain(format!(
                    "attempting to push a block that is too old: item->num {} head {} max_size {}",
                    item_num, head_num, self.max_size
                )));
            }
        }

        if self.head.is_some() && item.borrow().previous_id() != BlockIdType::default() {
            let previous = item.borrow().previous_id();
            let parent = self.index_by_id.get(&previous).cloned();
            match parent {
                Some(parent) => item.borrow_mut().prev = Some(Rc::downgrade(&parent)),
                None => {
                    return Err(ChainError::UnlinkableBlock(
                        "block does not link to known chain".to_string(),
                    ))
                }
            }
        }

        self.insert_index(item.clone());
        match &self.head {
            None => self.head = Some(item),
            Some(head) => {
                let item_num = item.borrow().num;
                let head_num = head.borrow().num;
                if item_num > head_num {
                    self.head = Some(item);
                    let minimum = head_num - std::cmp::min(self.max_size, head_num);
                    while let Some((&num, _)) = self.index_by_num.iter().next() {
                        if num < minimum {
                            self.erase_first_from_num();
                        } else {
                            break;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Insert into both indices unless the id is already known, as the
    /// `hashed_unique` + `ordered_non_unique` multi-index does.
    fn insert_index(&mut self, item: ItemPtr) {
        let id = item.borrow().id;
        if self.index_by_id.contains_key(&id) {
            return;
        }
        let num = item.borrow().num;
        self.index_by_id.insert(id, item.clone());
        self.index_by_num.entry(num).or_default().push(item);
    }

    /// Erase one item from both indices, the front of the first number bucket.
    fn erase_first_from_num(&mut self) {
        let first = self
            .index_by_num
            .iter()
            .next()
            .and_then(|(_, items)| items.first().cloned());
        let Some(item) = first else {
            return;
        };
        let id = item.borrow().id;
        self.index_by_id.remove(&id);
        self.erase_from_num(&item);
    }

    /// Erase one item from the number index by identity.
    fn erase_from_num(&mut self, item: &ItemPtr) {
        let num = item.borrow().num;
        let empty = {
            let Some(items) = self.index_by_num.get_mut(&num) else {
                return;
            };
            if let Some(position) = items.iter().position(|candidate| Rc::ptr_eq(candidate, item)) {
                items.remove(position);
            }
            items.is_empty()
        };
        if empty {
            self.index_by_num.remove(&num);
        }
    }

    /// `is_known_block(id)`.
    pub fn is_known_block(&self, id: &BlockIdType) -> bool {
        self.index_by_id.contains_key(id)
    }

    /// `fetch_block(id)`: null when unknown.
    pub fn fetch_block(&self, id: &BlockIdType) -> Option<ItemPtr> {
        self.index_by_id.get(id).cloned()
    }

    /// `fetch_block_by_number(n)`: every item of that number.
    pub fn fetch_block_by_number(&self, n: u32) -> Vec<ItemPtr> {
        self.index_by_num.get(&n).cloned().unwrap_or_default()
    }

    /// `remove(id)`.
    pub fn remove(&mut self, id: BlockIdType) -> Result<(), ChainError> {
        if let Some(item) = self.index_by_id.remove(&id) {
            self.erase_from_num(&item);
        }
        // If we're removing head, try to pop it.
        let is_head = self
            .head
            .as_ref()
            .map(|head| head.borrow().id == id)
            .unwrap_or(false);
        if is_head {
            if self.pop_block().is_err() {
                // If unable to pop normally, E.G. if head's prev is null, reset.
                self.head = None;
            }
        }
        Ok(())
    }

    /// `fetch_branch_from(first, second)`: two branches ending at a common
    /// ancestor (same prior block).
    pub fn fetch_branch_from(
        &self,
        first: BlockIdType,
        second: BlockIdType,
    ) -> Result<(BranchType, BranchType), ChainError> {
        let mut result: (BranchType, BranchType) = (Vec::new(), Vec::new());
        let mut first_branch = self.index_by_id.get(&first).cloned().ok_or_else(|| {
            ChainError::Chain(format!("block {first} is not in the fork database"))
        })?;
        let mut second_branch = self.index_by_id.get(&second).cloned().ok_or_else(|| {
            ChainError::Chain(format!("block {second} is not in the fork database"))
        })?;

        while first_branch.borrow().data.header.block_num()
            > second_branch.borrow().data.header.block_num()
        {
            result.0.push(first_branch.clone());
            let prev = first_branch.borrow().prev.as_ref().and_then(Weak::upgrade);
            first_branch = prev.ok_or_else(|| ChainError::Chain("fork branch ended".to_string()))?;
        }
        while second_branch.borrow().data.header.block_num()
            > first_branch.borrow().data.header.block_num()
        {
            result.1.push(second_branch.clone());
            let prev = second_branch.borrow().prev.as_ref().and_then(Weak::upgrade);
            second_branch = prev.ok_or_else(|| ChainError::Chain("fork branch ended".to_string()))?;
        }
        while first_branch.borrow().data.header.header.previous
            != second_branch.borrow().data.header.header.previous
        {
            result.0.push(first_branch.clone());
            result.1.push(second_branch.clone());
            let prev = first_branch.borrow().prev.as_ref().and_then(Weak::upgrade);
            first_branch = prev.ok_or_else(|| ChainError::Chain("fork branch ended".to_string()))?;
            let prev = second_branch.borrow().prev.as_ref().and_then(Weak::upgrade);
            second_branch = prev.ok_or_else(|| ChainError::Chain("fork branch ended".to_string()))?;
        }
        result.0.push(first_branch);
        result.1.push(second_branch);
        Ok(result)
    }

    /// The number of blocks in the id index, for tests.
    pub fn len(&self) -> usize {
        self.index_by_id.len()
    }

    /// Whether the id index is empty.
    pub fn is_empty(&self) -> bool {
        self.index_by_id.is_empty()
    }

    /// The block number of an item's first word, as the C++ reads it.
    pub fn num_of(id: &BlockIdType) -> u32 {
        num_from_id(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::core::block::{BlockHeader, SignedBlockHeader};
    use protocol::core::base::TimePointSec as ProtocolTime;

    fn block(previous: BlockIdType, timestamp: u32) -> SignedBlock {
        SignedBlock {
            header: SignedBlockHeader::new(BlockHeader {
                previous,
                timestamp: ProtocolTime::new(timestamp),
                witness: WitnessId::new(1).unwrap(),
                ..BlockHeader::default()
            }),
            transactions: Vec::new(),
        }
    }

    fn id(block: &SignedBlock) -> BlockIdType {
        block.header.id().unwrap()
    }

    #[test]
    fn start_push_pop_and_remove() {
        let mut fork = ForkDatabase::new();
        let b0 = block(BlockIdType::default(), 0);
        fork.start_block(b0.clone()).unwrap();
        assert_eq!(fork.len(), 1);
        assert!(fork.is_known_block(&id(&b0)));
        assert_eq!(fork.head().unwrap().borrow().id, id(&b0));

        let b1 = block(id(&b0), 1);
        let head = fork.push_block(&b1).unwrap();
        assert_eq!(head.borrow().id, id(&b1));
        assert_eq!(fork.head().unwrap().borrow().num, 2);
        assert_eq!(fork.fetch_block_by_number(2).len(), 1);

        fork.pop_block().unwrap();
        assert_eq!(fork.head().unwrap().borrow().id, id(&b0));

        // Removing the head pops it; with no parent the head is reset. The
        // other item stays in the index, as in the C++.
        fork.remove(id(&b0)).unwrap();
        assert!(fork.head().is_none());
        assert_eq!(fork.len(), 1);
    }

    #[test]
    fn push_rejects_unlinkable_and_too_old_blocks() {
        let mut fork = ForkDatabase::new();
        let b0 = block(BlockIdType::default(), 0);
        fork.start_block(b0.clone()).unwrap();

        let orphan = block(BlockIdType::from_bytes([9u8; 20]), 1);
        assert!(matches!(
            fork.push_block(&orphan),
            Err(ChainError::UnlinkableBlock(_))
        ));

        // Grow the chain past the cache size, then push an old block.
        fork.set_max_size(2);
        let mut parent = id(&b0);
        for i in 1..6u32 {
            let next = block(parent, i);
            parent = id(&next);
            fork.push_block(&next).unwrap();
        }
        // A block at number 2 (num_from_id(previous) + 1) with head at 6.
        let stale = SignedBlock {
            header: SignedBlockHeader::new(BlockHeader {
                previous: id(&b0),
                timestamp: ProtocolTime::new(99),
                witness: WitnessId::new(1).unwrap(),
                ..BlockHeader::default()
            }),
            transactions: Vec::new(),
        };
        assert!(matches!(
            fork.push_block(&stale),
            Err(ChainError::Chain(_))
        ));
        assert_eq!(fork.head().unwrap().borrow().num, 6);
    }

    #[test]
    fn longest_fork_wins_and_branches_are_fetched() {
        let mut fork = ForkDatabase::new();
        let b0 = block(BlockIdType::default(), 0);
        fork.start_block(b0.clone()).unwrap();
        let base = id(&b0);

        // Fork A: two blocks.
        let a1 = block(base, 1);
        fork.push_block(&a1).unwrap();
        let a2 = block(id(&a1), 2);
        fork.push_block(&a2).unwrap();
        let head_a = fork.head().unwrap();
        assert_eq!(head_a.borrow().id, id(&a2));

        // Fork B: one block of the same height does not replace the head.
        let b1 = block(base, 11);
        fork.push_block(&b1).unwrap();
        assert_eq!(fork.head().unwrap().borrow().id, id(&a2));
        let b2 = block(id(&b1), 12);
        fork.push_block(&b2).unwrap();
        assert_eq!(fork.head().unwrap().borrow().id, id(&a2));

        // A taller fork B wins.
        let b3 = block(id(&b2), 13);
        fork.push_block(&b3).unwrap();
        assert_eq!(fork.head().unwrap().borrow().id, id(&b3));

        let (first, second) = fork
            .fetch_branch_from(id(&b3), id(&a2))
            .unwrap();
        // The B branch has three items, the A branch two, both ending at the
        // common ancestor.
        assert_eq!(first.len(), 3);
        assert_eq!(second.len(), 2);
        assert_eq!(first[0].borrow().id, id(&b3));
        assert_eq!(first[2].borrow().id, id(&b1));
        assert_eq!(second[0].borrow().id, id(&a2));
        assert_eq!(second[1].borrow().id, id(&a1));
        assert_eq!(
            first.last().unwrap().borrow().data.header.header.previous,
            second.last().unwrap().borrow().data.header.header.previous
        );
    }

    #[test]
    fn set_max_size_prunes_old_blocks() {
        let mut fork = ForkDatabase::new();
        let b0 = block(BlockIdType::default(), 0);
        fork.start_block(b0.clone()).unwrap();
        let mut parent = id(&b0);
        for i in 1..10u32 {
            let next = block(parent, i);
            parent = id(&next);
            fork.push_block(&next).unwrap();
        }
        assert_eq!(fork.len(), 10);
        fork.set_max_size(3);
        // head.num is 10, so blocks below 7 are dropped: 4 remain (7..10).
        assert_eq!(fork.len(), 4);
        assert!(fork.fetch_block(&id(&b0)).is_none());
        assert!(fork.fetch_block(&parent).is_some());
    }

    #[test]
    fn fetch_branch_from_unknown_block_fails() {
        let fork = ForkDatabase::new();
        assert!(fork.fetch_branch_from(BlockIdType::default(), BlockIdType::default()).is_err());
    }
}
