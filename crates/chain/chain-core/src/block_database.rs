//! The block database: the raw blocks on disk, addressed by block number.
//!
//! Port of `libraries/chain/include/graphene/chain/block_database.hpp` and
//! `libraries/chain/block_database.cpp`.
//!
//! Two files in the directory: `blocks` (the packed signed blocks, appended)
//! and `index` (a flat array of 32-byte [`IndexEntry`] records, one per block
//! number, so record `n` describes block `n`). Entries can be invalidated in
//! place by zeroing `block_size`.
//!
//! Deliberate differences:
//!
//! - The C++ `std::fstream`s throw on `failbit`/`badbit`; here every read is
//!   checked and mapped to [`ChainError`], and the methods that the C++ wraps
//!   in `try`/`catch` return `None` on any failure, like the C++ `optional`.
//! - `fetch_block_id` and `remove` keep the C++ `key_not_found_exception` as
//!   [`ChainError::KeyNotFound`].
//! - The C++ struct is serialized with `FC_REFLECT` (two little-endian
//!   integers and a 20-byte block id); [`IndexEntry`] writes exactly those 32
//!   bytes.

use std::cell::RefCell;
use std::fs::{File, OpenOptions};
use std::os::fd::OwnedFd;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use protocol::core::block::{SignedBlock, num_from_id};
use protocol::types::hash_types::BlockIdType;

use crate::database::ChainError;

/// `index_entry`: where one block lives in the `blocks` file.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IndexEntry {
    /// `boost::endian::little_uint64_buf_t block_pos`.
    pub block_pos: u64,
    /// `boost::endian::little_uint32_buf_t block_size`.
    pub block_size: u32,
    /// `block_id_type block_id`.
    pub block_id: BlockIdType,
}

impl IndexEntry {
    /// `sizeof(index_entry)`: 8 + 4 + 20 bytes.
    pub const SIZE: usize = 32;

    /// The `FC_REFLECT` wire form.
    pub fn to_bytes(&self) -> [u8; Self::SIZE] {
        let mut bytes = [0u8; Self::SIZE];
        bytes[..8].copy_from_slice(&self.block_pos.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.block_size.to_le_bytes());
        bytes[12..].copy_from_slice(self.block_id.as_bytes());
        bytes
    }

    /// The `FC_REFLECT` wire form, read back.
    pub fn from_bytes(bytes: &[u8; Self::SIZE]) -> Self {
        let mut block_pos = [0u8; 8];
        block_pos.copy_from_slice(&bytes[..8]);
        let mut block_size = [0u8; 4];
        block_size.copy_from_slice(&bytes[8..12]);
        let mut block_id = [0u8; 20];
        block_id.copy_from_slice(&bytes[12..]);
        IndexEntry {
            block_pos: u64::from_le_bytes(block_pos),
            block_size: u32::from_le_bytes(block_size),
            block_id: BlockIdType::from_bytes(block_id),
        }
    }
}

/// `block_database`: the blocks file and its number-to-position index.
///
/// The two open files are stored as [`OwnedFd`]s rather than [`File`]s: `std::fs::File`
/// carries a ghost parameter in Rattle's logic, and a struct with such a field cannot be cast to
/// `dyn Any` (which `AbstractPlugin` and `Database` need). Each operation adopts the descriptor
/// into a local `File` and hands it back.
#[derive(Default)]
pub struct BlockDatabase {
    index_filename: PathBuf,
    blocks: RefCell<Option<OwnedFd>>,
    block_num_to_pos: RefCell<Option<OwnedFd>>,
}

impl BlockDatabase {
    /// An unopened database.
    pub fn new() -> Self {
        BlockDatabase::default()
    }

    fn with_file<R>(
        cell: &RefCell<Option<OwnedFd>>,
        f: impl FnOnce(&mut File) -> R,
    ) -> Result<R, ChainError> {
        let fd = cell.borrow_mut().take().ok_or_else(|| {
            ChainError::Chain("block database is not open".to_string())
        })?;
        let mut file = File::from(fd);
        let result = f(&mut file);
        *cell.borrow_mut() = Some(OwnedFd::from(file));
        Ok(result)
    }

