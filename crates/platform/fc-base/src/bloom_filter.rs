//! Port of `libraries/fc/include/fc/bloom_filter.hpp`, the Open Bloom Filter
//! by Arash Partow.
//!
//! The structure and the arithmetic are kept: the same predefined salt table,
//! the same salt mixing for up to 128 hash functions, the same `hash_ap`
//! byte hash, the same index computation and the same bit-wise set
//! operations.
//!
//! ## Rust mapping
//!
//! - `operator!` becomes [`std::ops::Not`] with `Output = bool`, so `!filter`
//!   keeps its C++ spelling.
//! - The overloaded `insert`/`contains` become [`BloomKey`], implemented for
//!   strings, byte slices and the primitive POD types that C++ would accept
//!   (their native-endian bytes are hashed, exactly like the
//!   `reinterpret_cast`).
//! - `contains_all`/`contains_none` return the first failing element through
//!   [`BloomFilter::find_missing`] and [`BloomFilter::find_present`], which is
//!   what the C++ iterators return.
//! - `operator&`, `|` and `^` are the [`std::ops::BitAnd`] family.
//!
//! ## Deliberate differences
//!
//! - For more than 128 hash functions the C++ calls `srand`/`rand`, which are
//!   implementation-defined. The port uses a fixed LCG seeded from the same
//!   `random_seed`, so the result is deterministic and documented.
//! - `hash_ap` reads native-endian words in C++; the port reads little-endian
//!   words, matching the x86-64 target.
//! - C++ unsigned arithmetic wraps; the port uses `wrapping_*` so that a debug
//!   build behaves the same.
//! - The C++ `virtual` methods have no dynamic dispatch need in this port, so
//!   they are plain methods.

use std::ops::{BitAnd, BitAndAssign, BitOr, BitOrAssign, BitXor, BitXorAssign, Not};

/// `fc::bits_per_char`: 8 bits in one `unsigned char`.
pub const BITS_PER_CHAR: usize = 8;

/// `fc::bit_mask`.
pub const BIT_MASK: [u8; BITS_PER_CHAR] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80];

/// `bloom_parameters::optimal_parameters_t`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OptimalParameters {
    /// The number of hash functions.
    pub number_of_hashes: u32,
    /// The table size in bits.
    pub table_size: u64,
}

/// `fc::bloom_parameters`.
#[derive(Clone, Debug, PartialEq)]
pub struct BloomParameters {
    /// Minimum table size in bits.
    pub minimum_size: u64,
    /// Maximum table size in bits.
    pub maximum_size: u64,
    /// Minimum number of hash functions.
    pub minimum_number_of_hashes: u32,
    /// Maximum number of hash functions.
    pub maximum_number_of_hashes: u32,
    /// The approximate number of inserted elements.
    pub projected_element_count: u64,
    /// The expected false positive probability.
    pub false_positive_probability: f64,
    /// The seed for the salt generation.
    pub random_seed: u64,
    /// The computed parameters.
    pub optimal_parameters: OptimalParameters,
}

impl Default for BloomParameters {
    /// `bloom_parameters()`.
    fn default() -> Self {
        BloomParameters {
            minimum_size: 1,
            maximum_size: u64::MAX,
            minimum_number_of_hashes: 1,
            maximum_number_of_hashes: u32::MAX,
            projected_element_count: 10_000,
            false_positive_probability: 1.0 / 10_000.0,
            random_seed: 0xA5A5_A5A5_5A5A_5A5A,
            optimal_parameters: OptimalParameters::default(),
        }
    }
}

impl BloomParameters {
    /// `bloom_parameters(projected_element_count, false_positive_probability,
    /// maximum_size)`: the C++ constructor also computes the optimal
    /// parameters and ignores the result.
    pub fn new(
        projected_element_count: u64,
        false_positive_probability: f64,
        maximum_size: u64,
    ) -> Self {
        let mut parameters = BloomParameters {
            maximum_size,
            projected_element_count,
            false_positive_probability,
            ..BloomParameters::default()
        };
        parameters.compute_optimal_parameters();
        parameters
    }

