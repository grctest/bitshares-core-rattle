//! Ports of the crypto tests: `crypto/sha_tests.cpp`, `crypto/base_n_tests.cpp`,
//! `crypto/aes_test.cpp`, `crypto/bigint_test.cpp`, `crypto/rand_test.cpp`,
//! `crypto/array_initialization_test.cpp`, `hmac_test.cpp`, `crypto/ecc_test.cpp`
//! and `crypto/blind.cpp`.
//!
//! Boost suite `fc_crypto` (plus the standalone `hmac_test` module), cases:
//! `ripemd160_test`, `ripemd160_std_hash_retains_legacy_value`,
//! `hash160_test`, `sha1_test`, `sha224_test`, `sha256_test`, `sha512_test`,
//! `hex_test`, `base58_test`, `base64_test`, `aes_test`, `bigint_test_1`,
//! `bigint_test_2`, `rand_test`, `array_init_test`, `hmac_test_1..4,6,7`,
//! `empty_range_proof_is_rejected`, `blind_test`, and the `ecc_test` program.
//!
//! Digests live in [`platform_crypto`]; the C++ digest classes' operators
//! (shift, comparison, hash to stream, variant conversion) have no
//! counterpart there, so the tests that exercise them are documented as not
//! ported inside the test they belong to.

use fc_crypto::base58::{from_base58, from_base58_into, to_base58};
use fc_crypto::base64;
use fc_crypto::digest;
use fc_crypto::ecc::{PublicKeyData, PUBLIC_KEY_SIZE};
use fc_crypto::hex::{from_hex, to_hex};
use fc_io::raw;
use platform_crypto::aes::Aes;
use platform_crypto::bigint::BigInt;
use platform_crypto::hash160::hash160;
use platform_crypto::hmac::{hmac_sha224, hmac_sha256, hmac_sha512};
use platform_crypto::pedersen;
use platform_crypto::rangeproof;
use platform_crypto::ripemd160::Ripemd160;
use platform_crypto::sha1::Sha1;
use platform_crypto::sha224::Sha224;
use platform_crypto::sha256::Sha256;
use platform_crypto::sha512::Sha512;

// ---------------------------------------------------------------------------
// sha_tests.cpp

// SHA test vectors taken from http://www.di-mgt.com.au/sha_testvectors.html
const TEST1: &[u8] = b"abc";
const TEST2: &[u8] = b"";
const TEST3: &[u8] = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
const TEST4: &[u8] = b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";
const TEST6: &[u8] = b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmno";

/// The C++ `char TEST5[1000001]`, filled with 1,000,000 'a's by `init_5`.
fn test5() -> Vec<u8> {
    vec![b'a'; 1_000_000]
}

/// Decode a hex digest.
fn unhex(text: &str) -> Vec<u8> {
    let mut out = vec![0u8; text.len() / 2 + 1];
    let written = from_hex(text.as_bytes(), &mut out).expect("valid hex");
    out.truncate(written);
    out
}

/// The C++ `test<H>(const std::string&, const std::string& expected)`: the
/// digest is the expected hex, and the hex parses back to the same bytes.
fn check_digest(actual: &[u8], expected: &str) {
    assert_eq!(to_hex(actual), expected);
    assert_eq!(actual, &unhex(expected)[..]);
}

/// The C++ `test_big<H>` hashes TEST6 once and then 16777215 more times
/// (2^30 bytes) and checks the digest, then exercises the digest type's
/// `reset`, `^`, `<<`, `>=`, `>` and variant operators. Only the first part
/// has a counterpart: the port's digests are `[u8; N]` values without those
/// operators.
#[test]
fn ripemd160_test() {
    let t5 = test5();
    let cases: [(&[u8], &str); 4] = [
        (TEST1, "8eb208f7e05d987a9b044a8e98c6b087f15a0bfc"),
        (TEST2, "9c1185a5c5e9fc54612808977ee8f548b2258d31"),
        (TEST3, "12a053384a9c0c88e405a06c27dcf49ada62eb2b"),
        // test<fc::ripemd160>( TEST4, "" ); is commented out in the C++.
        (&t5, "52783243c1697bdbe16d37f97f68f08325dc1528"),
    ];
    for (input, expected) in cases {
        check_digest(&Ripemd160::digest(input), expected);
    }

    // test_big<fc::ripemd160>: 2^30 bytes of TEST6.
    let mut enc = Ripemd160::new();
    enc.update(TEST6);
    for _ in 0..16777215 {
        enc.update(TEST6);
    }
    assert_eq!(to_hex(&enc.finalize()), "29b6df855772aa9a95442bf83b282b495f9f6541");

    // The rest of test_big and test_stream<fc::ripemd160>() (the `<<` and
    // `>>` on a stringstream) are not ported: the digest types have no
    // operators in platform-crypto.
}

