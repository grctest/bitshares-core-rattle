//! Port of `libraries/fc/include/fc/log/gelf_appender.hpp` and
//! `libraries/fc/src/log/gelf_appender.cpp`.
//!
//! The appender turns a [`LogMessage`] into a GELF 1.1 JSON object (the
//! Graylog Extended Log Format), compresses it and sends it over UDP,
//! splitting payloads above 512 bytes into the GELF chunked framing.
//!
//! ## Deliberate differences
//!
//! - `fc::udp_socket` and `fc::ip::endpoint` become [`std::net::UdpSocket`]
//!   and [`std::net::SocketAddr`], resolved with
//!   [`std::net::ToSocketAddrs`].
//! - `fc::json::to_string` is [`Variant::to_json_string`] with the same
//!   `stringify_large_ints_and_doubles` formatting.
//! - `fc::zlib_compress` is [`platform_compress::zlib::compress`], backed by
//!   the bundled miniz C compressor with the same flags as the C++ (see
//!   `docs/TRUST_LEDGER.md` TL-0011), with the header rewritten to
//!   `0x78 0x9c` as the C++ does.
//! - The chunk message id is `platform_crypto::city::city_hash64`, the same
//!   CityHash64 the C++ uses, re-exported by `fc-crypto`.
//! - A socket or endpoint that cannot be opened is reported on standard
//!   error and the appender drops its messages, as in the C++ constructor.
//!
//! The JSON object is exposed as [`GelfAppender::to_gelf_message`] so its
//! shape can be checked without a socket.

use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;

use crate::exception::{LogLevel, LogMessage};
use crate::log::appender::{Appender, FromLogVariant, LogError};
use crate::variant::{FromVariant, OutputFormatting, ToVariant, Variant, VariantError};
use crate::variant_object::MutableVariantObject;

/// The largest UDP payload the C++ appender sends.
pub const MAX_PAYLOAD_SIZE: usize = 512;

/// GELF chunk header: magic (2) + message id (8) + sequence (1) + count (1).
pub const CHUNK_HEADER_LENGTH: usize = 12;

/// `gelf_appender::config`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GelfConfig {
    /// `host:port` of the GELF server.
    pub endpoint: String,
    /// The source name sent to the server.
    pub host: String,
    /// Depth limit when a message argument is serialized to JSON.
    pub max_object_depth: u32,
}

impl Default for GelfConfig {
    fn default() -> Self {
        GelfConfig {
            endpoint: "127.0.0.1:12201".to_string(),
            host: "fc".to_string(),
            max_object_depth: crate::log::FC_MAX_LOG_OBJECT_DEPTH,
        }
    }
}

impl FromVariant for GelfConfig {
    fn from_variant(value: &Variant, max_depth: u32) -> Result<Self, VariantError> {
        let object = value.get_object()?;
        let mut config = GelfConfig::default();
        if let Some(item) = object.get("endpoint") {
            config.endpoint = item.as_string()?;
        }
        if let Some(item) = object.get("host") {
            config.host = item.as_string()?;
        }
        if let Some(item) = object.get("max_object_depth") {
            config.max_object_depth = u32::from_variant(item, max_depth)?;
        }
        Ok(config)
    }
}

impl ToVariant for GelfConfig {
    fn to_variant(&self, _max_depth: u32) -> Result<Variant, VariantError> {
        let mut object = MutableVariantObject::new();
        object
            .set("endpoint", Variant::from(&self.endpoint))
            .set("host", Variant::from(&self.host))
            .set("max_object_depth", Variant::from(self.max_object_depth));
        Ok(Variant::Object(object.into_object()))
    }
}

/// `gelf_appender`.
pub struct GelfAppender {
    config: GelfConfig,
    endpoint: Option<SocketAddr>,
    socket: Option<Arc<UdpSocket>>,
}