    /// `compute_optimal_parameters()`: the same search over `k`, returning
    /// `false` when the parameters are invalid.
    pub fn compute_optimal_parameters(&mut self) -> bool {
        if !self.is_valid() {
            return false;
        }

        let mut min_m = f64::INFINITY;
        let mut min_k = 0.0f64;
        let mut k = 1.0f64;
        while k < 1000.0 {
            let numerator = -k * self.projected_element_count as f64;
            let denominator = (1.0 - self.false_positive_probability.powf(1.0 / k)).ln();
            let current_m = numerator / denominator;
            if current_m < min_m {
                min_m = current_m;
                min_k = k;
            }
            k += 1.0;
        }

        let mut table_size = min_m as u64;
        let number_of_hashes = min_k as u32;
        table_size += if table_size % BITS_PER_CHAR as u64 != 0 {
            BITS_PER_CHAR as u64 - (table_size % BITS_PER_CHAR as u64)
        } else {
            0
        };

        let mut optimal = OptimalParameters {
            number_of_hashes,
            table_size,
        };
        if optimal.number_of_hashes < self.minimum_number_of_hashes {
            optimal.number_of_hashes = self.minimum_number_of_hashes;
        } else if optimal.number_of_hashes > self.maximum_number_of_hashes {
            optimal.number_of_hashes = self.maximum_number_of_hashes;
        }
        if optimal.table_size < self.minimum_size {
            optimal.table_size = self.minimum_size;
        } else if optimal.table_size > self.maximum_size {
            optimal.table_size = self.maximum_size;
        }
        self.optimal_parameters = optimal;
        true
    }

    /// Whether the parameters pass the C++ `operator!` test.
    pub fn is_valid(&self) -> bool {
        self.minimum_size <= self.maximum_size
            && self.minimum_number_of_hashes <= self.maximum_number_of_hashes
            && self.minimum_number_of_hashes >= 1
            && self.maximum_number_of_hashes != 0
            && self.projected_element_count != 0
            && self.false_positive_probability >= 0.0
            && !self.false_positive_probability.is_infinite()
            && self.random_seed != 0
            && self.random_seed != u64::MAX
    }
}

impl Not for BloomParameters {
    type Output = bool;

    /// The C++ `operator!`: true for invalid parameters.
    fn not(self) -> bool {
        !self.is_valid()
    }
}

impl Not for &BloomParameters {
    type Output = bool;

    fn not(self) -> bool {
        !self.is_valid()
    }
}