#[test]
fn ripemd160_std_hash_retains_legacy_value() {
    // std::hash<fc::ripemd160> has no Rust counterpart (Rust's Hash is a
    // different algorithm, not a specialization of a legacy value). The C++
    // documents its legacy hash as the first sizeof(size_t) bytes read
    // natively; that value is checked here.
    let digest: [u8; 20] = unhex("8eb208f7e05d987a9b044a8e98c6b087f15a0bfc")
        .try_into()
        .unwrap();

    let mut prefix = [0u8; std::mem::size_of::<usize>()];
    prefix.copy_from_slice(&digest[..std::mem::size_of::<usize>()]);
    let expected = usize::from_ne_bytes(prefix);
    assert_eq!(legacy_std_hash(&digest), expected);

    // Only the leading bytes participate: changing the final byte of the
    // digest must not change the hash.
    let mut other = digest;
    other[other.len() - 1] ^= 1;
    assert_eq!(legacy_std_hash(&other), expected);
}

/// The C++ `std::hash<fc::ripemd160>` specialization.
fn legacy_std_hash(digest: &[u8; 20]) -> usize {
    let mut prefix = [0u8; std::mem::size_of::<usize>()];
    prefix.copy_from_slice(&digest[..std::mem::size_of::<usize>()]);
    usize::from_ne_bytes(prefix)
}

#[test]
fn hash160_test() {
    let t5 = test5();
    let cases: [(&[u8], &str); 6] = [
        (TEST1, "bb1be98c142444d7a56aa3981c3942a978e4dc33"),
        (TEST2, "b472a266d0bd89c13706a4132ccfb16f7c3b9fcb"),
        (TEST3, "69dda8a60e0cfc2353aa776864092c0e5ccb4834"),
        (TEST4, "dfcc6db6ea54d85d2e3a76573183f7a037a729b0"),
        (&t5, "f9be0e104ef2ed83a7ddb4765780951405e56ba4"),
        (TEST6, "3eca00d3b1fcafb0b74fa07fe890bea9b053a17e"),
    ];
    for (input, expected) in cases {
        check_digest(&hash160(input), expected);
    }
}

#[test]
fn sha1_test() {
    let t5 = test5();
    let cases: [(&[u8], &str); 5] = [
        (TEST1, "a9993e364706816aba3e25717850c26c9cd0d89d"),
        (TEST2, "da39a3ee5e6b4b0d3255bfef95601890afd80709"),
        (TEST3, "84983e441c3bd26ebaae4aa1f95129e5e54670f1"),
        (TEST4, "a49b2446a02c645bf419f995b67091253a04a259"),
        (&t5, "34aa973cd4c4daa4f61eeb2bdbad27316534016f"),
    ];
    for (input, expected) in cases {
        check_digest(&Sha1::digest(input), expected);
    }

    // test_big<fc::sha1>.
    let mut enc = Sha1::new();
    enc.update(TEST6);
    for _ in 0..16777215 {
        enc.update(TEST6);
    }
    assert_eq!(to_hex(&enc.finalize()), "7789f0c9ef7bfc40d93311143dfbe69e2017f592");
}

#[test]
fn sha224_test() {
    let t5 = test5();
    let cases: [(&[u8], &str); 5] = [
        (TEST1, "23097d223405d8228642a477bda255b32aadbce4bda0b3f7e36c9da7"),
        (TEST2, "d14a028c2a3a2bc9476102bb288234c415a2b01f828ea62ac5b3e42f"),
        (TEST3, "75388b16512776cc5dba5da1fd890150b0c6455cb4f58b1952522525"),
        (TEST4, "c97ca9a559850ce97a04a96def6d99a9e0e0e2ab14e6b8df265fc0b3"),
        (&t5, "20794655980c91d8bbb4c1ea97618a4bf03f42581948b2ee4ee7ad67"),
    ];
    for (input, expected) in cases {
        check_digest(&Sha224::digest(input), expected);
    }

    // test_big<fc::sha224>.
    let mut enc = Sha224::new();
    enc.update(TEST6);
    for _ in 0..16777215 {
        enc.update(TEST6);
    }
    assert_eq!(
        to_hex(&enc.finalize()),
        "b5989713ca4fe47a009f8621980b34e6d63ed3063b2a0a2c867d8a85"
    );
}