    fn with_blocks<R>(&self, f: impl FnOnce(&mut File) -> R) -> Result<R, ChainError> {
        Self::with_file(&self.blocks, f)
    }

    fn with_index<R>(&self, f: impl FnOnce(&mut File) -> R) -> Result<R, ChainError> {
        Self::with_file(&self.block_num_to_pos, f)
    }

    /// `open(dbdir)`: create the directory and the two files if needed.
    pub fn open(&mut self, dbdir: &Path) -> Result<(), ChainError> {
        std::fs::create_dir_all(dbdir)?;
        self.index_filename = dbdir.join("index");
        let exists = self.index_filename.exists();
        let mut options = OpenOptions::new();
        options.read(true).write(true);
        if !exists {
            options.create(true).truncate(true);
        }
        let index = options.open(&self.index_filename)?;
        let blocks = options.open(dbdir.join("blocks"))?;
        *self.block_num_to_pos.borrow_mut() = Some(OwnedFd::from(index));
        *self.blocks.borrow_mut() = Some(OwnedFd::from(blocks));
        Ok(())
    }

    /// `is_open()`.
    pub fn is_open(&self) -> bool {
        self.blocks.borrow().is_some()
    }

    /// `close()`.
    pub fn close(&mut self) {
        *self.blocks.borrow_mut() = None;
        *self.block_num_to_pos.borrow_mut() = None;
    }

    /// `flush()`.
    pub fn flush(&mut self) -> Result<(), ChainError> {
        if self.blocks.borrow().is_some() {
            self.with_blocks(|blocks| blocks.flush())??;
        }
        if self.block_num_to_pos.borrow().is_some() {
            self.with_index(|index| index.flush())??;
        }
        Ok(())
    }

    fn index_len(&self) -> Result<u64, ChainError> {
        self.with_index(|index| -> Result<u64, ChainError> {
            index.seek(SeekFrom::End(0))?;
            Ok(index.stream_position()?)
        })?
    }

    fn read_entry_at(&self, position: u64) -> Result<IndexEntry, ChainError> {
        self.with_index(|index| -> Result<IndexEntry, ChainError> {
            index.seek(SeekFrom::Start(position))?;
            let mut bytes = [0u8; IndexEntry::SIZE];
            index.read_exact(&mut bytes)?;
            Ok(IndexEntry::from_bytes(&bytes))
        })?
    }

    fn read_block_data(&self, entry: &IndexEntry) -> Result<SignedBlock, ChainError> {
        if entry.block_size == 0 {
            return Err(ChainError::Chain("empty block entry".to_string()));
        }
        self.with_blocks(|blocks| -> Result<SignedBlock, ChainError> {
            blocks.seek(SeekFrom::Start(entry.block_pos))?;
            let mut data = vec![0u8; entry.block_size as usize];
            blocks.read_exact(&mut data)?;
            Ok(fc_io::raw::unpack::<SignedBlock>(&data)?)
        })?
    }

    /// `store(id, b)`: append the block and write its index entry.
    pub fn store(&mut self, id: &BlockIdType, b: &SignedBlock) -> Result<(), ChainError> {
        let id = if *id == BlockIdType::default() {
            // The C++ logs that the id was not initialized for the block.
            b.header.id().map_err(ChainError::Exception)?
        } else {
            *id
        };
        let index_position = IndexEntry::SIZE as u64 * u64::from(num_from_id(&id));

        let blocks_cell = &self.blocks;
        let index_cell = &self.block_num_to_pos;
        Self::with_file(blocks_cell, |blocks| -> Result<(), ChainError> {
            Self::with_file(index_cell, |index| -> Result<(), ChainError> {
                index.seek(SeekFrom::Start(index_position))?;
                blocks.seek(SeekFrom::End(0))?;
                let packed = fc_io::raw::pack(b)?;
                let entry = IndexEntry {
                    block_pos: blocks.stream_position()?,
                    block_size: packed.len() as u32,
                    block_id: id,
                };
                blocks.write_all(&packed)?;
                index.write_all(&entry.to_bytes())?;
                Ok(())
            })?
        })?
    }