/// The precomputed salts of the C++ `generate_unique_salt`.
const PREDEFINED_SALT: [u32; 128] = [
    0xAAAAAAAA, 0x55555555, 0x33333333, 0xCCCCCCCC, 0x66666666, 0x99999999, 0xB5B5B5B5, 0x4B4B4B4B,
    0xAA55AA55, 0x55335533, 0x33CC33CC, 0xCC66CC66, 0x66996699, 0x99B599B5, 0xB54BB54B, 0x4BAA4BAA,
    0xAA33AA33, 0x55CC55CC, 0x33663366, 0xCC99CC99, 0x66B566B5, 0x994B994B, 0xB5AAB5AA, 0xAAAAAA33,
    0x555555CC, 0x33333366, 0xCCCCCC99, 0x666666B5, 0x9999994B, 0xB5B5B5AA, 0xFFFFFFFF, 0xFFFF0000,
    0xB823D5EB, 0xC1191CDF, 0xF623AEB3, 0xDB58499F, 0xC8D42E70, 0xB173F616, 0xA91A5967, 0xDA427D63,
    0xB1E8A2EA, 0xF6C0D155, 0x4909FEA3, 0xA68CC6A7, 0xC395E782, 0xA26057EB, 0x0CD5DA28, 0x467C5492,
    0xF15E6982, 0x61C6FAD3, 0x9615E352, 0x6E9E355A, 0x689B563E, 0x0C9831A8, 0x6753C18B, 0xA622689B,
    0x8CA63C47, 0x42CC2884, 0x8E89919B, 0x6EDBD7D3, 0x15B6796C, 0x1D6FDFE4, 0x63FF9092, 0xE7401432,
    0xEFFE9412, 0xAEAEDF79, 0x9F245A31, 0x83C136FC, 0xC3DA4A8C, 0xA5112C8C, 0x5271F491, 0x9A948DAB,
    0xCEE59A8D, 0xB5F525AB, 0x59D13217, 0x24E7C331, 0x697C2103, 0x84B0A460, 0x86156DA9, 0xAEF2AC68,
    0x23243DA5, 0x3F649643, 0x5FA495A8, 0x67710DF8, 0x9A6C499E, 0xDCFB0227, 0x46A43433, 0x1832B07A,
    0xC46AFF3C, 0xB9C8FFF0, 0xC9500467, 0x34431BDF, 0xB652432B, 0xE367F12B, 0x427F4C1B, 0x224C006E,
    0x2E7E5A89, 0x96F99AA5, 0x0BEB452A, 0x2FD87C39, 0x74B2E1FB, 0x222EFD24, 0xF357F60C, 0x440FCB1E,
    0x8BBE030F, 0x6704DC29, 0x1144D12F, 0x948B1355, 0x6D8FD7E9, 0x1C11A014, 0xADD1592F, 0xFB3C712E,
    0xFC77642F, 0xF9C4CE8C, 0x31312FB9, 0x08B0DD79, 0x318FA6E7, 0xC040D23D, 0xC0589AA7, 0x0CA5C075,
    0xF874B172, 0x0CF914D5, 0x784D3280, 0x4E8CFEBC, 0xC569F575, 0xCDB2A091, 0x2CC016B4, 0x5C5F4421,
];

/// A deterministic replacement for C's `rand()` in the >128-salt branch.
///
/// The C++ calls `srand(random_seed)` and `rand()`, which differ between C
/// libraries; this LCG gives reproducible salts instead.
struct LibcRand {
    state: u32,
}

impl LibcRand {
    fn new(seed: u32) -> Self {
        LibcRand { state: seed }
    }

    /// A POSIX-style `rand()`: 31 bits from a 32-bit LCG.
    fn next(&mut self) -> u32 {
        self.state = self
            .state
            .wrapping_mul(1_103_515_245)
            .wrapping_add(12_345);
        (self.state >> 16) & 0x7fff
    }
}

/// `fc::bloom_filter`.
#[derive(Clone, Debug, Default)]
pub struct BloomFilter {
    /// The hash seeds.
    pub salt: Vec<u32>,
    /// The bits, eight per byte.
    pub bit_table: Vec<u8>,
    /// `salt_.size()`.
    pub salt_count: u32,
    /// The table size in bits.
    pub table_size: u64,
    /// The number of elements the filter was sized for.
    pub projected_element_count: u64,
    /// The number of inserted elements.
    pub inserted_element_count: u64,
    /// The mixed random seed.
    pub random_seed: u64,
    /// The requested false positive probability.
    pub desired_false_positive_probability: f64,
}

impl BloomFilter {
    /// `bloom_filter(const bloom_parameters&)`.
    pub fn from_parameters(parameters: &BloomParameters) -> Self {
        let mut filter = BloomFilter {
            salt_count: parameters.optimal_parameters.number_of_hashes,
            table_size: parameters.optimal_parameters.table_size,
            projected_element_count: parameters.projected_element_count,
            inserted_element_count: 0,
            random_seed: parameters
                .random_seed
                .wrapping_mul(0xA5A5_A5A5)
                .wrapping_add(1),
            desired_false_positive_probability: parameters.false_positive_probability,
            ..BloomFilter::default()
        };
        filter.generate_unique_salt();
        filter
            .bit_table
            .resize((filter.table_size / BITS_PER_CHAR as u64) as usize, 0);
        filter
    }

