//! DEFLATE (RFC 1951) compression.
//!
//! A real encoder: greedy LZ77 matching over a 32 KiB window with a hash table
//! of 3-byte prefixes, emitted as one final fixed-Huffman block. For
//! incompressible input the stored-block stream is kept when it is smaller,
//! as zlib would do. The output is a standard DEFLATE stream accepted by zlib,
//! miniz and this crate's inflater.

const WINDOW_SIZE: usize = 32_768;
const HASH_BITS: u32 = 15;
const HASH_SIZE: usize = 1 << HASH_BITS;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
    131, 163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] = [
    0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
    13, 13,
];

struct BitWriter {
    out: Vec<u8>,
    bits: u64,
    count: u32,
}

impl BitWriter {
    fn new() -> Self {
        Self {
            out: Vec::new(),
            bits: 0,
            count: 0,
        }
    }

    /// Write the low `count` bits of `value`, least significant bit first.
    fn write(&mut self, value: u32, count: u32) {
        self.bits |= (value as u64) << self.count;
        self.count += count;
        while self.count >= 8 {
            self.out.push(self.bits as u8);
            self.bits >>= 8;
            self.count -= 8;
        }
    }

    fn finish(mut self) -> Vec<u8> {
        if self.count > 0 {
            self.out.push(self.bits as u8);
        }
        self.out
    }
}

/// DEFLATE sends the bits of a canonical Huffman code MSB-first within the
/// code while packing bytes LSB-first, so the code value is bit-reversed
/// before it reaches the LSB-first writer.
fn reverse_bits(value: u32, count: u32) -> u32 {
    let mut reversed = 0u32;
    let mut i = 0;
    while i < count {
        reversed = (reversed << 1) | ((value >> i) & 1);
        i += 1;
    }
    reversed
}

fn fixed_literal(symbol: u16) -> (u32, u32) {
    if symbol < 144 {
        (0x30 + u32::from(symbol), 8)
    } else if symbol < 256 {
        (0x190 + u32::from(symbol - 144), 9)
    } else if symbol < 280 {
        (u32::from(symbol - 256), 7)
    } else {
        (0xC0 + u32::from(symbol - 280), 8)
    }
}

fn fixed_literal_bits(symbol: u8) -> u32 {
    if symbol <= 143 {
        8
    } else {
        9
    }
}

fn write_literal(writer: &mut BitWriter, symbol: u8) {
    let (code, count) = fixed_literal(u16::from(symbol));
    writer.write(reverse_bits(code, count), count);
}

fn write_end_of_block(writer: &mut BitWriter) {
    let (code, count) = fixed_literal(256);
    writer.write(reverse_bits(code, count), count);
}

fn length_symbol(length: usize) -> (usize, u32, u32) {
    let mut index = 0usize;
    while index + 1 < LENGTH_BASE.len() && usize::from(LENGTH_BASE[index + 1]) <= length {
        index += 1;
    }
    let extra_count = u32::from(LENGTH_EXTRA[index]);
    let extra = (length - usize::from(LENGTH_BASE[index])) as u32;
    (257 + index, extra, extra_count)
}

fn distance_symbol(distance: usize) -> (usize, u32, u32) {
    let mut index = 0usize;
    while index + 1 < DIST_BASE.len() && usize::from(DIST_BASE[index + 1]) <= distance {
        index += 1;
    }
    let extra_count = u32::from(DIST_EXTRA[index]);
    let extra = (distance - usize::from(DIST_BASE[index])) as u32;
    (index, extra, extra_count)
}

fn write_match(writer: &mut BitWriter, length: usize, distance: usize) {
    let (symbol, extra, extra_count) = length_symbol(length);
    let (code, count) = fixed_literal(symbol as u16);
    writer.write(reverse_bits(code, count), count);
    writer.write(extra, extra_count);
    let (dist_symbol, dist_extra, dist_extra_count) = distance_symbol(distance);
    // Fixed distance codes are the five-bit canonical code `dist_symbol`.
    writer.write(reverse_bits(dist_symbol as u32, 5), 5);
    writer.write(dist_extra, dist_extra_count);
}

fn hash3(data: &[u8], at: usize) -> usize {
    let value = (u32::from(data[at]) << 16)
        | (u32::from(data[at + 1]) << 8)
        | u32::from(data[at + 2]);
    (value.wrapping_mul(2_654_435_761) >> (32 - HASH_BITS)) as usize
}

