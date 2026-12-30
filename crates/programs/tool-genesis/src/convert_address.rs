//! `convert_address.cpp`: convert BTC / PTS addresses to a Graphene address.
//!
//! The C++ reads whitespace-delimited PTS addresses from standard input and
//! prints `std::string( address( pts_address( s ) ) )` for each:
//!
//! 1. `pts_address(string)` base58-decodes the text, copies at most 25 bytes
//!    and asserts the double-SHA-256 checksum (`graphene/protocol/pts_address.cpp`);
//! 2. `address(pts_address)` is RIPEMD-160 over those 25 bytes
//!    (`graphene/protocol/address.cpp`);
//! 3. the address prints as `BTS` + base58(hash || RIPEMD-160(hash)[:4]).
//!
//! All of that is real; no key or curve is involved. `main` has no
//! `try`/`catch`, so an invalid address terminates the C++ process. The port
//! keeps the lines printed before the failure and returns exit code 1 with
//! the error on standard error instead of aborting.

use platform_crypto::ripemd160::Ripemd160;
use protocol::types::address::Address;
use protocol::types::pts_address::PtsAddress;

use crate::error::ToolError;
use crate::genesis_util::RunOutput;

/// `address(pts_address)`: the Graphene address of a PTS address, as text.
pub fn convert_pts_address(text: &str) -> Result<String, ToolError> {
    let pts = PtsAddress::parse(text).map_err(ToolError::PtsAddress)?;
    let hash = Ripemd160::digest(&pts.addr);
    Ok(Address::from_hash(hash).to_string())
}

/// `main`: convert every whitespace-delimited address of `input`.
pub fn run(input: &str) -> RunOutput {
    let mut output = RunOutput::new();
    for word in input.split_whitespace() {
        match convert_pts_address(word) {
            Ok(address) => {
                output.print_stdout(address);
                output.print_stdout("\n");
            }
            Err(error) => {
                output.print_stderr(format!("{error}\n"));
                output.exit_code = 1;
                return output;
            }
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Vectors computed independently with Python's hashlib and a big-int
    /// base58: version 56, hash 0x11 * 20.
    const PTS_ONE: &str = "PZV259ykg7eXPNMKmnk182jB9x3d4qojqY";
    const BTS_ONE: &str = "BTSFxHwSJLvkEUEC7Gvs1J2D29SHb1THGjAw";
    /// Version 56, hash 0x00, 0x01, ..., 0x13.
    const PTS_TWO: &str = "PXvoM7Gm6SzY8EsQSBNGkStULwALfWxW7W";
    const BTS_TWO: &str = "BTS5jcwohbJ8V4d2NwWCtNQnCAnxXJCzzq9p";

    #[test]
    fn converts_python_computed_vectors() {
        assert_eq!(convert_pts_address(PTS_ONE).unwrap(), BTS_ONE);
        assert_eq!(convert_pts_address(PTS_TWO).unwrap(), BTS_TWO);
    }

    #[test]
    fn reads_whitespace_delimited_input() {
        let input = format!("  {PTS_ONE}\n\t{PTS_TWO}  \n");
        let output = run(&input);
        assert_eq!(output.exit_code, 0);
        assert_eq!(output.stdout, format!("{BTS_ONE}\n{BTS_TWO}\n"));
        assert_eq!(output.stderr, "");

        // Empty input prints nothing.
        assert_eq!(run(" \n"), RunOutput::new());
    }

    #[test]
    fn a_bad_address_keeps_the_earlier_lines() {
        let input = format!("{PTS_ONE} not-an-address {PTS_TWO}");
        let output = run(&input);
        assert_eq!(output.exit_code, 1);
        assert_eq!(output.stdout, format!("{BTS_ONE}\n"));
        assert!(output.stderr.contains("invalid pts_address"));
    }

    #[test]
    fn a_bad_checksum_is_rejected() {
        // Flip the last character of a valid address.
        let mut text: Vec<char> = PTS_ONE.chars().collect();
        let last = text.len() - 1;
        text[last] = if text[last] == '1' { '2' } else { '1' };
        let corrupted: String = text.into_iter().collect();
        assert!(matches!(
            convert_pts_address(&corrupted),
            Err(ToolError::PtsAddress(_))
        ));
    }
}
