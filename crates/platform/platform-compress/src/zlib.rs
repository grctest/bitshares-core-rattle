//! The zlib wrapper (RFC 1950): header, DEFLATE payload and Adler-32.

pub use crate::adler32::adler32;
pub use crate::deflate::deflate;
pub use crate::inflate::{inflate, InflateError};

/// A malformed zlib stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZlibError {
    Header,
    DictionaryUnsupported,
    Inflate(InflateError),
    Checksum,
}

/// Decompress a zlib stream and verify its Adler-32.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>, ZlibError> {
    if data.len() < 2 {
        return Err(ZlibError::Header);
    }
    let cmf = data[0];
    let flg = data[1];
    if cmf & 0x0f != 8 || ((cmf as u16) << 8 | flg as u16) % 31 != 0 {
        return Err(ZlibError::Header);
    }
    if flg & 0x20 != 0 {
        return Err(ZlibError::DictionaryUnsupported);
    }
    let (out, consumed) = inflate(&data[2..]).map_err(ZlibError::Inflate)?;
    let at = 2 + consumed;
    if at + 4 > data.len() {
        return Err(ZlibError::Checksum);
    }
    let expected = ((data[at] as u32) << 24)
        | ((data[at + 1] as u32) << 16)
        | ((data[at + 2] as u32) << 8)
        | (data[at + 3] as u32);
    if adler32(&out) != expected {
        return Err(ZlibError::Checksum);
    }
    Ok(out)
}

/// Compress to a zlib stream using the bundled miniz encoder (the exact
/// stream `fc::zlib_compress` returns, including the `0x78 0x01` header).
pub fn compress(data: &[u8]) -> Vec<u8> {
    crate::deflate::miniz_zlib_compress(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> Vec<u8> {
        let bytes = text.as_bytes();
        let mut out = Vec::new();
        let mut i = 0;
        while i + 1 < bytes.len() {
            let hi = (bytes[i] as char).to_digit(16).unwrap() as u8;
            let lo = (bytes[i + 1] as char).to_digit(16).unwrap() as u8;
            out.push((hi << 4) | lo);
            i += 2;
        }
        out
    }

    fn repeat(text: &[u8], times: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..times {
            for &byte in text {
                out.push(byte);
            }
        }
        out
    }

    #[test]
    fn matches_the_cpp_miniz_compress_vector() {
        let data = br#"{"version":"1.1","host":"fc","short_message":"hello 1","timestamp":1234.5,"level":6}"#;
        let expected = "7801158a490a80300c00bf22399742dd0efd8c1489b6901a69422fe2df8db799611ee8d8a4f00511820fe020b3a8c9b11b4be6a65b459174a2c58c443cfc9716ab9aea0d318cd3ec1707841d09e2fa7e65591a30";
        let encoded = compress(data);
        let mut hex = String::new();
        for byte in &encoded {
            hex.push_str(&format!("{byte:02x}"));
        }
        assert_eq!(hex, expected);
    }

    #[test]
    fn reads_zlib_level1() {
        assert_eq!(decompress(&unhex("7801030000000001")).unwrap(), b"");
        assert_eq!(
            decompress(&unhex("7801cb48cdc9c957c84090003a2e067d")).unwrap(),
            b"hello hello hello"
        );
    }

    #[test]
    fn reads_zlib_level6_and_9() {
        assert_eq!(
            decompress(&unhex("789ccb48cdc9c957c84090003a2e067d")).unwrap(),
            b"hello hello hello"
        );
        let lorem = repeat(b"Lorem ipsum dolor sit amet, consectetur adipiscing elit. ", 20);
        let level9 = unhex(concat!(
            "78daedcbd10dc0200805c055de004d27710983c4908818c0fd3b43ffb9ff6be6ac90135731",
            "6c992324d195f301d90ea6e4bc8e3ee44890ec095e922f5ac58a152bfe8f1f8778a5c8"
        ));
        assert_eq!(decompress(&level9).unwrap(), lorem);
    }

    #[test]
    fn reads_dynamic_block_of_binary_data() {
        let mut data = Vec::new();
        for _ in 0..4 {
            for byte in 0..=255u8 {
                data.push(byte);
            }
        }
        let stream = unhex(concat!(
            "78da6360646266616563e7e0e4e2e6e1e5e31710141216111513979094929691959357505452",
            "56515553d7d0d4d2d6d1d5d33730343236313533b7b0b4b2b6b1b5b37770747276717573f7f0",
            "f4f2f6f1f5f30f080c0a0e090d0b8f888c8a8e898d8b4f484c4a4e494d4bcfc8cccacec9cdcb",
            "2f282c2a2e292d2bafa8acaaaea9adab6f686c6a6e696d6befe8eceaeee9edeb9f3071d2e429",
            "53a74d9f3173d6ec3973e7cd5fb070d1e2254b972d5fb172d5ea356bd7addfb071d3e62d5bb7",
            "6ddfb173d7ee3d7bf7ed3f70f0d0e123478f1d3f71f2d4e93367cf9dbf70f1d2e52b57af5dbf",
            "71f3d6ed3b77efdd7ff0f0d1e3274f9f3d7ff1f2d5eb376fdfbdfff0f1d3e72f5fbf7dfff1f3",
            "d7ef3f7ffffd6718f5ff68fc8fe0f40f00e4c9fe10"
        ));
        assert_eq!(decompress(&stream).unwrap(), data);
    }

    #[test]
    fn rejects_bad_header_and_checksum() {
        assert_eq!(decompress(&[]), Err(ZlibError::Header));
        assert_eq!(decompress(&[0x78, 0x9d]), Err(ZlibError::Header));
        let mut stream = unhex("789ccb48cdc9c957c84090003a2e067d");
        let last = stream.len() - 1;
        stream[last] ^= 0xff;
        assert_eq!(decompress(&stream), Err(ZlibError::Checksum));
        let truncated = &stream[..stream.len() - 2];
        assert!(decompress(truncated).is_err());
    }

    #[test]
    fn our_streams_round_trip() {
        for len in [0usize, 1, 31, 4096, 70000] {
            let data: Vec<u8> = (0..len).map(|i| (i % 253) as u8).collect();
            assert_eq!(decompress(&compress(&data)).unwrap(), data);
        }
    }
}
