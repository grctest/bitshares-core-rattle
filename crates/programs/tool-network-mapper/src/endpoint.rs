//! `argv` endpoint parsing and name resolution.
//!
//! The C++ code is inlined in `main`:
//!
//! ```text
//! uint16_t port;
//! auto pos = ep.find(':');
//! if (pos > 0)
//!    port = boost::lexical_cast<uint16_t>( ep.substr( pos+1, ep.size() ) );
//! else
//!    port = 1776;
//! for (const auto& addr : fc::resolve( ep.substr( 0, pos > 0 ? pos : ep.size() ), port ))
//!    nodes_to_visit.push( addr );
//! ```
//!
//! A colon at position zero is not a separator (`pos > 0`), so `":1234"` is
//! resolved as a host name with the default port, exactly like the C++.

use platform_net::ip::Endpoint;
use platform_net::resolve::resolve;

use crate::error::MapperError;

/// The port used when the argument has no `host:port` separator: the
/// BitShares P2P port.
pub const DEFAULT_PORT: u16 = 1776;

/// Split an endpoint argument into host and port.
///
/// The port is only read when the colon is not the first character.
pub fn parse_endpoint_arg(text: &str) -> Result<(String, u16), MapperError> {
    match text.find(':') {
        Some(position) if position > 0 => {
            let port_text = &text[position + 1..];
            let port = port_text
                .parse::<u16>()
                .map_err(|_| MapperError::BadPort(port_text.to_string()))?;
            Ok((text[..position].to_string(), port))
        }
        _ => Ok((text.to_string(), DEFAULT_PORT)),
    }
}

/// Parse and resolve one endpoint argument, like the C++ loop body.
pub fn resolve_endpoint_arg(text: &str) -> Result<Vec<Endpoint>, MapperError> {
    let (host, port) = parse_endpoint_arg(text)?;
    resolve(&host, port).map_err(|error| MapperError::Resolve {
        endpoint: text.to_string(),
        error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_is_read_after_the_first_colon() {
        assert_eq!(
            parse_endpoint_arg("example.org:8080").unwrap(),
            ("example.org".to_string(), 8080)
        );
        assert_eq!(
            parse_endpoint_arg("1.2.3.4:1776").unwrap(),
            ("1.2.3.4".to_string(), 1776)
        );
    }

    #[test]
    fn without_a_port_the_default_is_used() {
        assert_eq!(
            parse_endpoint_arg("example.org").unwrap(),
            ("example.org".to_string(), DEFAULT_PORT)
        );
    }

    #[test]
    fn a_leading_colon_is_part_of_the_host() {
        // The C++ tests `pos > 0`, so ":99" takes the default-port branch.
        assert_eq!(
            parse_endpoint_arg(":99").unwrap(),
            (":99".to_string(), DEFAULT_PORT)
        );
    }

    #[test]
    fn only_the_first_colon_separates() {
        // The port text is everything after the first colon.
        assert!(parse_endpoint_arg("host:1:2").is_err());
    }

    #[test]
    fn a_bad_port_is_an_error() {
        assert!(matches!(
            parse_endpoint_arg("host:not-a-port"),
            Err(MapperError::BadPort(_))
        ));
        assert!(matches!(
            parse_endpoint_arg("host:70000"),
            Err(MapperError::BadPort(_))
        ));
    }

    #[test]
    fn a_numeric_address_resolves() {
        let endpoints = resolve_endpoint_arg("127.0.0.1:4321").expect("resolves");
        assert_eq!(endpoints, vec![Endpoint::from_string("127.0.0.1:4321").unwrap()]);
    }
}