    /// `clear()`: zero the bits and the inserted count.
    pub fn clear(&mut self) {
        self.bit_table.fill(0);
        self.inserted_element_count = 0;
    }

    /// `insert(const unsigned char*, length)`.
    pub fn insert_bytes(&mut self, key: &[u8]) {
        for salt in &self.salt {
            let hash = self.hash_ap(key, *salt);
            let (bit_index, bit) = self.compute_indices(hash);
            self.bit_table[bit_index / BITS_PER_CHAR] |= BIT_MASK[bit];
        }
        self.inserted_element_count = self.inserted_element_count.wrapping_add(1);
    }

    /// `insert(const T&)` for a POD key.
    pub fn insert<K: BloomKey + ?Sized>(&mut self, key: &K) {
        key.insert_into(self);
    }

    /// `insert(const std::string&)`.
    pub fn insert_str(&mut self, key: &str) {
        self.insert_bytes(key.as_bytes());
    }

    /// `contains(const unsigned char*, length)`.
    pub fn contains_bytes(&self, key: &[u8]) -> bool {
        for salt in &self.salt {
            let hash = self.hash_ap(key, *salt);
            let (bit_index, bit) = self.compute_indices(hash);
            if self.bit_table[bit_index / BITS_PER_CHAR] & BIT_MASK[bit] != BIT_MASK[bit] {
                return false;
            }
        }
        true
    }

    /// `contains(const T&)` for a POD key.
    pub fn contains<K: BloomKey + ?Sized>(&self, key: &K) -> bool {
        key.contained_in(self)
    }

    /// `contains(const std::string&)`.
    pub fn contains_str(&self, key: &str) -> bool {
        self.contains_bytes(key.as_bytes())
    }

    /// The first element that is not in the filter, like `contains_all`'s
    /// returned iterator.
    pub fn find_missing<'a, K, I>(&self, items: I) -> Option<&'a K>
    where
        K: BloomKey + ?Sized + 'a,
        I: IntoIterator<Item = &'a K>,
    {
        items.into_iter().find(|item| !self.contains(*item))
    }

    /// Whether every element is in the filter.
    pub fn contains_all<'a, K, I>(&self, items: I) -> bool
    where
        K: BloomKey + ?Sized + 'a,
        I: IntoIterator<Item = &'a K>,
    {
        self.find_missing(items).is_none()
    }

    /// The first element that is in the filter, like `contains_none`'s
    /// returned iterator.
    pub fn find_present<'a, K, I>(&self, items: I) -> Option<&'a K>
    where
        K: BloomKey + ?Sized + 'a,
        I: IntoIterator<Item = &'a K>,
    {
        items.into_iter().find(|item| self.contains(*item))
    }

    /// Whether no element is in the filter.
    pub fn contains_none<'a, K, I>(&self, items: I) -> bool
    where
        K: BloomKey + ?Sized + 'a,
        I: IntoIterator<Item = &'a K>,
    {
        self.find_present(items).is_none()
    }

    /// `size()`: the table size in bits.
    pub fn size(&self) -> u64 {
        self.table_size
    }

    /// `element_count()`.
    pub fn element_count(&self) -> u64 {
        self.inserted_element_count
    }

    /// `effective_fpp()`.
    pub fn effective_fpp(&self) -> f64 {
        let hashes = self.salt.len() as f64;
        let inserted = self.inserted_element_count as f64;
        let size = self.size() as f64;
        (1.0 - (-1.0 * hashes * inserted / size).exp()).powf(hashes)
    }

    /// `table()`.
    pub fn table(&self) -> &[u8] {
        &self.bit_table
    }

    /// `hash_count()`. The C++ method is non-const; this one does not need to
    /// be.
    pub fn hash_count(&self) -> usize {
        self.salt.len()
    }

    /// `compute_indices(hash, bit_index, bit)`.
    fn compute_indices(&self, hash: u32) -> (usize, usize) {
        let bit_index = (u64::from(hash) % self.table_size) as usize;
        (bit_index, bit_index % BITS_PER_CHAR)
    }