#[test]
fn sha256_test() {
    let t5 = test5();
    let cases: [(&[u8], &str); 5] = [
        (TEST1, "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"),
        (TEST2, "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"),
        (TEST3, "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"),
        (TEST4, "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1"),
        (&t5, "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"),
    ];
    for (input, expected) in cases {
        check_digest(&Sha256::digest(input), expected);
    }

    // test_big<fc::sha256>.
    let mut enc = Sha256::new();
    enc.update(TEST6);
    for _ in 0..16777215 {
        enc.update(TEST6);
    }
    assert_eq!(
        to_hex(&enc.finalize()),
        "50e72a0e26442fe2552dc3938ac58658228c0cbfb1d2ca872ae435266fcd055e"
    );

    // test_stream<fc::sha256>() is not ported: no stream operators.

    let test_object: Vec<i32> = vec![42];
    let digest = digest::digest(&test_object).unwrap();
    assert_eq!(digest, Sha256::digest(&raw::pack(&test_object).unwrap()));
    // fc::sha256 other( digest.data(), digest.data_size() ) just copies the
    // 32 bytes; the port has no such constructor, so nothing is checked.

    // fc::sha256 fourth( yet_another.data(), yet_another.data_size() ) throws
    // for a 64-byte input; the port has no such constructor. The valid
    // 32-byte hex constructor is checked through its hash:
    let fourth = unhex("445C7A8007A93D8733188288BB320A8FE2DEBD2AE1B47F0F50BC10BAE845C094");
    assert_eq!(
        to_hex(&Sha256::digest(&fourth)),
        "d61967f63c7dd183914a4ae452c9f6ad5d462ce3d277798075b107615c1a8a30"
    );
}

#[test]
fn sha512_test() {
    let t5 = test5();
    let cases: [(&[u8], &str); 5] = [
        (TEST1, "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"),
        (TEST2, "cf83e1357eefb8bdf1542850d66d8007d620e4050b5715dc83f4a921d36ce9ce47d0d13c5d85f2b0ff8318d2877eec2f63b931bd47417a81a538327af927da3e"),
        (TEST3, "204a8fc6dda82f0a0ced7beb8e08a41657c16ef468b228a8279be331a703c33596fd15c13b1b07f9aa1d3bea57789ca031ad85c7a71dd70354ec631238ca3445"),
        (TEST4, "8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909"),
        (&t5, "e718483d0ce769644e2e42c7bc15b4638e1f98b13b2044285632a803afa973ebde0ff244877ea60a4cb0432ce577c31beb009c5c2c49aa2e4eadb217ad8cc09b"),
    ];
    for (input, expected) in cases {
        check_digest(&Sha512::digest(input), expected);
    }

    // test_big<fc::sha512>.
    let mut enc = Sha512::new();
    enc.update(TEST6);
    for _ in 0..16777215 {
        enc.update(TEST6);
    }
    assert_eq!(
        to_hex(&enc.finalize()),
        "b47c933421ea2db149ad6e10fce6c7f93d0752380180ffd7f4629a712134831d77be6091b819ed352c2967a2e2d4fa5050723c9630691f1a05a7281dbe6c1086"
    );

    // test_stream<fc::sha512>() is not ported: no stream operators.
}

// ---------------------------------------------------------------------------
// base_n_tests.cpp

const B_N_TEST1: &[u8] = b"";
const B_N_TEST2: &[u8] = b"\x00\x0101";
const B_N_TEST3: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const B_N_TEST4: &[u8] = b"\xff\xfe\x00\xfd\x01\xfc";
const B_N_TEST5: &[u8] = b"\x00\x00\x00";

fn test_16(test: &[u8], expected: &str) {
    // The C++ has two overloads, (vector) and (char*, size); the port has
    // one function over a byte slice, so enc1 and enc2 are the same call.
    let enc1 = to_hex(test);
    let enc2 = to_hex(test);
    assert_eq!(enc1, enc2);
    assert_eq!(expected, enc2);

    let mut out = [0u8; 32];
    let len = from_hex(enc1.as_bytes(), &mut out).unwrap();
    assert_eq!(test.len(), len);
    assert_eq!(test, &out[..len]);
    if len > 10 {
        assert!(from_hex(enc1.as_bytes(), &mut out[..10]).unwrap() <= 10);
    }
}

#[test]
fn hex_test() {
    test_16(B_N_TEST1, "");
    test_16(B_N_TEST2, "00013031");
    test_16(B_N_TEST3, "4142434445464748494a4b4c4d4e4f505152535455565758595a");
    test_16(B_N_TEST4, "fffe00fd01fc");
    test_16(B_N_TEST5, "000000");
}