    /// `remove(id)`: invalidate the entry if it belongs to this id.
    pub fn remove(&mut self, id: &BlockIdType) -> Result<(), ChainError> {
        let index_position = IndexEntry::SIZE as u64 * u64::from(num_from_id(id));
        if self.index_len()? <= index_position {
            return Err(ChainError::KeyNotFound(format!(
                "Block {id} not contained in block database"
            )));
        }
        let mut entry = self.read_entry_at(index_position)?;
        if entry.block_id == *id {
            entry.block_size = 0;
            self.with_index(|index| -> Result<(), ChainError> {
                index.seek(SeekFrom::Start(index_position))?;
                index.write_all(&entry.to_bytes())?;
                Ok(())
            })??;
        }
        Ok(())
    }

    /// `contains(id)`.
    pub fn contains(&self, id: &BlockIdType) -> bool {
        if *id == BlockIdType::default() {
            return false;
        }
        self.contains_inner(id).unwrap_or(false)
    }

    fn contains_inner(&self, id: &BlockIdType) -> Result<bool, ChainError> {
        let index_position = IndexEntry::SIZE as u64 * u64::from(num_from_id(id));
        if self.index_len()? < index_position + IndexEntry::SIZE as u64 {
            return Ok(false);
        }
        let entry = self.read_entry_at(index_position)?;
        Ok(entry.block_id == *id && entry.block_size > 0)
    }

    /// `fetch_block_id(block_num)`.
    pub fn fetch_block_id(&self, block_num: u32) -> Result<BlockIdType, ChainError> {
        assert!(block_num != 0);
        let index_position = IndexEntry::SIZE as u64 * u64::from(block_num);
        if self.index_len()? <= index_position {
            return Err(ChainError::KeyNotFound(format!(
                "Block number {block_num} not contained in block database"
            )));
        }
        let entry = self.read_entry_at(index_position)?;
        if entry.block_id == BlockIdType::default() {
            return Err(ChainError::Assert(
                "Empty block_id in block_database (maybe corrupt on disk?)".to_string(),
            ));
        }
        Ok(entry.block_id)
    }

    /// `fetch_optional(id)`: `None` when absent or unreadable.
    pub fn fetch_optional(&self, id: &BlockIdType) -> Option<SignedBlock> {
        self.fetch_optional_inner(id).ok().flatten()
    }

    fn fetch_optional_inner(&self, id: &BlockIdType) -> Result<Option<SignedBlock>, ChainError> {
        let index_position = IndexEntry::SIZE as u64 * u64::from(num_from_id(id));
        if self.index_len()? <= index_position {
            return Ok(None);
        }
        let entry = self.read_entry_at(index_position)?;
        if entry.block_id != *id {
            return Ok(None);
        }
        let result = self.read_block_data(&entry)?;
        if result.header.id().map_err(ChainError::Exception)? != entry.block_id {
            return Err(ChainError::Assert(
                "block id mismatch in block_database".to_string(),
            ));
        }
        Ok(Some(result))
    }

    /// `fetch_by_number(block_num)`: `None` when absent or unreadable.
    pub fn fetch_by_number(&self, block_num: u32) -> Option<SignedBlock> {
        self.fetch_by_number_inner(block_num).ok().flatten()
    }

    fn fetch_by_number_inner(&self, block_num: u32) -> Result<Option<SignedBlock>, ChainError> {
        let index_position = IndexEntry::SIZE as u64 * u64::from(block_num);
        if self.index_len()? <= index_position {
            return Ok(None);
        }
        let entry = self.read_entry_at(index_position)?;
        let result = self.read_block_data(&entry)?;
        if result.header.id().map_err(ChainError::Exception)? != entry.block_id {
            return Err(ChainError::Assert(
                "block id mismatch in block_database".to_string(),
            ));
        }
        Ok(Some(result))
    }