    /// `generate_unique_salt()`.
    fn generate_unique_salt(&mut self) {
        if self.salt_count as usize <= PREDEFINED_SALT.len() {
            self.salt
                .extend_from_slice(&PREDEFINED_SALT[..self.salt_count as usize]);
            for index in 0..self.salt.len() {
                self.salt[index] = self.salt[index]
                    .wrapping_mul(self.salt[(index + 3) % self.salt.len()])
                    .wrapping_add(self.random_seed as u32);
            }
        } else {
            self.salt.extend_from_slice(&PREDEFINED_SALT);
            let mut random = LibcRand::new(self.random_seed as u32);
            while self.salt.len() < self.salt_count as usize {
                let current_salt = random.next().wrapping_mul(random.next());
                if current_salt == 0 {
                    continue;
                }
                if !self.salt.contains(&current_salt) {
                    self.salt.push(current_salt);
                }
            }
        }
    }

    /// `hash_ap(begin, remaining_length, hash)`, with the C++'s unsigned
    /// wrapping arithmetic.
    fn hash_ap(&self, data: &[u8], hash: u32) -> u32 {
        let mut hash = hash;
        let mut position = 0usize;
        let mut remaining = data.len();
        let mut loop_count = 0u32;

        while remaining >= 8 {
            let i1 = u32::from_le_bytes([
                data[position],
                data[position + 1],
                data[position + 2],
                data[position + 3],
            ]);
            position += 4;
            let i2 = u32::from_le_bytes([
                data[position],
                data[position + 1],
                data[position + 2],
                data[position + 3],
            ]);
            position += 4;

            hash ^= (hash << 7)
                ^ i1.wrapping_mul(hash >> 3)
                ^ (!(hash << 11).wrapping_add(i2 ^ (hash >> 5)));

            remaining -= 8;
        }

        if remaining != 0 {
            if remaining >= 4 {
                let i = u32::from_le_bytes([
                    data[position],
                    data[position + 1],
                    data[position + 2],
                    data[position + 3],
                ]);
                if loop_count & 0x01 != 0 {
                    hash ^= (hash << 7) ^ i.wrapping_mul(hash >> 3);
                } else {
                    hash ^= !(hash << 11).wrapping_add(i ^ (hash >> 5));
                }
                loop_count = loop_count.wrapping_add(1);
                remaining -= 4;
                position += 4;
            }

            if remaining >= 2 {
                let i = u16::from_le_bytes([data[position], data[position + 1]]);
                if loop_count & 0x01 != 0 {
                    hash ^= (hash << 7) ^ u32::from(i).wrapping_mul(hash >> 3);
                } else {
                    hash ^= !(hash << 11).wrapping_add(u32::from(i) ^ (hash >> 5));
                }
                loop_count = loop_count.wrapping_add(1);
                remaining -= 2;
                position += 2;
            }

            if remaining != 0 {
                hash = hash.wrapping_add(
                    (u32::from(data[position]) ^ hash.wrapping_mul(0xA5A5_A5A5))
                        .wrapping_add(loop_count),
                );
            }
        }

        hash
    }
}

impl From<&BloomParameters> for BloomFilter {
    fn from(parameters: &BloomParameters) -> Self {
        BloomFilter::from_parameters(parameters)
    }
}

impl PartialEq for BloomFilter {
    /// The C++ `operator==` over every stored field.
    fn eq(&self, other: &Self) -> bool {
        self.salt_count == other.salt_count
            && self.table_size == other.table_size
            && self.bit_table.len() == other.bit_table.len()
            && self.projected_element_count == other.projected_element_count
            && self.inserted_element_count == other.inserted_element_count
            && self.random_seed == other.random_seed
            && self.desired_false_positive_probability
                == other.desired_false_positive_probability
            && self.salt == other.salt
            && self.bit_table == other.bit_table
    }
}