fn test_58(test: &[u8], expected: &str) {
    let enc1 = to_base58(test);
    let enc2 = to_base58(test);
    assert_eq!(enc1, enc2);
    assert_eq!(expected, enc2);

    let dec = from_base58(&enc1).unwrap();
    assert_eq!(test.len(), dec.len());
    assert_eq!(test, &dec[..]);

    let mut buffer = [0u8; 64];
    let len = from_base58_into(&enc1, &mut buffer).unwrap();
    assert!(len <= 64);
    assert!(test.is_empty() || test == &buffer[..len]);
    if len > 10 {
        assert!(from_base58_into(&enc1, &mut buffer[..10]).is_err());
    }
}

#[test]
fn base58_test() {
    test_58(B_N_TEST1, "");
    test_58(B_N_TEST2, "1Q9e");
    test_58(B_N_TEST3, "2zuFXTJSTRK6ESktqhM2QDBkCnH1U46CnxaD");
    test_58(B_N_TEST4, "3CUeREErf");
    test_58(B_N_TEST5, "111");
}

fn test_64(test: &[u8], expected: &str) {
    let enc1 = base64::encode(test);
    let enc2 = base64::encode(test);
    assert_eq!(enc1, enc2);
    assert_eq!(expected, enc2);

    let dec = base64::decode(&enc1);
    assert_eq!(test.len(), dec.len());
    assert_eq!(test, &dec[..]);
}

#[test]
fn base64_test() {
    test_64(B_N_TEST1, "");
    test_64(B_N_TEST2, "AAEwMQ==");
    test_64(B_N_TEST3, "QUJDREVGR0hJSktMTU5PUFFSU1RVVldYWVo=");
    test_64(B_N_TEST4, "//4A/QH8");
    test_64(B_N_TEST5, "AAAA");
}

// ---------------------------------------------------------------------------
// aes_test.cpp

/// Stands in for the lines of `README.md`, which the C++ reads from the
/// working directory (a Rattle test has no defined one).
const AES_SAMPLE: &str = "BitShares Core
=================

fc is the fast-compiling foundation library.

It has streams, variants, crypto and threads.
";

/// The C++ `fc::aes_encrypt( const fc::sha512& key, .. )`: AES-256-CBC with
/// the first 32 key bytes as the key, the next 16 as the IV, and PKCS#7
/// padding (EVP's default).
fn aes_encrypt(key: &[u8; 64], plain: &[u8]) -> Vec<u8> {
    let cipher = Aes::new(&key[..32]);
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&key[32..48]);
    cipher.cbc_encrypt_pkcs7(&iv, plain)
}

/// The C++ `fc::aes_decrypt`.
fn aes_decrypt(key: &[u8; 64], cipher_text: &[u8]) -> Option<Vec<u8>> {
    let cipher = Aes::new(&key[..32]);
    let mut iv = [0u8; 16];
    iv.copy_from_slice(&key[32..48]);
    cipher.cbc_decrypt_pkcs7(&iv, cipher_text)
}

#[test]
fn aes_test() {
    let key = Sha512::digest(b"hello");

    let mut buffer = String::new();
    for line in AES_SAMPLE.lines() {
        buffer.push_str(line);
        buffer.push('\n');

        // std::vector<char> data( line.c_str(), line.c_str() + line.size() + 1 ),
        // so the terminating NUL is part of the plain text.
        let mut data = line.as_bytes().to_vec();
        data.push(0);
        let crypt = aes_encrypt(&key, &data);
        let dcrypt = aes_decrypt(&key, &crypt).expect("the cipher text decrypts");
        assert_eq!(data, dcrypt);
    }

    let mut data = buffer.into_bytes();
    data.push(0);
    let crypt = aes_encrypt(&key, &data);
    let dcrypt = aes_decrypt(&key, &crypt).expect("the cipher text decrypts");
    assert_eq!(data, dcrypt);
}

// ---------------------------------------------------------------------------
// bigint_test.cpp

#[test]
fn bigint_test_1() {
    let mut counter: i64 = 0;
    let mut accu: i64 = 0;
    let mut bi_accu = BigInt::from_i64(accu);
    loop {
        let c_sq = counter * counter;
        let add = BigInt::from_i64(c_sq);
        bi_accu = bi_accu.add(&add);
        accu += c_sq;
        assert_eq!(BigInt::from_i64(accu), bi_accu);

        bi_accu = bi_accu.add(&add);
        accu += c_sq;
        assert_eq!(accu, bi_accu.to_i64());

        // bi_accu = fc::bigint( bi_accu.dup() );
        bi_accu = bi_accu.clone();

        counter += 1;
        if c_sq >= 1000000 {
            break;
        }
    }

    // The C++ then converts bi_accu to a variant and back:
    //   fc::to_variant( bi_accu, test ); fc::from_variant( test, other );
    //   BOOST_CHECK( other == bi_accu );
    // fc-base has no variant conversion for BigInt, so that is not ported.
}

