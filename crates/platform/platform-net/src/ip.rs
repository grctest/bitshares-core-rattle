//! Port of `libraries/fc/src/network/ip.cpp` and
//! `libraries/fc/include/fc/network/ip.hpp`.
//!
//! `fc::ip::address` wrapped a `uint32_t` that Boost.Asio interpreted in host
//! byte order, and `fc::ip::endpoint` was that address plus a port. The port
//! keeps the same numeric convention in [`Address::to_u32`] / [`Address::from_u32`]
//! so values serialized by `fc::raw` stay identical, while classification and
//! formatting work on the octets directly.
//!
//! The C++ address is IPv4-only (`boost::asio::ip::address_v4`); endpoints that
//! arrive over an IPv6 socket are rejected, as `to_v4()` did in C++.

use std::error::Error;
use std::fmt;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::str::FromStr;

/// An IPv4 address, as `fc::ip::address`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Address {
    ip: Ipv4Addr,
}

impl Default for Address {
    /// `address(uint32_t ip = 0)`.
    fn default() -> Self {
        Self {
            ip: Ipv4Addr::UNSPECIFIED,
        }
    }
}

impl Address {
    /// `address(uint32_t ip)`: the integer is in host byte order, as Boost.Asio
    /// defines it.
    pub fn new(ip: u32) -> Self {
        Self::from_u32(ip)
    }

    /// Build from the four octets, in network order.
    pub fn from_octets(octets: [u8; 4]) -> Self {
        Self {
            ip: Ipv4Addr::from(octets),
        }
    }

    /// The address as a `uint32_t`, matching Boost.Asio's
    /// `address_v4::to_ulong()`: `1.2.3.4` is `0x01020304`.
    pub fn to_u32(self) -> u32 {
        u32::from_be_bytes(self.ip.octets())
    }

    /// The inverse of [`Address::to_u32`]: `100` is `0.0.0.100`.
    pub fn from_u32(value: u32) -> Self {
        Self::from_octets(value.to_be_bytes())
    }

    /// The four octets, in network order.
    pub fn octets(self) -> [u8; 4] {
        self.ip.octets()
    }

    /// The underlying [`Ipv4Addr`].
    pub fn ipv4(self) -> Ipv4Addr {
        self.ip
    }

    /// Parse a dotted-quad address, as `address(const std::string&)` did.
    ///
    /// The C++ constructor wrapped Boost's parser and rethrew an fc exception
    /// on failure; the port returns [`AddressParseError`].
    pub fn from_string(text: &str) -> Result<Self, AddressParseError> {
        text.parse()
    }

    /// Whether the address is in one of the private ranges the C++ code lists:
    /// `10/8`, `172.16/12`, `192.168/16` and `169.254/16`.
    pub fn is_private_address(self) -> bool {
        let [a, b, ..] = self.octets();
        match a {
            10 => true,
            172 => (16..=31).contains(&b),
            192 => b == 168,
            169 => b == 254,
            _ => false,
        }
    }

    /// Whether the address is in `224.0.0.0`–`239.255.255.255`.
    pub fn is_multicast_address(self) -> bool {
        (224..=239).contains(&self.octets()[0])
    }

    /// Whether the address is in `127.0.0.0`–`127.255.255.255`.
    pub fn is_loopback_address(self) -> bool {
        self.octets()[0] == 127
    }

    /// Not private, not loopback and not multicast, as in the C++ original.
    ///
    /// The header notes that some reserved ranges are still counted as public.
    pub fn is_public_address(self) -> bool {
        !(self.is_private_address() || self.is_loopback_address() || self.is_multicast_address())
    }
}

impl From<Ipv4Addr> for Address {
    fn from(ip: Ipv4Addr) -> Self {
        Self { ip }
    }
}

impl From<Address> for Ipv4Addr {
    fn from(address: Address) -> Self {
        address.ip
    }
}

impl From<u32> for Address {
    fn from(value: u32) -> Self {
        Self::from_u32(value)
    }
}

impl From<Address> for u32 {
    fn from(address: Address) -> Self {
        address.to_u32()
    }
}