impl Not for BloomFilter {
    type Output = bool;

    /// The C++ `operator!`: true when there is no table.
    fn not(self) -> bool {
        self.table_size == 0
    }
}

impl Not for &BloomFilter {
    type Output = bool;

    fn not(self) -> bool {
        self.table_size == 0
    }
}

impl BitAndAssign for BloomFilter {
    /// `operator&=`: intersection, only for compatible filters.
    fn bitand_assign(&mut self, other: Self) {
        if self.salt_count == other.salt_count
            && self.table_size == other.table_size
            && self.random_seed == other.random_seed
        {
            for (left, right) in self.bit_table.iter_mut().zip(&other.bit_table) {
                *left &= right;
            }
        }
    }
}

impl BitOrAssign for BloomFilter {
    /// `operator|=`: union, only for compatible filters.
    fn bitor_assign(&mut self, other: Self) {
        if self.salt_count == other.salt_count
            && self.table_size == other.table_size
            && self.random_seed == other.random_seed
        {
            for (left, right) in self.bit_table.iter_mut().zip(&other.bit_table) {
                *left |= right;
            }
        }
    }
}

impl BitXorAssign for BloomFilter {
    /// `operator^=`: difference, only for compatible filters.
    fn bitxor_assign(&mut self, other: Self) {
        if self.salt_count == other.salt_count
            && self.table_size == other.table_size
            && self.random_seed == other.random_seed
        {
            for (left, right) in self.bit_table.iter_mut().zip(&other.bit_table) {
                *left ^= right;
            }
        }
    }
}

impl BitAnd for BloomFilter {
    type Output = BloomFilter;

    fn bitand(self, other: Self) -> Self::Output {
        let mut result = self;
        result &= other;
        result
    }
}

impl BitOr for BloomFilter {
    type Output = BloomFilter;

    fn bitor(self, other: Self) -> Self::Output {
        let mut result = self;
        result |= other;
        result
    }
}

impl BitXor for BloomFilter {
    type Output = BloomFilter;

    fn bitxor(self, other: Self) -> Self::Output {
        let mut result = self;
        result ^= other;
        result
    }
}

/// The overloaded `insert`/`contains` key types.
pub trait BloomKey {
    /// Insert this key.
    fn insert_into(&self, filter: &mut BloomFilter);
    /// Whether this key is (probably) in the filter.
    fn contained_in(&self, filter: &BloomFilter) -> bool;
}

impl BloomKey for str {
    fn insert_into(&self, filter: &mut BloomFilter) {
        filter.insert_bytes(self.as_bytes());
    }

    fn contained_in(&self, filter: &BloomFilter) -> bool {
        filter.contains_bytes(self.as_bytes())
    }
}

impl BloomKey for String {
    fn insert_into(&self, filter: &mut BloomFilter) {
        filter.insert_bytes(self.as_bytes());
    }

    fn contained_in(&self, filter: &BloomFilter) -> bool {
        filter.contains_bytes(self.as_bytes())
    }
}

impl BloomKey for [u8] {
    fn insert_into(&self, filter: &mut BloomFilter) {
        filter.insert_bytes(self);
    }

    fn contained_in(&self, filter: &BloomFilter) -> bool {
        filter.contains_bytes(self)
    }
}

impl BloomKey for Vec<u8> {
    fn insert_into(&self, filter: &mut BloomFilter) {
        filter.insert_bytes(self);
    }

    fn contained_in(&self, filter: &BloomFilter) -> bool {
        filter.contains_bytes(self)
    }
}

macro_rules! impl_bloom_key_pod {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl BloomKey for $ty {
                fn insert_into(&self, filter: &mut BloomFilter) {
                    filter.insert_bytes(&self.to_ne_bytes());
                }

                fn contained_in(&self, filter: &BloomFilter) -> bool {
                    filter.contains_bytes(&self.to_ne_bytes())
                }
            }
        )+
    };
}