impl GelfAppender {
    /// `gelf_appender(const config&)`: resolve the endpoint and open a socket.
    pub fn from_config(config: GelfConfig) -> Self {
        let mut endpoint = None;
        match config.endpoint.to_socket_addrs() {
            Ok(addresses) => {
                // The C++ takes `endpoints.back()`.
                endpoint = addresses.last();
                if endpoint.is_none() {
                    eprintln!(
                        "error opening GELF socket to endpoint {}: no address",
                        config.endpoint
                    );
                }
            }
            Err(error) => {
                eprintln!(
                    "error opening GELF socket to endpoint {}: {error}",
                    config.endpoint
                );
            }
        }
        let mut socket = None;
        if let Some(address) = endpoint {
            let bind_address = if address.is_ipv6() {
                "[::]:0"
            } else {
                "0.0.0.0:0"
            };
            match UdpSocket::bind(bind_address) {
                Ok(opened) => socket = Some(Arc::new(opened)),
                Err(error) => {
                    eprintln!(
                        "error opening GELF socket to endpoint {}: {error}",
                        config.endpoint
                    );
                }
            }
        }
        GelfAppender {
            config,
            endpoint,
            socket,
        }
    }

    /// `gelf_appender(const variant& args)`.
    pub fn from_variant(args: &Variant) -> Result<Self, LogError> {
        let config =
            <GelfConfig as FromVariant>::from_variant(args, crate::log::FC_MAX_LOG_OBJECT_DEPTH)?;
        Ok(GelfAppender::from_config(config))
    }

    /// The configuration this appender was built with.
    pub fn config(&self) -> &GelfConfig {
        &self.config
    }

    /// The resolved endpoint, if it resolved.
    pub fn endpoint(&self) -> Option<SocketAddr> {
        self.endpoint
    }

    /// The GELF JSON object for `message`, before serialization.
    pub fn to_gelf_message(&self, message: &LogMessage) -> Variant {
        gelf_message(&self.config, message)
    }

    /// `void log(const log_message& message)`.
    pub fn log(&self, message: &LogMessage) {
        let (Some(endpoint), Some(socket)) = (self.endpoint, self.socket.clone()) else {
            return;
        };
        let config = self.config.clone();
        let sync_config = config.clone();
        let job_message = message.clone();
        let job_socket = Arc::clone(&socket);
        let job = move || {
            send_gelf(&config, endpoint, &job_socket, &job_message);
        };
        if !crate::async_job::post_job(Box::new(job)) {
            send_gelf(&sync_config, endpoint, &socket, message);
        }
    }
}

fn gelf_message(config: &GelfConfig, message: &LogMessage) -> Variant {
    let context = message.get_context();
    let mut object = MutableVariantObject::new();
    object
        .set("version", Variant::from("1.1"))
        .set("host", Variant::String(config.host.clone()))
        .set(
            "short_message",
            Variant::String(crate::log::format_message(message, config.max_object_depth)),
        )
        .set(
            "timestamp",
            Variant::Double(context.timestamp as f64 / 1_000_000.0),
        )
        .set("level", Variant::Int64(gelf_level(context.level)));
    if !context.context.is_empty() {
        object.set("context", Variant::String(context.context.clone()));
    }
    object
        .set("_line", Variant::Uint64(context.line))
        .set("_file", Variant::String(context.file.clone()))
        .set("_method_name", Variant::String(context.method.clone()))
        .set("_thread_name", Variant::String(context.thread_name.clone()));
    if !context.task_name.is_empty() {
        object.set("_task_name", Variant::String(context.task_name.clone()));
    }
    Variant::Object(object.into_object())
}

fn send_gelf(
    config: &GelfConfig,
    endpoint: SocketAddr,
    socket: &UdpSocket,
    message: &LogMessage,
) {
    let gelf = gelf_message(config, message);
    let json = match gelf.to_json_string(
        OutputFormatting::StringifyLargeIntsAndDoubles,
        config.max_object_depth,
    ) {
        Ok(json) => json,
        Err(_) => "{\"level\":3,\"short_message\":\"ERROR while generating log message\"}"
            .to_string(),
    };
    let compressed = zlib_compress(json.as_bytes());
    debug_assert_eq!(&compressed[..2], &[0x78, 0x9c]);
    if compressed.len() <= MAX_PAYLOAD_SIZE {
        let _ = socket.send_to(&compressed, endpoint);
    } else {
        for packet in chunk_message(&compressed) {
            let _ = socket.send_to(&packet, endpoint);
        }
    }
}