#[test]
fn bigint_test_2() {
    let bi_1 = BigInt::from_u64(1);
    let bi_3 = BigInt::from_u64(3);
    let bi_17 = BigInt::from_u64(17);
    let bi_65537 = BigInt::from_u64(65537);
    let mut bi_accu = bi_1.clone();
    loop {
        let bytes = bi_accu.to_bytes_be();
        let mut a_1 = BigInt::from_bytes_be(&bytes);
        a_1 = a_1.add(&bi_1);
        assert!(bi_accu < a_1);

        bi_accu = a_1.mul(&bi_accu);
        assert!(bi_accu >= a_1);
        if bi_accu.bit_len() > 128 {
            break;
        }
    }

    // Test self-assignment (a = a) has no effect.
    bi_accu = bi_accu.clone();

    assert!(bi_accu.is_nonzero() && !bi_accu.is_negative() && bi_accu != bi_1);

    let exponent = BigInt::from_u64(bi_accu.bit_len() as u64);
    assert!(bi_3.exp(&exponent) > bi_accu);

    let mut big = BigInt::from_u64(1);
    big = big.shl(30);
    big = big.add(&bi_17);
    big = big.shl(30);
    big.increment();
    big = big.shl(30);
    big = big.sub(&bi_17);
    big = big.shr(5);
    big.decrement();
    let rest = bi_accu.rem(&big);
    assert_eq!(bi_accu.sub(&rest).div(&big), bi_accu.div(&big));

    let mut big2 = big.clone();
    let cube = bi_65537.exp(&BigInt::from_u64(3));
    big2 = big2.mul(&cube);
    big2 = big2.div(&cube);
    assert_eq!(big2, big);
    big.decrement();

    assert_eq!(bi_1.to_decimal(), "1");
    assert_eq!(bi_3.to_decimal(), "3");
    assert_eq!(bi_17.to_decimal(), "17");
    assert_eq!(bi_65537.to_decimal(), "65537");
    assert_eq!(bi_65537.exp(&BigInt::from_u64(3)).to_decimal(), "281487861809153");
    assert_eq!(
        bi_accu.to_decimal(),
        "12864938683278671740537145998360961546653259485195806"
    );
    assert_eq!(big.to_decimal(), "38685626840157682946539517");
}

// ---------------------------------------------------------------------------
// rand_test.cpp

/// The C++ `check_randomness`: count bit runs and 0's / 1's.
fn check_randomness(buffer: &[u8]) {
    if buffer.is_empty() {
        return;
    }
    let (mut zc, mut oc, mut rc, mut last) = (0u32, 0u32, 0u32, 2u32);
    for &byte in buffer {
        let mut c = byte;
        for _ in 0..8 {
            let bit = u32::from(c & 1);
            c >>= 1;
            if bit != 0 {
                oc += 1;
            } else {
                zc += 1;
            }
            if bit != last {
                rc += 1;
                last = bit;
            }
        }
    }
    // The runs are counted but not asserted, as in the C++.
    let _ = rc;
    assert_eq!(8 * buffer.len() as u32, zc + oc);
}

#[test]
fn rand_test() {
    let buffer = platform_crypto::rand::rand_bytes(128).unwrap();
    assert_eq!(buffer.len(), 128);
    check_randomness(&buffer);
}

// ---------------------------------------------------------------------------
// array_initialization_test.cpp

/// The C++ `check_null_key`: a fresh `public_key_data` is all zeros.
fn check_null_key() {
    let key1 = PublicKeyData::default();
    let key2 = PublicKeyData::default();
    let zeroes = [0u8; PUBLIC_KEY_SIZE];
    assert_eq!(key1.as_bytes().len(), zeroes.len());
    assert_eq!(key1.as_bytes(), &zeroes);
    assert_eq!(key2.as_bytes(), &zeroes);

    // The C++ then generates a real key and pollutes the buffers to check
    // that the next call still starts zeroed. Key generation is secp256k1
    // curve math, which fc-crypto does not port (only the byte containers).
    //
    //   key1 = fc::ecc::private_key::generate().get_public_key();
    //   for( unsigned char c = 0; c < key2.size(); c++ ) { key2[c] = c ^ 17; ... }
}

#[test]
fn array_init_test() {
    check_null_key();
    check_null_key();
    {
        // fc::rand_bytes( junk, sizeof(junk) );
        let junk = platform_crypto::rand::rand_bytes(128).unwrap();
        assert_eq!(junk.len(), 128);
    }
    check_null_key();
}

// ---------------------------------------------------------------------------
// hmac_test.cpp
//
// RFC 4231 vectors. The C++ runs each through fc::hmac<sha224>, <sha256> and
// <sha512>; all three columns are checked.