impl_bloom_key_pod!(u8, u16, u32, u64, u128, usize, i8, i16, i32, i64, i128, isize, f32, f64);

impl BloomKey for bool {
    fn insert_into(&self, filter: &mut BloomFilter) {
        filter.insert_bytes(&[u8::from(*self)]);
    }

    fn contained_in(&self, filter: &BloomFilter) -> bool {
        filter.contains_bytes(&[u8::from(*self)])
    }
}

impl BloomKey for char {
    fn insert_into(&self, filter: &mut BloomFilter) {
        filter.insert_bytes(&(*self as u32).to_ne_bytes());
    }

    fn contained_in(&self, filter: &BloomFilter) -> bool {
        filter.contains_bytes(&(*self as u32).to_ne_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_filter() -> BloomFilter {
        let mut parameters = BloomParameters::default();
        assert!(parameters.compute_optimal_parameters());
        BloomFilter::from_parameters(&parameters)
    }

    #[test]
    fn default_parameters_are_valid_and_compute() {
        let mut parameters = BloomParameters::default();
        assert!(parameters.is_valid());
        // The C++ operator! is true for *invalid* parameters.
        assert_eq!(!(&parameters), false);
        assert!(parameters.compute_optimal_parameters());
        assert!(parameters.optimal_parameters.table_size > 0);
        assert_eq!(parameters.optimal_parameters.table_size % 8, 0);
        assert!(parameters.optimal_parameters.number_of_hashes >= 1);

        let invalid = BloomParameters {
            minimum_size: 10,
            maximum_size: 1,
            ..BloomParameters::default()
        };
        assert!(!invalid.is_valid());
        assert!(!(&invalid));
        let mut invalid = invalid;
        assert!(!invalid.compute_optimal_parameters());

        let invalid = BloomParameters {
            random_seed: 0,
            ..BloomParameters::default()
        };
        assert!(!invalid.is_valid());
        let invalid = BloomParameters {
            projected_element_count: 0,
            ..BloomParameters::default()
        };
        assert!(!invalid.is_valid());
    }

    #[test]
    fn constructor_computes_parameters() {
        let parameters = BloomParameters::new(1_000, 0.01, u64::MAX);
        assert!(parameters.optimal_parameters.table_size > 0);
        assert!(parameters.optimal_parameters.number_of_hashes >= 1);
    }

    #[test]
    fn insert_and_contains_strings() {
        let mut filter = default_filter();
        assert!(!filter.contains_str("hello"));
        assert!(filter.bit_table.iter().all(|byte| *byte == 0));
        filter.insert_str("hello");
        filter.insert(&"world".to_string());
        assert!(filter.contains_str("hello"));
        assert!(filter.contains(&"world".to_string()));
        assert!(!filter.contains_str("other"));
        assert_eq!(filter.element_count(), 2);
        assert_eq!(filter.hash_count(), filter.salt.len());
        assert!(filter.size() > 0);
        assert!(!(!filter));
    }

    #[test]
    fn no_false_negatives() {
        let mut filter = default_filter();
        let keys: Vec<String> = (0..500).map(|i| format!("key-{i}")).collect();
        for key in &keys {
            filter.insert_str(key);
        }
        for key in &keys {
            assert!(filter.contains_str(key), "missing {key}");
        }
        assert_eq!(filter.element_count(), 500);
        let false_positives = (0..500)
            .filter(|i| filter.contains_str(&format!("absent-{i}")))
            .count();
        // The requested rate is 1e-4; with 500 absent keys this is a sanity
        // bound, not a guarantee.
        assert!(false_positives < 50);
    }

    #[test]
    fn pod_keys_use_their_bytes() {
        let mut filter = default_filter();
        filter.insert(&42u64);
        filter.insert(&"text".to_string());
        filter.insert_bytes(&[1u8, 2, 3]);
        assert!(filter.contains(&42u64));
        assert!(filter.contains(&"text".to_string()));
        assert!(filter.contains_bytes(&[1u8, 2, 3]));
        assert!(!filter.contains(&43u64));
    }

    #[test]
    fn all_and_none() {
        let mut filter = default_filter();
        filter.insert_str("a");
        filter.insert_str("b");
        let items = ["a".to_string(), "b".to_string()];
        assert!(filter.contains_all(items.iter()));
        assert!(!filter.contains_none(items.iter()));
        assert_eq!(filter.find_missing(items.iter()), None);
        let mixed = ["a".to_string(), "z".to_string()];
        assert_eq!(
            filter.find_missing(mixed.iter()),
            Some(&"z".to_string())
        );
        assert_eq!(
            filter.find_present(mixed.iter()),
            Some(&"a".to_string())
        );
    }

    #[test]
    fn clear_and_equality() {
        let mut filter = default_filter();
        filter.insert_str("x");
        let copy = filter.clone();
        assert_eq!(filter, copy);
        filter.clear();
        assert_ne!(filter, copy);
        assert_eq!(filter.element_count(), 0);
        assert!(filter.bit_table.iter().all(|byte| *byte == 0));
        let absent = ["x".to_string()];
        assert!(filter.contains_none(absent.iter()));
    }

    #[test]
    fn set_operations() {
        let mut left = default_filter();
        let mut right = default_filter();
        left.insert_str("left");
        left.insert_str("both");
        right.insert_str("right");
        right.insert_str("both");

        let union = left.clone() | right.clone();
        assert!(union.contains_str("left"));
        assert!(union.contains_str("right"));
        assert!(union.contains_str("both"));

        let intersection = left.clone() & right.clone();
        assert!(intersection.contains_str("both"));
        assert!(!intersection.contains_str("left"));
        assert!(!intersection.contains_str("right"));

        let difference = left.clone() ^ right.clone();
        assert!(!difference.contains_str("both"));

        let mut assigned = left.clone();
        assigned |= right.clone();
        assert_eq!(assigned, union);
        let mut assigned = left.clone();
        assigned &= right.clone();
        assert_eq!(assigned, intersection);
        let mut assigned = left;
        assigned ^= right;
        assert_eq!(assigned, difference);
    }

    #[test]
    fn incompatible_filters_do_not_combine() {
        let left = default_filter();
        let other_parameters = BloomParameters::new(100, 0.1, u64::MAX);
        let right = BloomFilter::from_parameters(&other_parameters);
        let mut combined = left.clone();
        combined |= right;
        assert_eq!(combined, left);
    }

    #[test]
    fn salt_generation_is_stable() {
        let parameters = BloomParameters::default();
        let mut first = BloomParameters::default();
        first.compute_optimal_parameters();
        let mut second = parameters;
        second.compute_optimal_parameters();
        let a = BloomFilter::from_parameters(&first);
        let b = BloomFilter::from_parameters(&second);
        assert_eq!(a.salt, b.salt);
        assert_eq!(a.bit_table, b.bit_table);

        let mut other_seed = first;
        other_seed.random_seed ^= 1;
        let c = BloomFilter::from_parameters(&other_seed);
        assert_ne!(a.salt, c.salt);

        // More than 128 hashes uses the deterministic LCG branch.
        let mut many = BloomParameters {
            maximum_number_of_hashes: 200,
            minimum_number_of_hashes: 200,
            ..BloomParameters::default()
        };
        many.compute_optimal_parameters();
        assert_eq!(many.optimal_parameters.number_of_hashes, 200);
        let filter = BloomFilter::from_parameters(&many);
        assert_eq!(filter.salt.len(), 200);
        assert_eq!(filter.salt[128..].len(), 72);
        let repeat = BloomFilter::from_parameters(&many);
        assert_eq!(filter.salt, repeat.salt);
    }

    #[test]
    fn effective_fpp_is_in_range() {
        let mut filter = default_filter();
        for i in 0..100 {
            filter.insert_str(&format!("item-{i}"));
        }
        let fpp = filter.effective_fpp();
        assert!(fpp > 0.0 && fpp < 1.0);
    }
}