    /// `last_index_entry()`: the last valid entry, truncating the index past
    /// every invalid tail entry as the C++ does.
    fn last_index_entry(&self) -> Result<Option<IndexEntry>, ChainError> {
        let position = self.with_index(|index| -> Result<u64, ChainError> {
            index.seek(SeekFrom::End(0))?;
            Ok(index.stream_position()?)
        })??;
        if position < IndexEntry::SIZE as u64 {
            return Ok(None);
        }
        let mut position = position - position % IndexEntry::SIZE as u64;
        let blocks_size = self.with_blocks(|blocks| -> Result<u64, ChainError> {
            blocks.seek(SeekFrom::End(0))?;
            Ok(blocks.stream_position()?)
        })??;
        while position > 0 {
            position -= IndexEntry::SIZE as u64;
            let bytes = self.with_index(|index| -> Result<[u8; IndexEntry::SIZE], ChainError> {
                index.seek(SeekFrom::Start(position))?;
                let mut bytes = [0u8; IndexEntry::SIZE];
                let _read = index.read(&mut bytes)?;
                Ok(bytes)
            })??;
            let penultimate = position + IndexEntry::SIZE as u64;
            let full_len = self.with_index(|index| -> Result<u64, ChainError> {
                index.seek(SeekFrom::End(0))?;
                Ok(index.stream_position()?)
            })??;
            if full_len >= penultimate {
                let entry = IndexEntry::from_bytes(&bytes);
                if entry.block_size > 0
                    && entry.block_pos + u64::from(entry.block_size) <= blocks_size
                {
                    if let Ok(block) = self.read_block_data(&entry) {
                        if let Ok(block_id) = block.header.id() {
                            if block_id == entry.block_id {
                                return Ok(Some(entry));
                            }
                        }
                    }
                }
            }
            let file = OpenOptions::new().write(true).open(&self.index_filename)?;
            file.set_len(position)?;
        }
        Ok(None)
    }

    /// `last()`: the last block, if any.
    pub fn last(&self) -> Option<SignedBlock> {
        let entry = self.last_index_entry().ok().flatten()?;
        self.fetch_by_number(num_from_id(&entry.block_id))
    }

    /// `last_id()`: the id of the last block, if any.
    pub fn last_id(&self) -> Option<BlockIdType> {
        self.last_index_entry().ok().flatten().map(|entry| entry.block_id)
    }

    /// `blocks_current_position()`: the read position in the blocks file.
    pub fn blocks_current_position(&self) -> Result<usize, ChainError> {
        Ok(self.with_blocks(|blocks| blocks.stream_position())?? as usize)
    }

    /// `total_block_size()`: the blocks file length.
    pub fn total_block_size(&self) -> Result<usize, ChainError> {
        self.with_blocks(|blocks| -> Result<usize, ChainError> {
            blocks.seek(SeekFrom::End(0))?;
            Ok(blocks.stream_position()? as usize)
        })?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use protocol::core::base::TimePointSec as ProtocolTime;
    use protocol::core::block::{BlockHeader, SignedBlockHeader};
    use protocol::types::ids::WitnessId;

    fn temp_dir(name: &str) -> PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "chain-core-{name}-{}-{stamp}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn chain(blocks: &mut BlockDatabase, timestamps: &[u32]) -> Vec<(BlockIdType, SignedBlock)> {
        let mut result = Vec::new();
        let mut previous = BlockIdType::default();
        for &timestamp in timestamps {
            let block = SignedBlock {
                header: SignedBlockHeader::new(BlockHeader {
                    previous,
                    timestamp: ProtocolTime::new(timestamp),
                    witness: WitnessId::new(1).unwrap(),
                    ..BlockHeader::default()
                }),
                transactions: Vec::new(),
            };
            let id = block.header.id().unwrap();
            blocks.store(&id, &block).unwrap();
            result.push((id, block));
            previous = id;
        }
        result
    }