impl FromStr for Address {
    type Err = AddressParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        match text.parse::<Ipv4Addr>() {
            Ok(ip) => Ok(Self { ip }),
            Err(_) => Err(AddressParseError {
                address: text.to_string(),
            }),
        }
    }
}

impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.ip)
    }
}

/// `FC_RETHROW_EXCEPTIONS(error, "Error parsing IP address ${address}")`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddressParseError {
    /// The text that failed to parse.
    pub address: String,
}

impl fmt::Display for AddressParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Error parsing IP address {}", self.address)
    }
}

impl Error for AddressParseError {}

impl From<AddressParseError> for std::io::Error {
    fn from(error: AddressParseError) -> Self {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, error)
    }
}

/// An `address:port` pair, as `fc::ip::endpoint`.
///
/// The C++ type stored the port in a `uint32_t` for `memcmp`-friendly layout;
/// every value that reaches it is 16 bits, so the port is a `u16` here.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Endpoint {
    // Declared address-first so that the hand-written ordering below reads
    // like the C++ comparison.
    address: Address,
    port: u16,
}

impl Endpoint {
    /// `endpoint(const address&, uint16_t)`.
    pub fn new(address: Address, port: u16) -> Self {
        Self { address, port }
    }

    /// `endpoint(uint32_t, uint16_t)`.
    pub fn from_u32(address: u32, port: u16) -> Self {
        Self::new(Address::from_u32(address), port)
    }

    /// Parse `"IP:PORT"`, as `endpoint::from_string` did.
    ///
    /// The string is split at the first `:`; both halves are required. Like the
    /// C++ original, an input without a colon tries to parse the whole string
    /// as both the address and the port, and fails.
    pub fn from_string(text: &str) -> Result<Self, EndpointParseError> {
        let (address_text, port_text) = match text.find(':') {
            Some(position) => (&text[..position], &text[position + 1..]),
            // std::string::npos + 1 wraps to 0 in the C++ code.
            None => (text, text),
        };
        let address = Address::from_string(address_text).map_err(EndpointParseError::Address)?;
        let port = port_text
            .parse::<u16>()
            .map_err(|_| EndpointParseError::Port {
                port: port_text.to_string(),
            })?;
        Ok(Self { address, port })
    }

    /// The port.
    pub fn port(self) -> u16 {
        self.port
    }

    /// The address.
    pub fn address(self) -> Address {
        self.address
    }

    /// `set_port`.
    pub fn set_port(&mut self, port: u16) {
        self.port = port;
    }

    /// The pair as a [`SocketAddr`], for `std::net`.
    pub fn socket_addr(self) -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(self.address.ipv4(), self.port))
    }
}

impl TryFrom<SocketAddr> for Endpoint {
    type Error = std::io::Error;

    /// IPv6 addresses are not representable, as `to_v4()` threw on them.
    fn try_from(addr: SocketAddr) -> Result<Self, Self::Error> {
        match addr {
            SocketAddr::V4(v4) => Ok(Self::new(Address::from(*v4.ip()), v4.port())),
            SocketAddr::V6(_) => Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "an IPv6 endpoint is not representable in fc::ip::endpoint",
            )),
        }
    }
}

impl From<Endpoint> for SocketAddr {
    fn from(endpoint: Endpoint) -> Self {
        endpoint.socket_addr()
    }
}

impl fmt::Display for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.address, self.port)
    }
}

impl FromStr for Endpoint {
    type Err = EndpointParseError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::from_string(text)
    }
}

impl PartialOrd for Endpoint {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Endpoint {
    /// `operator<`: the address as a `uint32_t` first, then the port, exactly as
    /// the C++ compared them.
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.address
            .to_u32()
            .cmp(&other.address.to_u32())
            .then(self.port.cmp(&other.port))
    }
}

/// `FC_RETHROW_EXCEPTIONS(warn, "error converting string to IP endpoint")`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EndpointParseError {
    /// The address half was not a dotted quad.
    Address(AddressParseError),
    /// The port half was not a decimal `u16`.
    Port {
        /// The text that failed to parse.
        port: String,
    },
}

impl fmt::Display for EndpointParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EndpointParseError::Address(address) => write!(f, "error converting string to IP endpoint: {address}"),
            EndpointParseError::Port { port } => {
                write!(f, "error converting string to IP endpoint: bad port {port}")
            }
        }
    }
}

