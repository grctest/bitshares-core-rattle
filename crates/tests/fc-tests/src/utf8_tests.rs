//! Port of `libraries/fc/tests/utf8_test.cpp`.
//!
//! Boost suite `fc`, case `utf8_test`: encoding every BMP code point (except
//! surrogates) and some outside it, then decoding it back, and the validity
//! and error messages of a set of byte strings.
//!
//! The C++ works on `std::wstring`; the port uses `Vec<u32>` code points,
//! which is what `fc::encodeUtf8`/`fc::decodeUtf8` take in [`fc_base::utf8`].

use fc_base::utf8::{decode_utf8, encode_utf8, is_utf8};

// The C++ byte strings, one escape per byte.
const TEST_INVALID_1: &[u8] = b"\xfd\xb9\xb1\xa1\x81\x89\x01";
const TEST_INVALID_2: &[u8] = b"\xf9\xb1\xa1\x81\x89\x01";
const TEST_VALID_1: &[u8] = b"\xf1\xa1\x81\x89\x01";
const TEST_VALID_2: &[u8] = b"\xf1\xa1\x81\x89";
const TEST_INVALID_3: &[u8] = b"\xf1\xa1\x81";
const TEST_INVALID_4: &[u8] = b"\xf1\xa1\x81\x01";
const TEST_INVALID_5: &[u8] = b"\xf1\xa1";
const TEST_INVALID_6: &[u8] = b"\xf1\xa1\x01";
const TEST_INVALID_7: &[u8] = b"\xf1";
const TEST_INVALID_8: &[u8] = b"\xf1\x01";
const TEST_INVALID_9: &[u8] = b"\xed\xa4\x80";
const TEST_INVALID_10: &[u8] = b"\xed\xa4\x80\x01";
const TEST_INVALID_11: &[u8] = b"\xe0\x8c\x80";
const TEST_INVALID_12: &[u8] = b"\xe0\x8c\x80\x01";

#[test]
fn utf8_test() {
    // std::wstring test(L"\0\001\002"), then every code point from 0xffff
    // down to 0xe000, from 0xd7ff down to 3, and (c << 16) | 0xffff for c in
    // 1..16.
    let mut test: Vec<u32> = vec![0, 1, 2];
    test.reserve(65536);
    let mut c: u32 = 0xffff;
    while c >= 0xe000 {
        test.push(c);
        c -= 1;
    }
    let mut c: u32 = 0xd7ff;
    while c > 2 {
        test.push(c);
        c -= 1;
    }
    let mut c: u32 = 1;
    while c < 16 {
        test.push((c << 16) | 0xffff);
        c += 1;
    }

    let mut storage: Vec<u8> = Vec::new();
    storage.reserve(257 * 1024);
    encode_utf8(&test, &mut storage).expect("every code point is valid");
    assert!(is_utf8(&storage));

    let mut decoded: Vec<u32> = Vec::new();
    decoded.reserve(65536);
    decode_utf8(&storage, &mut decoded).expect("the encoded text decodes");
    assert_eq!(test, decoded);

    assert!(is_utf8(TEST_VALID_1));
    assert!(is_utf8(TEST_VALID_2));
    assert!(!is_utf8(TEST_INVALID_1));
    assert!(!is_utf8(TEST_INVALID_2));
    assert!(!is_utf8(TEST_INVALID_3));
    assert!(!is_utf8(TEST_INVALID_4));
    assert!(!is_utf8(TEST_INVALID_5));
    assert!(!is_utf8(TEST_INVALID_6));
    assert!(!is_utf8(TEST_INVALID_7));
    assert!(!is_utf8(TEST_INVALID_8));
    assert!(!is_utf8(TEST_INVALID_9));
    assert!(!is_utf8(TEST_INVALID_10));
    assert!(!is_utf8(TEST_INVALID_11));
    assert!(!is_utf8(TEST_INVALID_12));

    decoded.clear();
    let error = decode_utf8(TEST_INVALID_1, &mut decoded)
        .expect_err("invalid utf8 must be rejected");
    assert!(error.to_string().starts_with("Invalid UTF-8"));

    let error = decode_utf8(TEST_INVALID_9, &mut decoded)
        .expect_err("a surrogate must be rejected");
    assert!(error.to_string().starts_with("Invalid code point"));

    let error = decode_utf8(TEST_INVALID_11, &mut decoded)
        .expect_err("an overlong sequence must be rejected");
    assert!(error.to_string().starts_with("Invalid UTF-8"));
}