    #[test]
    fn index_entry_is_thirty_two_little_endian_bytes() {
        let entry = IndexEntry {
            block_pos: 0x0102_0304_0506_0708,
            block_size: 0x090a_0b0c,
            block_id: BlockIdType::from_bytes([7u8; 20]),
        };
        let bytes = entry.to_bytes();
        assert_eq!(bytes.len(), 32);
        assert_eq!(&bytes[..8], &entry.block_pos.to_le_bytes());
        assert_eq!(&bytes[8..12], &entry.block_size.to_le_bytes());
        assert_eq!(&bytes[12..], &[7u8; 20]);
        assert_eq!(IndexEntry::from_bytes(&bytes), entry);
    }

    #[test]
    fn store_fetch_contains_and_persist() {
        let dir = temp_dir("block-database");
        let mut blocks = BlockDatabase::new();
        blocks.open(&dir).unwrap();
        assert!(blocks.is_open());

        let stored = chain(&mut blocks, &[1, 2, 3]);
        blocks.flush().unwrap();

        for (id, block) in &stored {
            assert!(blocks.contains(id));
            assert_eq!(blocks.fetch_optional(id).unwrap(), *block);
        }
        let first_id = stored[0].0;
        assert_eq!(blocks.fetch_block_id(1).unwrap(), first_id);
        assert_eq!(blocks.fetch_by_number(2).unwrap(), stored[1].1);
        assert_eq!(blocks.last().unwrap(), stored[2].1);
        assert_eq!(blocks.last_id().unwrap(), stored[2].0);
        assert!(blocks.total_block_size().unwrap() > 0);

        // Unknown numbers and ids are absent, not errors.
        assert!(!blocks.contains(&BlockIdType::from_bytes([9u8; 20])));
        assert!(blocks.fetch_optional(&BlockIdType::from_bytes([9u8; 20])).is_none());
        assert!(blocks.fetch_by_number(9).is_none());
        assert!(matches!(
            blocks.fetch_block_id(9),
            Err(ChainError::KeyNotFound(_))
        ));

        // Reopen: entries are on disk.
        blocks.close();
        let mut reopened = BlockDatabase::new();
        reopened.open(&dir).unwrap();
        assert_eq!(reopened.last_id().unwrap(), stored[2].0);
        assert_eq!(reopened.fetch_by_number(1).unwrap(), stored[0].1);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn remove_invalidates_only_a_matching_id() {
        let dir = temp_dir("block-database-remove");
        let mut blocks = BlockDatabase::new();
        blocks.open(&dir).unwrap();
        let stored = chain(&mut blocks, &[1, 2]);

        // Removing with a different id of the same block number does nothing.
        let mut same_num = *stored[0].0.as_bytes();
        same_num[4] ^= 1;
        blocks.remove(&BlockIdType::from_bytes(same_num)).unwrap();
        assert!(blocks.contains(&stored[0].0));

        blocks.remove(&stored[0].0).unwrap();
        assert!(!blocks.contains(&stored[0].0));
        assert!(blocks.fetch_optional(&stored[0].0).is_none());
        // The second block still reads.
        assert_eq!(blocks.fetch_optional(&stored[1].0).unwrap(), stored[1].1);

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn last_index_entry_skips_an_invalid_tail() {
        let dir = temp_dir("block-database-tail");
        let mut blocks = BlockDatabase::new();
        blocks.open(&dir).unwrap();
        let stored = chain(&mut blocks, &[1, 2]);
        // Corrupt the blocks file so the last entry can no longer be read.
        let blocks_path = dir.join("blocks");
        let len = std::fs::metadata(&blocks_path).unwrap().len();
        let file = OpenOptions::new().write(true).open(&blocks_path).unwrap();
        file.set_len(len - 4).unwrap();
        drop(file);

        assert_eq!(blocks.last_id().unwrap(), stored[0].0);
        // The invalid tail entry was truncated: block 1's entry at 32 stays.
        assert_eq!(blocks.index_len().unwrap(), 2 * IndexEntry::SIZE as u64);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