impl Error for EndpointParseError {}

impl From<EndpointParseError> for std::io::Error {
    fn from(error: EndpointParseError) -> Self {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn address_round_trips() {
        for text in [
            "0.0.0.0",
            "127.0.0.1",
            "10.1.2.3",
            "172.31.255.255",
            "192.168.0.1",
            "224.0.0.1",
            "255.255.255.255",
        ] {
            let address = Address::from_string(text).unwrap();
            assert_eq!(address.to_string(), text, "display of {text}");
            assert_eq!(Address::from_u32(address.to_u32()), address, "u32 round trip of {text}");
        }
    }

    #[test]
    fn address_u32_is_big_endian_like_boost() {
        // Boost.Asio's to_ulong(): 1.2.3.4 is 0x01020304 on every host.
        let address = Address::from_string("1.2.3.4").unwrap();
        assert_eq!(address.to_u32(), 0x0102_0304);
        assert_eq!(Address::from_u32(0x0102_0304), address);
        // and the numeric constructor: address(100) is 0.0.0.100.
        assert_eq!(Address::from_u32(100).to_string(), "0.0.0.100");
    }

    #[test]
    fn address_classification() {
        let cases = [
            ("10.0.0.1", true, false, false, false),
            ("172.16.0.1", true, false, false, false),
            ("172.15.0.1", false, false, false, true),
            ("192.168.1.1", true, false, false, false),
            ("169.254.1.1", true, false, false, false),
            ("127.0.0.1", false, false, true, false),
            ("224.0.0.1", false, true, false, false),
            ("239.255.255.255", false, true, false, false),
            ("240.0.0.1", false, false, false, true),
            ("8.8.8.8", false, false, false, true),
        ];
        for (text, private, multicast, loopback, public) in cases {
            let address = Address::from_string(text).unwrap();
            assert_eq!(address.is_private_address(), private, "private {text}");
            assert_eq!(address.is_multicast_address(), multicast, "multicast {text}");
            assert_eq!(address.is_loopback_address(), loopback, "loopback {text}");
            assert_eq!(address.is_public_address(), public, "public {text}");
        }
    }

    #[test]
    fn address_rejects_bad_text() {
        assert!(Address::from_string("300.0.0.1").is_err());
        assert!(Address::from_string("1.2.3").is_err());
        assert!(Address::from_string("").is_err());
        assert!(Address::from_string("::1").is_err());
    }

    #[test]
    fn endpoint_round_trips() {
        let endpoint = Endpoint::from_string("192.168.1.2:8080").unwrap();
        assert_eq!(endpoint.address(), Address::from_string("192.168.1.2").unwrap());
        assert_eq!(endpoint.port(), 8080);
        assert_eq!(endpoint.to_string(), "192.168.1.2:8080");
        assert_eq!(endpoint.socket_addr().to_string(), "192.168.1.2:8080");
        assert_eq!(Endpoint::try_from(endpoint.socket_addr()).unwrap(), endpoint);
    }

    #[test]
    fn endpoint_parsing_boundaries() {
        assert_eq!(Endpoint::from_string("0.0.0.0:0").unwrap().port(), 0);
        assert_eq!(Endpoint::from_string("0.0.0.0:65535").unwrap().port(), 65535);
        assert!(Endpoint::from_string("0.0.0.0:65536").is_err());
        assert!(Endpoint::from_string("0.0.0.0").is_err());
        assert!(Endpoint::from_string("0.0.0.0:").is_err());
        assert!(Endpoint::from_string(":80").is_err());
        // Only the first colon splits: the rest belongs to the port.
        assert!(Endpoint::from_string("127.0.0.1:80:90").is_err());
    }

    #[test]
    fn endpoint_ordering_matches_cpp() {
        // Address first, port second.
        let a = Endpoint::from_string("10.0.0.1:9000").unwrap();
        let b = Endpoint::from_string("10.0.0.2:1").unwrap();
        assert!(a < b);
        let c = Endpoint::from_string("10.0.0.1:1").unwrap();
        assert!(c < a);
        let mut sorted = vec![b, a, c];
        sorted.sort();
        assert_eq!(sorted, vec![c, a, b]);
    }
}