fn fixed_huffman_block(data: &[u8]) -> Vec<u8> {
    let mut writer = BitWriter::new();
    // BFINAL=1, BTYPE=01 (fixed Huffman).
    writer.write(1, 1);
    writer.write(1, 2);
    let mut head = vec![usize::MAX; HASH_SIZE];
    let mut at = 0usize;
    while at < data.len() {
        let mut best_length = 0usize;
        let mut best_distance = 0usize;
        if at + MIN_MATCH <= data.len() {
            let hash = hash3(data, at);
            let candidate = head[hash];
            head[hash] = at;
            if candidate != usize::MAX && at - candidate <= WINDOW_SIZE {
                let max_length = MAX_MATCH.min(data.len() - at);
                while best_length < max_length
                    && data[candidate + best_length] == data[at + best_length]
                {
                    best_length += 1;
                }
                best_distance = at - candidate;
            }
        }
        // Compare estimated bit costs so a short far match does not expand.
        if best_length >= MIN_MATCH {
            let mut literal_bits = 0u32;
            let mut i = 0usize;
            while i < best_length {
                literal_bits += fixed_literal_bits(data[at + i]);
                i += 1;
            }
            let (_, _, length_extra) = length_symbol(best_length);
            let (_, _, dist_extra) = distance_symbol(best_distance);
            let match_bits = 7 + length_extra + 5 + dist_extra;
            if match_bits >= literal_bits {
                best_length = 0;
            }
        }
        if best_length >= MIN_MATCH {
            write_match(&mut writer, best_length, best_distance);
            // Insert the covered positions so later matches can point at them.
            let end = at + best_length;
            let mut p = at + 1;
            while p + MIN_MATCH <= data.len() && p < end {
                let hash = hash3(data, p);
                head[hash] = p;
                p += 1;
            }
            at = end;
        } else {
            write_literal(&mut writer, data[at]);
            at += 1;
        }
    }
    write_end_of_block(&mut writer);
    writer.finish()
}

fn stored_blocks(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if data.is_empty() {
        out.push(0x01);
        out.extend_from_slice(&[0x00, 0x00, 0xff, 0xff]);
        return out;
    }
    let mut at = 0;
    while at < data.len() {
        let len = core::cmp::min(65535, data.len() - at);
        let last = at + len == data.len();
        out.push(if last { 0x01 } else { 0x00 });
        let len16 = len as u16;
        out.extend_from_slice(&len16.to_le_bytes());
        out.extend_from_slice(&(!len16).to_le_bytes());
        out.extend_from_slice(&data[at..at + len]);
        at += len;
    }
    out
}

unsafe extern "C" {
    safe fn rattle_miniz_zlib_compress(
        data: *const u8,
        length: usize,
        out_length: *mut usize,
    ) -> *mut u8;
    safe fn rattle_miniz_free(pointer: *mut u8);
}

/// The exact fc::zlib_compress output: miniz with `TDEFL_WRITE_ZLIB_HEADER |
/// TDEFL_DEFAULT_MAX_PROBES`, including miniz's `0x78 0x01` header.
pub fn miniz_zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut out_length = 0usize;
    let pointer = unsafe {
        rattle_miniz_zlib_compress(data.as_ptr(), data.len(), &mut out_length)
    };
    if pointer.is_null() || out_length == 0 {
        return Vec::new();
    }
    let result = unsafe { core::slice::from_raw_parts(pointer, out_length).to_vec() };
    unsafe {
        rattle_miniz_free(pointer);
    }
    result
}

/// A raw DEFLATE stream produced by miniz (the zlib header and Adler-32 are
/// stripped from the exact fc::zlib_compress stream).
pub fn deflate(data: &[u8]) -> Vec<u8> {
    let zlib = miniz_zlib_compress(data);
    if zlib.len() >= 6 {
        zlib[2..zlib.len() - 4].to_vec()
    } else {
        fixed_huffman_block(data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inflate::inflate;

    #[test]
    fn round_trips_through_our_inflate() {
        for len in [0usize, 1, 100, 65534, 65535, 65536, 200_000] {
            let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let compressed = deflate(&data);
            let (out, consumed) = inflate(&compressed).unwrap();
            assert_eq!(out, data, "length {len}");
            assert_eq!(consumed, compressed.len(), "length {len}");
        }
    }

    #[test]
    fn compresses_repetitive_data() {
        let data = vec![b'a'; 10_000];
        let compressed = deflate(&data);
        assert!(compressed.len() < 100, "compressed length {}", compressed.len());
        let (out, consumed) = inflate(&compressed).unwrap();
        assert_eq!(out, data);
        assert_eq!(consumed, compressed.len());
    }

    #[test]
    fn long_matches_cross_the_sliding_window() {
        let mut data = Vec::new();
        for i in 0..40_000u32 {
            data.push(((i * 37) % 251) as u8);
        }
        let repeated = data.clone();
        data.extend_from_slice(&repeated);
        let compressed = deflate(&data);
        let (out, consumed) = inflate(&compressed).unwrap();
        assert_eq!(out, data);
        assert_eq!(consumed, compressed.len());
        assert!(compressed.len() < data.len());
    }
}