impl Appender for GelfAppender {
    fn log(&self, message: &LogMessage) {
        GelfAppender::log(self, message);
    }
}

impl FromLogVariant for GelfAppender {
    fn from_log_variant(args: &Variant) -> Result<Self, LogError> {
        GelfAppender::from_variant(args)
    }
}

/// The GELF `level` for a log level: syslog severities, as the C++ switch.
pub fn gelf_level(level: LogLevel) -> i64 {
    match level {
        LogLevel::Debug => 7,
        LogLevel::Info => 6,
        LogLevel::Warn => 4,
        LogLevel::Error => 3,
        // These shouldn't be used in log messages; the C++ picks info.
        LogLevel::All | LogLevel::Off => 6,
    }
}

/// Split a compressed GELF payload into chunked UDP packets.
pub fn chunk_message(message: &[u8]) -> Vec<Vec<u8>> {
    let body_length = MAX_PAYLOAD_SIZE - CHUNK_HEADER_LENGTH;
    let total_number_of_packets = (message.len() + body_length - 1) / body_length;
    let message_id = message_id(message);
    let mut packets = Vec::with_capacity(total_number_of_packets);
    let mut bytes_sent = 0;
    let mut number_of_packets_sent = 0;
    while bytes_sent < message.len() {
        let bytes_to_send = (message.len() - bytes_sent).min(body_length);
        let mut packet = Vec::with_capacity(CHUNK_HEADER_LENGTH + bytes_to_send);
        // Magic number for a chunked message.
        packet.push(0x1e);
        packet.push(0x0f);
        packet.extend_from_slice(&message_id.to_le_bytes());
        packet.push(number_of_packets_sent as u8);
        packet.push(total_number_of_packets as u8);
        packet.extend_from_slice(&message[bytes_sent..bytes_sent + bytes_to_send]);
        packets.push(packet);
        number_of_packets_sent += 1;
        bytes_sent += bytes_to_send;
    }
    debug_assert_eq!(number_of_packets_sent, total_number_of_packets);
    packets
}

/// The 8-byte chunk message id: `fc::city_hash64`.
fn message_id(message: &[u8]) -> u64 {
    platform_crypto::city::city_hash64(message)
}

/// A default-compression zlib stream (`0x78 0x9c`).
///
/// Mirrors the C++ `gelf_appender::log`: compress with miniz (through
/// `platform_compress::zlib`), then force the miniz level-1/9 headers
/// (`0x01`/`0xda`) to `0x9c`.
pub fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut out = platform_compress::zlib::compress(data);
    out[0] = 0x78;
    out[1] = 0x9c;
    out
}

