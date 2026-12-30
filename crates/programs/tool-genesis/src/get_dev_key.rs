//! `get_dev_key.cpp`: generate keys from a prefix and suffix seeds.
//!
//! Every suffix is a seed suffix: the seed is `dev_key_prefix + suffix`, its
//! SHA-256 is the private key, and the program prints the WIF, the public key
//! and the address as one JSON object per key, separated by `,\n` inside a
//! `[` ... `]` array.
//!
//! A suffix of the form `PREFIX<lep>:<rep>` expands to the seeds
//! `dev_key_prefix + PREFIX + k` for `k` in `lep..rep` (the C++ takes the text
//! after the last `-`, finds a `:` in it and calls `std::stoi` on both parts).
//! [`stoi`] reproduces `std::stoi`, including its two failure modes, which are
//! [`ToolError::Number`] here instead of an uncaught exception.
//!
//! Public-key derivation uses [`crate::ecc::Secp256k1`], backed by
//! `platform-crypto`'s native secp256k1 implementation. The WIF, public key,
//! address and JSON shape all match the C++ program.

use fc_base::variant::Variant;
use fc_base::variant_object::MutableVariantObject;
use fc_io::json;
use protocol::types::public_key::PublicKeyType;

use crate::ecc::{seed_secret, PublicKeyDeriver};
use crate::error::{NumberError, ToolError};
use crate::genesis_util::{private_key_wif, public_key_address, RunOutput};

/// The `need_help` text, character for character from the C++.
pub const HELP_TEXT: &str = concat!(
    "\nThis program generates keys with specified prefix and suffix(es) as seed(s).\n\n",
    "Syntax:\n\n",
    "  get_dev_key <prefix> <suffix> ...\n\n",
    "Examples:\n\n",
    "  get_dev_key nath an\n",
    "  get_dev_key wxyz- owner-5 active-7 balance-9 wit-block-signing-3 wit-owner-5 wit-active-33\n",
    "  get_dev_key wxyz- wit-block-signing-0:101\n",
    "\n",
);

/// `std::stoi(text)`: skip whitespace, take an optional sign and the digits
/// that follow, ignore the rest.
pub fn stoi(text: &str) -> Result<i32, ToolError> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    let mut negative = false;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        negative = bytes[i] == b'-';
        i += 1;
    }
    let digits_start = i;
    let mut magnitude: i64 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        magnitude = magnitude * 10 + i64::from(bytes[i] - b'0');
        i += 1;
        // Anything past the negative minimum is out of range whatever follows.
        if magnitude > i64::from(i32::MAX) + 1 {
            return Err(ToolError::Number {
                text: text.to_string(),
                reason: NumberError::OutOfRange,
            });
        }
    }
    if i == digits_start {
        return Err(ToolError::Number {
            text: text.to_string(),
            reason: NumberError::InvalidArgument,
        });
    }
    let value = if negative { -magnitude } else { magnitude };
    match i32::try_from(value) {
        Ok(value) => Ok(value),
        Err(_) => Err(ToolError::Number {
            text: text.to_string(),
            reason: NumberError::OutOfRange,
        }),
    }
}

/// Expand one suffix argument into its seeds, in order.
pub fn expand_suffix(dev_key_prefix: &str, arg: &str) -> Result<Vec<String>, ToolError> {
    let mut prefix = String::new();
    let mut lep: i32 = -1;
    let mut rep: i32 = -1;

    if let Some(dash_pos) = arg.rfind('-') {
        let lhs = &arg[..dash_pos + 1];
        let rhs = &arg[dash_pos + 1..];
        if let Some(colon_pos) = rhs.find(':') {
            prefix = lhs.to_string();
            lep = stoi(&rhs[..colon_pos])?;
            rep = stoi(&rhs[colon_pos + 1..])?;
        }
    }

    let mut seeds = Vec::new();
    if lep >= 0 {
        // The C++ counts an `int` up to `rep`; a wider counter cannot wrap.
        let mut k = i64::from(lep);
        while k < i64::from(rep) {
            seeds.push(format!("{dev_key_prefix}{prefix}{k}"));
            k += 1;
        }
    } else {
        seeds.push(format!("{dev_key_prefix}{arg}"));
    }
    Ok(seeds)
}

/// One `show_key`: the JSON object for a seed.
pub fn render_key_entry<D: PublicKeyDeriver + ?Sized>(
    deriver: &D,
    seed: &str,
) -> Result<String, ToolError> {
    let secret = seed_secret(seed);
    let wif = private_key_wif(&secret);
    let public_key: PublicKeyType =
        deriver.derive_public_key(&secret).map_err(ToolError::Ecc)?;
    let address = public_key_address(&public_key);

    let mut object = MutableVariantObject::new();
    object.push("private_key", Variant::from(wif.as_str()));
    object.push("public_key", Variant::from(public_key.to_base58().as_str()));
    object.push("address", Variant::from(address.to_string().as_str()));
    json::to_string(&Variant::Object(object.into_object())).map_err(ToolError::Json)
}

