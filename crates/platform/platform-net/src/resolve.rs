//! Port of `libraries/fc/src/network/resolve.cpp` and
//! `libraries/fc/include/fc/network/resolve.hpp`.
//!
//! The C++ resolved a host name through Boost.Asio and kept only IPv4
//! endpoints (`// TODO: add support for v6`). The port does the same with
//! [`std::net::ToSocketAddrs`], so an IPv6-only name gives an empty list.

use std::io;
use std::net::ToSocketAddrs;

use crate::ip::Endpoint;

/// Resolve `host:port` to IPv4 endpoints, dropping IPv6 results as the C++
/// original did.
///
/// Returns an empty vector when the name resolves only to IPv6 addresses,
/// like the C++ loop that skipped non-v4 entries.
pub fn resolve(host: &str, port: u16) -> io::Result<Vec<Endpoint>> {
    let mut endpoints = Vec::new();
    for addr in (host, port).to_socket_addrs()? {
        if let std::net::SocketAddr::V4(_) = addr {
            endpoints.push(Endpoint::try_from(addr)?);
        }
    }
    Ok(endpoints)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_a_numeric_address() {
        let endpoints = resolve("127.0.0.1", 4321).unwrap();
        assert_eq!(endpoints, vec![Endpoint::from_string("127.0.0.1:4321").unwrap()]);
    }

    #[test]
    fn resolves_localhost_if_it_has_ipv4() {
        // Localhost may be IPv6-only; the C++ would then return nothing.
        let endpoints = resolve("localhost", 80).unwrap();
        for endpoint in &endpoints {
            assert_eq!(endpoint.port(), 80);
        }
    }
}