/// The zlib checksum.
pub use platform_compress::adler32::adler32;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exception::LogContext;

    fn message(level: LogLevel) -> LogMessage {
        let context = LogContext {
            level,
            file: "f.cpp".to_string(),
            line: 3,
            method: "m".to_string(),
            thread_name: "t".to_string(),
            task_name: String::new(),
            context: "ctx".to_string(),
            timestamp: 1_234_567_890,
            ..LogContext::default()
        };
        LogMessage::with_data(
            context,
            "hello ${x}",
            crate::exception::data(&[("x", Variant::from(1))]),
        )
    }

    fn appender() -> GelfAppender {
        GelfAppender::from_config(GelfConfig::default())
    }

    #[test]
    fn gelf_json_shape_matches_the_cpp() {
        let gelf = appender().to_gelf_message(&message(LogLevel::Info));
        let object = gelf.get_object().unwrap();
        assert_eq!(object.get("version").unwrap().as_string().unwrap(), "1.1");
        assert_eq!(object.get("host").unwrap().as_string().unwrap(), "fc");
        assert_eq!(
            object.get("short_message").unwrap().as_string().unwrap(),
            "hello 1"
        );
        let timestamp = object.get("timestamp").unwrap().as_double().unwrap();
        assert!((timestamp - 1234.56789).abs() < 1e-9, "{timestamp}");
        assert_eq!(object.get("level").unwrap().as_int64().unwrap(), 6);
        assert_eq!(object.get("context").unwrap().as_string().unwrap(), "ctx");
        assert_eq!(object.get("_line").unwrap().as_uint64().unwrap(), 3);
        assert_eq!(object.get("_file").unwrap().as_string().unwrap(), "f.cpp");
        assert_eq!(
            object.get("_method_name").unwrap().as_string().unwrap(),
            "m"
        );
        assert_eq!(
            object.get("_thread_name").unwrap().as_string().unwrap(),
            "t"
        );
        // An empty task name is omitted.
        assert!(object.get("_task_name").is_none());
        // The JSON is compact and keeps insertion order.
        let json = gelf
            .to_json_string(OutputFormatting::StringifyLargeIntsAndDoubles, 200)
            .unwrap();
        assert!(json.starts_with("{\"version\":\"1.1\",\"host\":\"fc\","));
        assert!(json.contains("\"short_message\":\"hello 1\""));
        assert!(json.contains("\"_line\":3"));
    }

    #[test]
    fn gelf_levels_match_the_cpp_switch() {
        assert_eq!(gelf_level(LogLevel::Debug), 7);
        assert_eq!(gelf_level(LogLevel::Info), 6);
        assert_eq!(gelf_level(LogLevel::Warn), 4);
        assert_eq!(gelf_level(LogLevel::Error), 3);
        assert_eq!(gelf_level(LogLevel::All), 6);
        assert_eq!(gelf_level(LogLevel::Off), 6);
        let object = appender()
            .to_gelf_message(&message(LogLevel::Error))
            .get_object()
            .unwrap()
            .get("level")
            .unwrap()
            .clone();
        assert_eq!(object.as_int64().unwrap(), 3);
    }

    #[test]
    fn task_name_is_included_when_present() {
        let original = message(LogLevel::Warn);
        let mut context = original.get_context().clone();
        context.task_name = "a task".to_string();
        let msg = LogMessage::with_data(context, original.get_format(), original.get_data().clone());
        let gelf = appender().to_gelf_message(&msg);
        assert_eq!(
            gelf.get_object()
                .unwrap()
                .get("_task_name")
                .unwrap()
                .as_string()
                .unwrap(),
            "a task"
        );
    }

    #[test]
    fn config_from_variant() {
        let mut object = MutableVariantObject::new();
        object
            .set("endpoint", Variant::from("localhost:1234"))
            .set("host", Variant::from("my-host"))
            .set("max_object_depth", Variant::from(5));
        let config =
            <GelfConfig as FromVariant>::from_variant(&Variant::Object(object.into_object()), 200)
                .unwrap();
        assert_eq!(config.endpoint, "localhost:1234");
        assert_eq!(config.host, "my-host");
        assert_eq!(config.max_object_depth, 5);

        let round_trip = config.to_variant(200).unwrap();
        let restored = <GelfConfig as FromVariant>::from_variant(&round_trip, 200).unwrap();
        assert_eq!(restored, config);

        // Defaults are the C++ member initializers.
        let default = <GelfConfig as FromVariant>::from_variant(
            &Variant::Object(crate::variant_object::VariantObject::new()),
            200,
        )
        .unwrap();
        assert_eq!(default.endpoint, "127.0.0.1:12201");
        assert_eq!(default.host, "fc");
        assert_eq!(default.max_object_depth, 200);
    }

    #[test]
    fn endpoint_resolves_and_bad_endpoints_are_disabled() {
        let good = GelfAppender::from_config(GelfConfig::default());
        assert!(good.endpoint().is_some());
        let bad = GelfAppender::from_config(GelfConfig {
            endpoint: "not a valid endpoint".to_string(),
            ..GelfConfig::default()
        });
        assert!(bad.endpoint().is_none());
        // Logging without an endpoint is a no-op.
        bad.log(&message(LogLevel::Info));
    }

    #[test]
    fn zlib_streams_round_trip_and_compress() {
        let long = "x".repeat(100_000);
        for text in ["", "hello", long.as_str()] {
            let compressed = zlib_compress(text.as_bytes());
            assert_eq!(&compressed[..2], &[0x78, 0x9c]);
            assert_eq!(
                platform_compress::zlib::decompress(&compressed).unwrap(),
                text.as_bytes()
            );
        }
        let compressed = zlib_compress(&vec![7u8; 70_000]);
        assert_eq!(
            platform_compress::zlib::decompress(&compressed).unwrap(),
            vec![7u8; 70_000]
        );
        assert!(
            compressed.len() < 1_000,
            "repetitive input was not compressed: {} bytes",
            compressed.len()
        );
    }

    #[test]
    fn chunk_ids_use_city_hash64() {
        let payload = b"0123456789abcdef";
        let expected = platform_crypto::city::city_hash64(payload);
        let packets = chunk_message(payload);
        assert_eq!(packets.len(), 1);
        let id = u64::from_le_bytes(packets[0][2..10].try_into().unwrap());
        assert_eq!(id, expected);
    }

    #[test]
    fn chunking_uses_the_gelf_framing() {
        let payload = vec![9u8; 1000];
        let packets = chunk_message(&payload);
        assert_eq!(packets.len(), 2);
        assert_eq!(packets[0][0], 0x1e);
        assert_eq!(packets[0][1], 0x0f);
        assert_eq!(packets[0][10], 0);
        assert_eq!(packets[0][11], 2);
        assert_eq!(packets[1][10], 1);
        assert_eq!(packets[1][11], 2);
        assert_eq!(&packets[0][2..10], &packets[1][2..10]);
        assert_eq!(packets[0].len(), MAX_PAYLOAD_SIZE);
        assert_eq!(packets[1].len(), CHUNK_HEADER_LENGTH + (1000 - 500));
        let mut joined = Vec::new();
        for packet in &packets {
            joined.extend_from_slice(&packet[CHUNK_HEADER_LENGTH..]);
        }
        assert_eq!(joined, payload);
        // A payload that fits is not chunked.
        assert_eq!(chunk_message(&payload[..500]).len(), 1);
    }

    fn hex(bytes: &[u8]) -> String {
        let mut out = String::new();
        for byte in bytes {
            out.push_str(&format!("{byte:02x}"));
        }
        out
    }

    fn golden_long_payload() -> String {
        let alphabet = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        let mut state: u32 = 123_456_789;
        (0..2_000)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                alphabet[((state >> 16) as usize) % alphabet.len()] as char
            })
            .collect()
    }

    fn golden_long_message() -> LogMessage {
        let context = LogContext {
            level: LogLevel::Warn,
            file: "f.cpp".to_string(),
            line: 3,
            method: "m".to_string(),
            thread_name: "t".to_string(),
            task_name: String::new(),
            context: "ctx".to_string(),
            timestamp: 1_234_567_890,
            ..LogContext::default()
        };
        LogMessage::with_data(
            context,
            "long ${p}",
            crate::exception::data(&[("p", Variant::String(golden_long_payload()))]),
        )
    }

    const GOLDEN_SHORT_JSON: &str = concat!(
        "{\"version\":\"1.1\",\"host\":\"fc\",\"short_message\":\"hello 1\",",
        "\"timestamp\":\"1234.56789000000003398\",\"level\":6,\"context\":\"ctx\",",
        "\"_line\":3,\"_file\":\"f.cpp\",\"_method_name\":\"m\",\"_thread_name\":\"t\"}"
    );
    const GOLDEN_SHORT_COMPRESSED_HEX: &str = concat!(
        "789c3d8cdb0ac2300c865f45723d86b33ab7bd4c2935b5859e68c31888ef6e02b25cfdf9fec307766c3d",
        "940c1b4ce30403f8d2891f6759775f1ae984bd9b3732f41863b9488a025332a94aefa6eee3637e2eeb",
        "f57f4aad0b8722ee18619b07b025131eb26be96047c7907950b17221cab41b6dade224245f5e3a9b2438",
        "0922dfd09c88e0fb037b213707"
    );

    #[test]
    fn gelf_short_message_matches_the_cpp_json_and_miniz_golden() {
        let message = message(LogLevel::Info);
        let gelf = appender().to_gelf_message(&message);
        let json = gelf
            .to_json_string(OutputFormatting::StringifyLargeIntsAndDoubles, 200)
            .unwrap();
        assert_eq!(json, GOLDEN_SHORT_JSON);
        let compressed = zlib_compress(json.as_bytes());
        assert_eq!(hex(&compressed), GOLDEN_SHORT_COMPRESSED_HEX);
        // The header rewrite and round trip match the C++ GELF flow.
        assert_eq!(&compressed[..2], &[0x78, 0x9c]);
        assert_eq!(
            platform_compress::zlib::decompress(&compressed).unwrap(),
            json.as_bytes()
        );
    }

    #[test]
    fn gelf_long_message_matches_the_cpp_chunked_golden() {
        let message = golden_long_message();
        let gelf = appender().to_gelf_message(&message);
        let json = gelf
            .to_json_string(OutputFormatting::StringifyLargeIntsAndDoubles, 200)
            .unwrap();
        // The exact ordering/format matches fc::json::to_string on the C++
        // mutable_variant_object (including the quoted fixed-precision double).
        let expected_json = format!(
            "{{\"version\":\"1.1\",\"host\":\"fc\",\"short_message\":\"long {}\",\"timestamp\":\"1234.56789000000003398\",\"level\":4,\"context\":\"ctx\",\"_line\":3,\"_file\":\"f.cpp\",\"_method_name\":\"m\",\"_thread_name\":\"t\"}}",
            golden_long_payload()
        );
        assert_eq!(json, expected_json);
        let compressed = zlib_compress(json.as_bytes());
        assert_eq!(compressed.len(), 1_673);
        assert_eq!(
            hex(&platform_crypto::sha256::Sha256::digest(&compressed)),
            "7fdf1bf7ee41b48572363d3492b974d1ee99e17adea361568d81051c16b0cb06"
        );
        let packets = chunk_message(&compressed);
        assert_eq!(packets.len(), 4);
        let expected_id: u64 = 14_113_957_827_220_780_580;
        let mut joined = Vec::new();
        for (index, packet) in packets.iter().enumerate() {
            assert_eq!(packet[0], 0x1e);
            assert_eq!(packet[1], 0x0f);
            assert_eq!(u64::from_le_bytes(packet[2..10].try_into().unwrap()), expected_id);
            assert_eq!(usize::from(packet[10]), index);
            assert_eq!(usize::from(packet[11]), 4);
            assert!(packet.len() <= MAX_PAYLOAD_SIZE);
            joined.extend_from_slice(packet);
        }
        assert_eq!(
            hex(&platform_crypto::sha256::Sha256::digest(&joined)),
            "e05a9fa820a76434b35aeed9975baa8bf16c921d96246013760f93f154f40fa8"
        );
    }

    #[test]
    fn gelf_sends_golden_datagrams_over_udp() {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
            .unwrap();
        let endpoint = socket.local_addr().unwrap().to_string();
        let appender = GelfAppender::from_config(GelfConfig {
            endpoint,
            host: "fc".to_string(),
            ..GelfConfig::default()
        });
        let mut buffer = [0u8; 2048];
        appender.log(&message(LogLevel::Info));
        let (length, _) = socket.recv_from(&mut buffer).unwrap();
        assert_eq!(hex(&buffer[..length]), GOLDEN_SHORT_COMPRESSED_HEX);

        appender.log(&golden_long_message());
        let mut packets = Vec::new();
        for _ in 0..4 {
            let (length, _) = socket.recv_from(&mut buffer).unwrap();
            packets.push(buffer[..length].to_vec());
        }
        let mut joined = Vec::new();
        for (index, packet) in packets.iter().enumerate() {
            assert_eq!(packet[0], 0x1e);
            assert_eq!(packet[1], 0x0f);
            assert_eq!(usize::from(packet[10]), index);
            assert_eq!(usize::from(packet[11]), 4);
            joined.extend_from_slice(packet);
        }
        assert_eq!(
            hex(&platform_crypto::sha256::Sha256::digest(&joined)),
            "e05a9fa820a76434b35aeed9975baa8bf16c921d96246013760f93f154f40fa8"
        );
    }
}