/// The whole array: `[` entries joined by `,\n` `]\n`.
pub fn render_keys<D: PublicKeyDeriver + ?Sized>(
    deriver: &D,
    seeds: &[String],
) -> Result<String, ToolError> {
    let mut out = String::from("[");
    for (index, seed) in seeds.iter().enumerate() {
        if index > 0 {
            out.push_str(",\n");
        }
        out.push_str(&render_key_entry(deriver, seed)?);
    }
    out.push_str("]\n");
    Ok(out)
}

/// `main`: `args` is `argv`, so `args[0]` is the program name.
pub fn run<D: PublicKeyDeriver + ?Sized>(args: &[String], deriver: &D) -> RunOutput {
    let mut output = RunOutput::new();

    if args.len() < 3 {
        output.print_stderr(HELP_TEXT);
        output.exit_code = 1;
        return output;
    }
    let dev_key_prefix = args[1].as_str();
    if dev_key_prefix == "-h" || dev_key_prefix == "--help" {
        output.print_stderr(HELP_TEXT);
        output.exit_code = 1;
        return output;
    }

    // The C++ prints `[` before it derives anything, so a failure keeps the
    // partial array and never prints `]`.
    let mut stdout = String::from("[");
    let mut comma = false;
    for arg in &args[2..] {
        let seeds = match expand_suffix(dev_key_prefix, arg) {
            Ok(seeds) => seeds,
            Err(error) => {
                output.stdout = stdout;
                output.print_stderr(format!("{error}\n"));
                output.exit_code = 1;
                return output;
            }
        };
        for seed in seeds {
            match render_key_entry(deriver, &seed) {
                Ok(entry) => {
                    if comma {
                        stdout.push_str(",\n");
                    }
                    stdout.push_str(&entry);
                    comma = true;
                }
                Err(error) => {
                    output.stdout = stdout;
                    output.print_stderr(format!("{error}\n"));
                    output.exit_code = 1;
                    return output;
                }
            }
        }
    }
    stdout.push_str("]\n");
    output.stdout = stdout;
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ecc::test_keys::DeterministicTestDeriver;
    use crate::ecc::Secp256k1;

    fn argv(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn stoi_matches_the_cpp() {
        assert_eq!(stoi("0").unwrap(), 0);
        assert_eq!(stoi("101").unwrap(), 101);
        assert_eq!(stoi("  -12abc").unwrap(), -12);
        assert_eq!(stoi("+7:8").unwrap(), 7);
        assert_eq!(
            stoi("abc").unwrap_err().to_string(),
            "invalid number 'abc': invalid argument"
        );
        assert_eq!(
            stoi("").unwrap_err().to_string(),
            "invalid number '': invalid argument"
        );
        assert_eq!(
            stoi("99999999999").unwrap_err().to_string(),
            "invalid number '99999999999': out of range"
        );
        assert_eq!(
            stoi("-2147483649").unwrap_err().to_string(),
            "invalid number '-2147483649': out of range"
        );
        assert_eq!(stoi("-2147483648").unwrap(), i32::MIN);
        assert_eq!(stoi("2147483647").unwrap(), i32::MAX);
    }

    #[test]
    fn a_plain_suffix_is_one_seed() {
        assert_eq!(
            expand_suffix("devkey-", "owner-0").unwrap(),
            vec!["devkey-owner-0".to_string()]
        );
        // No colon after the last dash: the whole argument is the suffix.
        assert_eq!(
            expand_suffix("p-", "a-b").unwrap(),
            vec!["p-a-b".to_string()]
        );
        // A dash-less suffix has no range either.
        assert_eq!(expand_suffix("p-", "x").unwrap(), vec!["p-x".to_string()]);
    }

    #[test]
    fn a_range_suffix_expands_like_the_cpp_loop() {
        assert_eq!(
            expand_suffix("wxyz-", "wit-block-signing-0:3").unwrap(),
            vec![
                "wxyz-wit-block-signing-0".to_string(),
                "wxyz-wit-block-signing-1".to_string(),
                "wxyz-wit-block-signing-2".to_string(),
            ]
        );
        // The last dash separates the prefix, and a dash inside the prefix
        // stays part of it.
        assert_eq!(
            expand_suffix("w-", "a-b-2:4").unwrap(),
            vec!["w-a-b-2".to_string(), "w-a-b-3".to_string()]
        );
        // The text after the last dash has no dash of its own, so a parsed
        // start is never negative: a colon always selects a range.
        assert_eq!(
            expand_suffix("p-", "x--1:2").unwrap(),
            vec!["p-x--1".to_string()]
        );
        // An empty range produces no seeds at all.
        assert_eq!(expand_suffix("p-", "x-5:5").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn key_entries_have_the_cpp_field_order() {
        let deriver = DeterministicTestDeriver;
        // The public key and address parts are computed through the
        // documented test stand-in; the WIF is the real one for
        // sha256("devkey-owner-0").
        assert_eq!(
            render_key_entry(&deriver, "devkey-owner-0").unwrap(),
            "{\"private_key\":\"5KgvaGFnP9nrUCVFFPjGLPeMzdXRdJszosya6VFN7P3Zyk16Rco\",\
             \"public_key\":\"BTS6m8M3hm1YaKUqGP2MXN9z6ncFvwiahffM41McaQrpChoSeSEHw\",\
             \"address\":\"BTSCm4PS9NmvXYx1APXWBQ263KUkz7gPCDgf\"}"
        );
    }

    #[test]
    fn keys_are_joined_with_comma_newline() {
        let deriver = DeterministicTestDeriver;
        let seeds = expand_suffix("wxyz-", "wit-block-signing-0:2").unwrap();
        let text = render_keys(&deriver, &seeds).unwrap();
        assert!(text.starts_with('['));
        assert!(text.ends_with("]\n"));
        assert_eq!(text.matches(",\n").count(), 1);
        let entries: Vec<&str> = text[1..text.len() - 2].split(",\n").collect();
        assert_eq!(entries.len(), 2);
        assert!(entries[0].contains("\"private_key\":\"5JxzPooq6rGSx6GyvcvgkvfjBWYMqoPehgnVs8BvBBDsMkSxamM\""));
        assert!(entries[1].contains("\"private_key\":\"5J2GV17vjjjdNp5BPc3pY4mHLG7chU8HpPGfTPKtyiDifMhoc9v\""));
    }

    #[test]
    fn run_prints_help_to_stderr() {
        let deriver = DeterministicTestDeriver;
        for args in [argv(&["get_dev_key"]), argv(&["get_dev_key", "-h", "x"])] {
            let output = run(&args, &deriver);
            assert_eq!(output.exit_code, 1);
            assert_eq!(output.stdout, "");
            assert_eq!(output.stderr, HELP_TEXT);
        }
        assert!(HELP_TEXT.starts_with("\nThis program generates keys"));
        assert!(HELP_TEXT.contains("get_dev_key wxyz- wit-block-signing-0:101\n"));
        // The same text as one literal, written independently of the constant.
        assert_eq!(
            HELP_TEXT,
            "\nThis program generates keys with specified prefix and suffix(es) as seed(s).\n\nSyntax:\n\n  get_dev_key <prefix> <suffix> ...\n\nExamples:\n\n  get_dev_key nath an\n  get_dev_key wxyz- owner-5 active-7 balance-9 wit-block-signing-3 wit-owner-5 wit-active-33\n  get_dev_key wxyz- wit-block-signing-0:101\n\n"
        );
    }

    #[test]
    fn run_renders_every_suffix() {
        let deriver = DeterministicTestDeriver;
        let output = run(
            &argv(&["get_dev_key", "devkey-", "owner-0", "balance-0"]),
            &deriver,
        );
        assert_eq!(output.exit_code, 0);
        assert_eq!(output.stderr, "");
        assert!(output.stdout.starts_with(
            "[{\"private_key\":\"5KgvaGFnP9nrUCVFFPjGLPeMzdXRdJszosya6VFN7P3Zyk16Rco\""
        ));
        assert!(output.stdout.contains(
            "},\n{\"private_key\":\"5KGJaEmtVX3ywxBuXvuMWye7WwhzsYhvELS8M12DFYy3CMYXUMK\""
        ));
        assert!(output.stdout.ends_with("}]\n"));
    }

    #[test]
    fn run_derives_the_real_key() {
        let output = run(&argv(&["get_dev_key", "devkey-", "owner-0"]), &Secp256k1);
        assert_eq!(output.exit_code, 0);
        assert_eq!(output.stderr, "");
        let secret = seed_secret("devkey-owner-0");
        let wif = private_key_wif(&secret);
        let key = platform_crypto::ecc::PrivateKey::from_bytes(&secret).unwrap();
        let public_key = PublicKeyType::new(fc_crypto::ecc::PublicKeyData::new(
            key.get_public_key().serialize(),
        ));
        let expected = format!(
            "[{{\"private_key\":\"{}\",\"public_key\":\"{}\",\"address\":\"{}\"}}]\n",
            wif,
            public_key.to_base58(),
            public_key.to_address().to_string()
        );
        assert_eq!(output.stdout, expected);
    }

    #[test]
    fn run_reports_a_bad_range() {
        let deriver = DeterministicTestDeriver;
        let output = run(&argv(&["get_dev_key", "devkey-", "x-a:b"]), &deriver);
        assert_eq!(output.exit_code, 1);
        assert_eq!(output.stdout, "[");
        assert_eq!(
            output.stderr,
            "invalid number 'a': invalid argument\n"
        );
    }
}