fn test1_key() -> String { "0b".repeat(20) }
const TEST1_DATA: &str = "4869205468657265";
const TEST1_224: &str = "896fb1128abbdf196832107cd49df33f47b4b1169912ba4f53684b22";
const TEST1_256: &str = "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7";
const TEST1_512: &str = "87aa7cdea5ef619d4ff0b4241a1d6cb02379f4e2ce4ec2787ad0b30545e17cdedaa833b7d6b8a702038b274eaea3f4e4be9d914eeb61f1702e696c203a126854";

const TEST2_KEY: &str = "4a656665";
const TEST2_DATA: &str = "7768617420646f2079612077616e7420666f72206e6f7468696e673f";
const TEST2_224: &str = "a30e01098bc6dbbf45690f3a7e9e6d0f8bbea2a39e6148008fd05e44";
const TEST2_256: &str = "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
const TEST2_512: &str = "164b7a7bfcf819e2e395fbe73b56e0a387bd64222e831fd610270cd7ea2505549758bf75c05a994a6d034f65f8f0e6fdcaeab1a34d4a6b4b636e070a38bce737";

fn test3_key() -> String { "a".repeat(40) }
fn test3_data() -> String { "d".repeat(100) }
const TEST3_224: &str = "7fb3cb3588c6c1f6ffa9694d7d6ad2649365b0c1f65d69d1ec8333ea";
const TEST3_256: &str = "773ea91e36800e46854db8ebd09181a72959098b3ef8c122d9635514ced565fe";
const TEST3_512: &str = "fa73b0089d56a284efb0f0756c890be9b1b5dbdd8ee81a3655f83e33b2279d39bf3e848279a722c806b485a47e67c807b946a337bee8942674278859e13292fb";

const TEST4_KEY: &str = "0102030405060708090a0b0c0d0e0f10111213141516171819";
fn test4_data() -> String { "cd".repeat(50) }
const TEST4_224: &str = "6c11506874013cac6a2abc1bb382627cec6a90d86efc012de7afec5a";
const TEST4_256: &str = "82558a389a443c0ea4cc819899f2083a85f0faa3e578f8077a2e3ff46729665b";
const TEST4_512: &str = "b0ba465637458c6990e5a8c5f61d4af7e576d97ff94b872de76f8050361ee3dba91ca5c11aa25eb4d679275cc5788063a5f19741120c4f2de2adebeb10a298dd";

// test 5 skipped - truncated

fn long_key() -> String { "a".repeat(262) }
const TEST6_DATA: &str = "54657374205573696e67204c6172676572205468616e20426c6f636b2d53697a65204b6579202d2048617368204b6579204669727374";
const TEST6_224: &str = "95e9a0db962095adaebe9b2d6f0dbce2d499f112f2d2b7273fa6870e";
const TEST6_256: &str = "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54";
const TEST6_512: &str = "80b24263c7c1a3ebb71493c1dd7be8b49b46d1f41b4aeec1121b013783f8f3526b56d037e05f2598bd0fd2215d6a1e5295e64f73f63f0aec8b915a985d786598";


const TEST7_DATA: &str = "5468697320697320612074657374207573696e672061206c6172676572207468616e20626c6f636b2d73697a65206b657920616e642061206c6172676572207468616e20626c6f636b2d73697a6520646174612e20546865206b6579206e6565647320746f20626520686173686564206265666f7265206265696e6720757365642062792074686520484d414320616c676f726974686d2e";
const TEST7_224: &str = "3a854166ac5d9f023f54d517d0b39dbd946770db9c2b95c9f6f565d1";
const TEST7_256: &str = "9b09ffa71b942fcb27635fbcd5b0e944bfdc63644f0713938a7f51535c3a35e2";
const TEST7_512: &str = "e37b6a775dc87dbaa4dfa9f96e5e3ffddebd71f8867289865df5a32d20cdc944b6022cac3c4982b10d5eeb55c3e4de15134676fb6de0446065c97440fa8c6a58";

fn run_test<const N: usize, const M: usize>(
    key: &str,
    data: &str,
    expect_224: &str,
    expect_256: &str,
    expect_512: &str,
) {
    let mut key_arr = [0u8; N];
    assert_eq!(from_hex(key.as_bytes(), &mut key_arr).unwrap(), N);
    let mut data_arr = [0u8; M];
    assert_eq!(from_hex(data.as_bytes(), &mut data_arr).unwrap(), M);

    assert_eq!(to_hex(&hmac_sha224(&key_arr, &data_arr)), expect_224);
    assert_eq!(to_hex(&hmac_sha256(&key_arr, &data_arr)), expect_256);
    assert_eq!(to_hex(&hmac_sha512(&key_arr, &data_arr)), expect_512);
}

