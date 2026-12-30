//! DEFLATE (RFC 1951) decompression.
//!
//! The decoder follows the classic `puff.c` structure: canonical Huffman
//! codes built from code lengths, a least-significant-bit-first bit reader,
//! and the three block types (stored, fixed, dynamic).

/// A malformed or truncated DEFLATE stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InflateError {
    UnexpectedEnd,
    InvalidBlockType,
    InvalidStoredLength,
    InvalidCode,
    InvalidLength,
    InvalidDistance,
    DistanceTooFar,
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit: u32,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self {
            data,
            pos: 0,
            bit: 0,
        }
    }

    fn bit(&mut self) -> Option<u32> {
        if self.pos >= self.data.len() {
            return None;
        }
        let value = ((self.data[self.pos] >> self.bit) & 1) as u32;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.pos += 1;
        }
        Some(value)
    }

    fn bits(&mut self, count: u32) -> Option<u32> {
        let mut value = 0u32;
        let mut i = 0;
        while i < count {
            value |= self.bit()? << i;
            i += 1;
        }
        Some(value)
    }

    fn align_to_byte(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.pos += 1;
        }
    }

    /// Bytes consumed so far, rounding up a partial byte.
    fn consumed(&self) -> usize {
        if self.bit > 0 {
            self.pos + 1
        } else {
            self.pos
        }
    }
}

struct Huffman {
    counts: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn from_lengths(lengths: &[u8]) -> Option<Self> {
        let mut counts = [0u16; 16];
        for &length in lengths {
            if length as usize >= 16 {
                return None;
            }
            counts[length as usize] += 1;
        }
        if counts[0] as usize == lengths.len() {
            // No codes at all; only valid for an unused distance tree.
            return Some(Self {
                counts,
                symbols: Vec::new(),
            });
        }
        let mut left = 1i32;
        let mut len = 1;
        while len < 16 {
            left <<= 1;
            left -= counts[len] as i32;
            if left < 0 {
                return None; // over-subscribed
            }
            len += 1;
        }
        let mut offsets = [0u16; 16];
        len = 1;
        while len < 15 {
            offsets[len + 1] = offsets[len] + counts[len];
            len += 1;
        }
        let mut symbols = vec![0u16; lengths.len()];
        let mut symbol = 0;
        while symbol < lengths.len() {
            let length = lengths[symbol];
            if length != 0 {
                symbols[offsets[length as usize] as usize] = symbol as u16;
                offsets[length as usize] += 1;
            }
            symbol += 1;
        }
        Some(Self { counts, symbols })
    }

    fn decode(&self, reader: &mut BitReader) -> Option<u16> {
        let mut code = 0i32;
        let mut first = 0i32;
        let mut index = 0i32;
        let mut len = 1;
        while len < 16 {
            code |= reader.bit()? as i32;
            let count = self.counts[len] as i32;
            if code - first < count {
                return Some(self.symbols[(index + code - first) as usize]);
            }
            index += count;
            first = (first + count) << 1;
            code <<= 1;
            len += 1;
        }
        None
    }
}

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

fn fixed_trees() -> (Huffman, Huffman) {
    let mut lit_lengths = [0u8; 288];
    let mut i = 0;
    while i < 144 {
        lit_lengths[i] = 8;
        i += 1;
    }
    while i < 256 {
        lit_lengths[i] = 9;
        i += 1;
    }
    while i < 280 {
        lit_lengths[i] = 7;
        i += 1;
    }
    while i < 288 {
        lit_lengths[i] = 8;
        i += 1;
    }
    let dist_lengths = [5u8; 32];
    (
        Huffman::from_lengths(&lit_lengths).expect("fixed literal tree is complete"),
        Huffman::from_lengths(&dist_lengths).expect("fixed distance tree is complete"),
    )
}

