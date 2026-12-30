# `platform-crypto`

Native cryptographic primitives for the migration. Rattle's standard library
has no crypto, so this crate contains pure Rattle implementations checked
against OpenSSL/zkp/BIP32 oracle vectors; the former FFI debt TL-0001 is
removed.

## Ported

| Module | C++ origin | Tests |
|---|---|---|
| `sha1.rs` | `fc/src/crypto/sha1.cpp` | FIPS vectors, incremental |
| `sha256.rs` | `fc/src/crypto/sha256.cpp` | FIPS vectors, million `a`, incremental |
| `sha512.rs` | `fc/src/crypto/sha512.cpp` | FIPS vectors, million `a`, incremental |
| `ripemd160.rs` | `fc/src/crypto/ripemd160.cpp` | Published vectors, million `a`, incremental |
| `aes.rs` | `fc/src/crypto/aes.cpp` | FIPS-197 block vectors, NIST CBC-AES256 |
| `hmac.rs` | `fc/src/crypto/hmac.hpp` | RFC 4231 |
| `pbkdf2.rs` | wallet key derivation | RFC 8018-style vectors |
| `hash160.rs` | `fc/src/crypto/hash160.cpp` | Cross-checked with OpenSSL |
| `sha256d` | `fc/src/crypto/digest.cpp` | Cross-checked with OpenSSL |
| `secp256k1.rs` | `fc/src/crypto/elliptic_secp256k1.cpp` | Field/scalar arithmetic, points, ECDSA sign/verify/recover; OpenSSL oracle vectors |
| `ecc.rs` (`fc-crypto`) | `elliptic_{common,secp256k1}.cpp` | ECDH, child keys and extended keys (BIP32), fc key wrappers |
| `city.rs` (`fc-crypto`) | `fc/crypto/city.cpp` | CityHash64, CityHashCrc128, CityHashCrc256 including the >900-byte SSE4.2 path |
| `ecc.rs` | `fc/src/crypto/elliptic_{common,secp256k1}.cpp`, `elliptic_impl_priv.cpp` | fc-compatible `PublicKey`/`PrivateKey`: encodings, fingerprint, child/add, compact signing with fc's nonce counter, recovery |
| `u256.rs` | (helper) | 256-bit limbs and folding reduction for `2^256 - delta` moduli |
| `pedersen.rs` | `fc/src/crypto/elliptic_secp256k1.cpp` (`blind`, `blind_sum`, `verify_sum`) | zkp oracle: commits, blind sums, tallies |
| `rangeproof.rs` | `fc/src/crypto/elliptic_secp256k1.cpp` (`range_proof_sign`, `verify_range`, `range_get_info`, `verify_range_proof_rewind`) | zkp oracle: 23 signed proofs, 40 mutations, sign/verify/info/rewind |

## Limits

- AES modes beyond CBC and the exact OpenSSL padding scheme are not needed by
  the ported wallet/node paths and are not implemented beyond the modes used.
- Constant-time hardening: the code is portable and uses the same arithmetic
  as the C++ but has not been side-channel audited.
- The random generator is the OS source with a test LCG fallback; it is not a
  proved CSPRNG.

## Checking

The host filter and the real Rattle build both work:

```sh
python3 tools/rust_check.py platform-crypto
python3 tools/rattle_build.py platform-crypto
```