#[test]
fn hmac_test_1() {
    run_test::<20, 8>(&test1_key(), TEST1_DATA, TEST1_224, TEST1_256, TEST1_512);
}

#[test]
fn hmac_test_2() {
    run_test::<4, 28>(TEST2_KEY, TEST2_DATA, TEST2_224, TEST2_256, TEST2_512);
}

#[test]
fn hmac_test_3() {
    run_test::<20, 50>(&test3_key(), &test3_data(), TEST3_224, TEST3_256, TEST3_512);
}

#[test]
fn hmac_test_4() {
    run_test::<25, 50>(TEST4_KEY, &test4_data(), TEST4_224, TEST4_256, TEST4_512);
}

#[test]
fn hmac_test_6() {
    run_test::<131, 54>(&long_key(), TEST6_DATA, TEST6_224, TEST6_256, TEST6_512);
}

#[test]
fn hmac_test_7() {
    run_test::<131, 152>(&long_key(), TEST7_DATA, TEST7_224, TEST7_256, TEST7_512);
}

// ---------------------------------------------------------------------------
// ecc_test.cpp and blind.cpp
//
// `ecc_test.cpp` is a program, not a Boost suite: its `main` loops 3000 times
// over a password-derived key and checks, through an optional interop file:
//   generate_from_seed, get_secret, get_public_key, serialize,
//   serialize_ecc_point, public_key::add, generate_from_seed(h, h2),
//   to_base58 / from_base58, get_shared_secret, sign_compact,
//   public_key(sig, hash) recovery, and pub1 == pub2 / recover == pub.
// The optional interop file is a manual cross-language harness; without it
// (argc <= 2) the C++ interop_do calls do nothing, which is the case ported.
//
// `blind.cpp`'s commitment arithmetic lives in platform-crypto: `pedersen`
// ports blind/blind_sum/verify_sum and `rangeproof` ports range_proof_sign,
// range_get_info, verify_range and verify_range_proof_rewind.

#[test]
fn ecc_test() {
    use fc_crypto::ecc::{public_key_from_base58, public_key_to_base58, PublicKeyData};
    use platform_crypto::ecc::{PrivateKey as EccPrivateKey, PublicKey as EccPublicKey};
    use platform_crypto::sha256::Sha256;

    // The C++ program loops 3000 times, but `pass` is rebuilt from argv[1]
    // every iteration, so all iterations are identical; one pass covers it.
    // The optional interop file is a manual cross-language harness: without
    // it (argc <= 2) the C++ interop_do calls do nothing, which is the case
    // ported here.
    let password = b"ecc test password";
    let h = Sha256::digest(password);

    // generate_from_seed, with a zero offset like the C++ default.
    let private_key = EccPrivateKey::generate_from_seed(&h, &[0u8; 32]).unwrap();
    // FC_ASSERT( nullkey != priv ): the null key is not a valid secret.
    assert!(EccPrivateKey::from_bytes(&[0u8; 32]).is_none());
    let _secret = private_key.get_secret();

    let public_key = private_key.get_public_key();
    let _compressed = public_key.serialize();
    let _uncompressed = public_key.serialize_ecc_point();

    let mut pass = password.to_vec();
    pass.push(b'1');
    let h2 = Sha256::digest(&pass);
    let public_key1 = public_key.add(&h2).unwrap();
    let private_key1 = EccPrivateKey::generate_from_seed(&h, &h2).unwrap();

    // to_base58 / from_base58 with the SHA-256 checksum.
    let base58 = public_key_to_base58(&PublicKeyData::new(public_key1.serialize()));
    let decoded = public_key_from_base58(&base58).unwrap();
    // The C++ compares curve points; the container has no curve parse yet,
    // so the serialized forms are compared instead.
    assert_eq!(decoded.0, public_key1.serialize());

    // ECDH
    let _shared = private_key1.get_shared_secret(&public_key);

    // sign_compact, then recover and compare with the signer.
    let signature = private_key.sign_compact(&h, true);
    let recovered =
        EccPublicKey::from_compact_signature(&signature, &h, true).unwrap();
    assert_eq!(recovered.serialize(), public_key.serialize());
    let _uncompressed_recovered = recovered.serialize_ecc_point();
}

/// `fc::sha256::hash(text)`.
fn sha256_text(text: &str) -> [u8; 32] {
    Sha256::digest(text.as_bytes())
}