fn dynamic_trees(reader: &mut BitReader) -> Result<(Huffman, Huffman), InflateError> {
    let hlit = reader.bits(5).ok_or(InflateError::UnexpectedEnd)? as usize + 257;
    let hdist = reader.bits(5).ok_or(InflateError::UnexpectedEnd)? as usize + 1;
    let hclen = reader.bits(4).ok_or(InflateError::UnexpectedEnd)? as usize + 4;
    const ORDER: [usize; 19] = [
        16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15,
    ];
    let mut code_lengths = [0u8; 19];
    let mut i = 0;
    while i < hclen {
        code_lengths[ORDER[i]] = reader.bits(3).ok_or(InflateError::UnexpectedEnd)? as u8;
        i += 1;
    }
    let code_tree = Huffman::from_lengths(&code_lengths).ok_or(InflateError::InvalidCode)?;
    let mut lengths = vec![0u8; hlit + hdist];
    i = 0;
    while i < lengths.len() {
        let symbol = code_tree.decode(reader).ok_or(InflateError::InvalidCode)?;
        match symbol {
            0..=15 => {
                lengths[i] = symbol as u8;
                i += 1;
            }
            16 => {
                if i == 0 {
                    return Err(InflateError::InvalidCode);
                }
                let previous = lengths[i - 1];
                let repeat = reader.bits(2).ok_or(InflateError::UnexpectedEnd)? as usize + 3;
                let mut n = 0;
                while n < repeat {
                    if i >= lengths.len() {
                        return Err(InflateError::InvalidCode);
                    }
                    lengths[i] = previous;
                    i += 1;
                    n += 1;
                }
            }
            17 => {
                let repeat = reader.bits(3).ok_or(InflateError::UnexpectedEnd)? as usize + 3;
                let mut n = 0;
                while n < repeat {
                    if i >= lengths.len() {
                        return Err(InflateError::InvalidCode);
                    }
                    lengths[i] = 0;
                    i += 1;
                    n += 1;
                }
            }
            18 => {
                let repeat = reader.bits(7).ok_or(InflateError::UnexpectedEnd)? as usize + 11;
                let mut n = 0;
                while n < repeat {
                    if i >= lengths.len() {
                        return Err(InflateError::InvalidCode);
                    }
                    lengths[i] = 0;
                    i += 1;
                    n += 1;
                }
            }
            _ => return Err(InflateError::InvalidCode),
        }
    }
    let lit = Huffman::from_lengths(&lengths[..hlit]).ok_or(InflateError::InvalidCode)?;
    let dist = Huffman::from_lengths(&lengths[hlit..]).ok_or(InflateError::InvalidCode)?;
    Ok((lit, dist))
}

fn decode_block(
    reader: &mut BitReader,
    out: &mut Vec<u8>,
    lit: &Huffman,
    dist: &Huffman,
) -> Result<(), InflateError> {
    loop {
        let symbol = lit.decode(reader).ok_or(InflateError::InvalidCode)?;
        if symbol < 256 {
            out.push(symbol as u8);
        } else if symbol == 256 {
            return Ok(());
        } else {
            let index = symbol as usize - 257;
            if index >= LENGTH_BASE.len() {
                return Err(InflateError::InvalidLength);
            }
            let length = LENGTH_BASE[index] as usize
                + reader
                    .bits(LENGTH_EXTRA[index] as u32)
                    .ok_or(InflateError::UnexpectedEnd)? as usize;
            let dist_symbol = dist.decode(reader).ok_or(InflateError::InvalidDistance)? as usize;
            if dist_symbol >= DIST_BASE.len() {
                return Err(InflateError::InvalidDistance);
            }
            let distance = DIST_BASE[dist_symbol] as usize
                + reader
                    .bits(DIST_EXTRA[dist_symbol] as u32)
                    .ok_or(InflateError::UnexpectedEnd)? as usize;
            if distance > out.len() {
                return Err(InflateError::DistanceTooFar);
            }
            let start = out.len() - distance;
            let mut i = 0;
            while i < length {
                let byte = out[start + i];
                out.push(byte);
                i += 1;
            }
        }
    }
}