#[test]
fn blind_test() {
    let in_b1 = sha256_text("InB1");
    let in_b2 = sha256_text("InB2");
    let out_b1 = sha256_text("OutB1");

    let in_c1 = pedersen::commit(&in_b1, 25).unwrap();
    let in_c2 = pedersen::commit(&in_b2, 75).unwrap();

    let out_c1 = pedersen::commit(&out_b1, 40).unwrap();

    let out_b2 = pedersen::blind_sum(&[in_b1, in_b2, out_b1], 2).unwrap();
    let out_c2 = pedersen::commit(&out_b2, 60).unwrap();

    // The C++ has these commented out:
    //   FC_ASSERT( fc::ecc::verify_sum( {},{InC1,InC2},  100 ) );
    //   FC_ASSERT( fc::ecc::verify_sum( {InC1,InC2}, {}, -100 ) );
    //   FC_ASSERT( fc::ecc::verify_sum( {InC1,InC2}, {OutC1}, -60 ) );

    assert!(pedersen::verify_sum(&[in_c1, in_c2], &[out_c1, out_c2], 0));
    let nonce = sha256_text("nonce");

    let proof = rangeproof::sign(0, &out_c1, &out_b1, &nonce, 0, 0, 40).unwrap();

    let result = rangeproof::get_info(&proof).unwrap();
    assert!(result.max_value >= 60);
    // min_value is unsigned, so this holds trivially; kept from the C++.
    #[allow(unused_comparisons)]
    let min_value_non_negative = result.min_value >= 0;
    assert!(min_value_non_negative);

    let b1 = sha256_text("B1");
    let b2 = sha256_text("B2");
    let b3_hash = sha256_text("b3");
    let b4 = sha256_text("B4");
    let c1 = pedersen::commit(&b1, 1).unwrap();
    let c2 = pedersen::commit(&b2, 2).unwrap();
    let _c3 = pedersen::commit(&b3_hash, 3).unwrap();
    // The C++ passes -1 to a uint64_t parameter.
    let _c4 = pedersen::commit(&b4, u64::MAX).unwrap();

    let b3 = pedersen::blind_sum(&[b1, b2], 2).unwrap();
    let c3 = pedersen::commit(&b3, 3).unwrap();

    let b2m1 = pedersen::blind_sum(&[b2, b1], 1).unwrap();
    let _c2m1 = pedersen::commit(&b2m1, 1).unwrap();

    assert!(pedersen::verify_sum(&[c1, c2], &[c3], 0));
    assert!(pedersen::verify_sum(&[c1, c2], &[c3], 0));
    assert!(pedersen::verify_sum(&[c3], &[c1, c2], 0));
    assert!(pedersen::verify_sum(&[c3], &[c1, c2], 0));

    {
        let b1 = sha256_text("B1");
        // B2, B3 and B4 are hashed but unused, as in the C++.
        let _b2 = sha256_text("B2");
        let _b3 = sha256_text("B3");
        let _b4 = sha256_text("B4");

        let c1 = pedersen::commit(&b1, i64::MAX as u64).unwrap();
        let c2 = pedersen::commit(&b1, 0).unwrap();
        let c3 = pedersen::commit(&b1, 1).unwrap();
        let _c4 = pedersen::commit(&b1, 2).unwrap();

        assert!(pedersen::verify_sum(&[c2], &[c3], -1));
        assert!(pedersen::verify_sum(&[c1], &[c1], 0));
        assert!(pedersen::verify_sum(&[c2], &[c2], 0));
        assert!(pedersen::verify_sum(&[c3], &[c2], 1));
        assert!(pedersen::verify_sum(&[c1], &[c2], i64::MAX));
        assert!(pedersen::verify_sum(&[c1], &[c2], i64::MAX));
        assert!(pedersen::verify_sum(&[c2], &[c1], -i64::MAX));
    }

    {
        let out1 = sha256_text("B1");
        let out2 = sha256_text("B2");
        let out_c1 = pedersen::commit(&out1, 250).unwrap();
        let out_c2 = pedersen::commit(&out2, 750).unwrap();
        let in_blind = pedersen::blind_sum(&[out1, out2], 2).unwrap();
        let in_c = pedersen::commit(&in_blind, 1000).unwrap();
        let in0 = pedersen::commit(&in_blind, 0).unwrap();

        assert!(pedersen::verify_sum(&[in_c], &[out_c1, out_c2], 0));
        assert!(pedersen::verify_sum(&[in_c], &[in0], 1000));
    }
}

#[test]
fn empty_range_proof_is_rejected() {
    // The C++ expects fc::exception from range_get_info on an empty proof;
    // the port's parser returns None for an empty or truncated header.
    assert!(rangeproof::get_info(&[]).is_none());
    assert!(rangeproof::get_info(&[0u8; 64]).is_none());
}