/// Decompress a raw DEFLATE stream, returning the output and the number of
/// input bytes consumed.
pub fn inflate(data: &[u8]) -> Result<(Vec<u8>, usize), InflateError> {
    let mut reader = BitReader::new(data);
    let mut out = Vec::new();
    loop {
        let last = reader.bits(1).ok_or(InflateError::UnexpectedEnd)?;
        let kind = reader.bits(2).ok_or(InflateError::UnexpectedEnd)?;
        match kind {
            0 => {
                reader.align_to_byte();
                if reader.pos + 4 > data.len() {
                    return Err(InflateError::UnexpectedEnd);
                }
                let len = data[reader.pos] as u16 | ((data[reader.pos + 1] as u16) << 8);
                let nlen = data[reader.pos + 2] as u16 | ((data[reader.pos + 3] as u16) << 8);
                reader.pos += 4;
                if len != !nlen {
                    return Err(InflateError::InvalidStoredLength);
                }
                let len = len as usize;
                if reader.pos + len > data.len() {
                    return Err(InflateError::UnexpectedEnd);
                }
                out.extend_from_slice(&data[reader.pos..reader.pos + len]);
                reader.pos += len;
            }
            1 => {
                let (lit, dist) = fixed_trees();
                decode_block(&mut reader, &mut out, &lit, &dist)?;
            }
            2 => {
                let (lit, dist) = dynamic_trees(&mut reader)?;
                decode_block(&mut reader, &mut out, &lit, &dist)?;
            }
            _ => return Err(InflateError::InvalidBlockType),
        }
        if last == 1 {
            break;
        }
    }
    Ok((out, reader.consumed()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal stored-block stream: one final block holding `data`.
    fn stored(data: &[u8]) -> Vec<u8> {
        let mut out = vec![0x01];
        let len = data.len() as u16;
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&(!len).to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn stored_block() {
        let data = b"hello stored block";
        let (out, consumed) = inflate(&stored(data)).unwrap();
        assert_eq!(out, data);
        assert_eq!(consumed, stored(data).len());
    }

    #[test]
    fn fixed_block() {
        // zlib.compress(b"hello hello hello")[2..] at level 1: fixed Huffman.
        let input = [
            0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57, 0xc8, 0x40, 0x90, 0x00, 0x3a, 0x2e, 0x06, 0x7d,
        ];
        let (out, _) = inflate(&input).unwrap();
        assert_eq!(out, b"hello hello hello");
    }

    #[test]
    fn dynamic_block() {
        // The first block of zlib.compress(lorem * 20, 9)[2..].
        let input = [
            0xed, 0xcb, 0xd1, 0x0d, 0xc0, 0x20, 0x08, 0x05, 0xc0, 0x55, 0xde, 0x00, 0x4d, 0x27,
            0x71, 0x09, 0x83, 0xc4, 0x90, 0x88, 0x18, 0xc0, 0xfd, 0x3b, 0x43, 0xff, 0xb9, 0xff,
            0x6b, 0xe6, 0xac, 0x90, 0x13, 0x57, 0x31, 0x6c, 0x99, 0x23, 0x24, 0xd1, 0x95, 0xf3,
            0x01, 0xd9, 0x0e, 0xa6, 0xe4, 0xbc, 0x8e, 0x3e, 0xe4, 0x48, 0x90, 0xec, 0x09, 0x5e,
            0x92, 0x2f, 0x5a, 0xc5, 0x8a, 0x15, 0x2b, 0xfe, 0x8f, 0x1f, 0x87, 0x78, 0xa5, 0xc8,
        ];
        let (out, _) = inflate(&input).unwrap();
        let mut expected = Vec::new();
        for _ in 0..20 {
            for &byte in b"Lorem ipsum dolor sit amet, consectetur adipiscing elit. " {
                expected.push(byte);
            }
        }
        assert_eq!(out, expected);
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(inflate(&[]), Err(InflateError::UnexpectedEnd));
        assert_eq!(inflate(&[0x07]), Err(InflateError::InvalidBlockType));
        assert_eq!(inflate(&[0x01, 0x01, 0x00]), Err(InflateError::UnexpectedEnd));
        assert_eq!(
            inflate(&[0x01, 0x01, 0x00, 0x00, 0x00]),
            Err(InflateError::InvalidStoredLength)
        );
    }
}
