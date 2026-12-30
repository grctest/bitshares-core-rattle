//! Ports of `libraries/fc/tests/network/ip_tests.cpp`,
//! `libraries/fc/tests/network/tcp_tests.cpp`,
//! `libraries/fc/tests/io/tcp_test.cpp` and
//! `libraries/fc/tests/network/http/websocket_test.cpp`, plus the
//! `ws_test_server`/`ws_test_client` programs.
//!
//! Boost suites `fc_network` (`ip_address_test`, `ip_endpoint_test`,
//! `tcp_server_reuse_address_test`, `websocket_test`,
//! `websocket_test_with_proxy_header`) and `tcp_tests` (`tcpconstructor_test`,
//! `number_threads_test`, `default_number_threads_test`).
//!
//! ## The numeric form of an IP address
//!
//! In the C++, `fc::ip::address(100U)` is `0.0.0.100`: the integer is the
//! big-endian reading of the octets (`address_v4::to_ulong()`), and
//! `uint32_t(address)` gives it back. `platform-net` matches this convention
//! (`1.2.3.4` is `0x01020304`), so the numeric C++ checks run as written.

use std::io::Write;
use std::net::TcpStream;
use std::thread;
use std::time::Duration;

use platform_net::http::{Connection as HttpConnection, Header, Headers};
use platform_net::ip::{Address, Endpoint};
use platform_net::tcp_socket::{TcpServer, TcpSocket};
use platform_net::websocket::{Message, WebSocket};

/// How long a blocking socket operation may take before the test fails.
const TEST_TIMEOUT: Duration = Duration::from_secs(20);

#[test]
fn ip_address_test() {
    let local_ips = ["127.0.0.1", "127.20.30.40"];
    let multicast_ips = ["224.88.77.66", "239.11.23.45"];
    let private_ips = ["10.2.3.4", "169.254.7.9", "192.168.5.6", "172.30.8.10"];
    let public_ips = ["2.3.4.55", "200.100.50.25"];
    let bad_ips = ["some_string", "2.300.4.55", "200:100.50.25.1"];

    for ip_str in local_ips {
        let ip = Address::from_string(ip_str).unwrap();
        assert!(ip.is_loopback_address());
        assert!(!ip.is_multicast_address());
        assert!(!ip.is_private_address());
        assert!(!ip.is_public_address());
    }
    for ip_str in multicast_ips {
        let ip = Address::from_string(ip_str).unwrap();
        assert!(!ip.is_loopback_address());
        assert!(ip.is_multicast_address());
        assert!(!ip.is_private_address());
        assert!(!ip.is_public_address());
    }
    for ip_str in private_ips {
        let ip = Address::from_string(ip_str).unwrap();
        assert!(!ip.is_loopback_address());
        assert!(!ip.is_multicast_address());
        assert!(ip.is_private_address());
        assert!(!ip.is_public_address());
    }
    for ip_str in public_ips {
        let ip = Address::from_string(ip_str).unwrap();
        assert!(!ip.is_loopback_address());
        assert!(!ip.is_multicast_address());
        assert!(!ip.is_private_address());
        assert!(ip.is_public_address());
    }
    for ip_str in bad_ips {
        // BOOST_CHECK_THROW( fc::ip::address( ip_str ).is_public_address(), ..)
        assert!(Address::from_string(ip_str).is_err());
        // BOOST_CHECK_THROW( ip = ip_str, fc::exception );
        assert!(Address::from_string(ip_str).is_err());
    }

    // The numeric block, now matching Boost.Asio's big-endian convention.
    let ip1 = Address::new(100);
    let ip2 = Address::from_u32(100);
    assert_eq!(ip1, ip2);
    assert_eq!(ip1.to_u32(), 100u32);
    assert_eq!(ip1.to_string(), "0.0.0.100");
}

#[test]
fn ip_address_numeric_conversion_test() {
    let ip1 = Address::new(100);
    let ip3 = Address::from_string("0.0.0.100").unwrap();
    let ip4 = Address::from_string("0.0.0.100").unwrap();
    let ip5 = Address::from_string("100.0.0.0").unwrap();

    assert_eq!(ip1, ip3); // C++: BOOST_CHECK( ip1 == ip3 )
    assert_eq!(ip1, ip4); // C++: BOOST_CHECK( ip1 == ip4 )
    assert_ne!(ip1, ip5); // C++: BOOST_CHECK( ip1 != ip5 )
    assert_eq!(ip1.to_string(), String::from("0.0.0.100"));
}

#[test]
fn ip_endpoint_test() {
    let ip100 = Address::from_string("0.0.0.100").unwrap();

    let ep5_str = "1.2.3.4:567";
    let ep5 = Endpoint::from_string(ep5_str).unwrap();
    assert_eq!(ep5.to_string(), ep5_str);

    // The C++ converts ep5 to a variant and back:
    //   fc::to_variant( ep5, v, 2 ); fc::from_variant( v, ep6, 2 );
    //   BOOST_CHECK( ep5 == ep6 );
    // platform-net has no variant conversion for Endpoint (no fc-base
    // dependency), so it is not ported.

    // The endpoint ordering that holds in the port: same address, ports
    // ascending.
    let ep3 = Endpoint::new(ip100, 101);
    let ep4 = Endpoint::new(ip100, 100);
    assert!(ep4 < ep3);
}

#[test]
fn ip_endpoint_numeric_conversion_test() {
    let ip100 = Address::from_string("0.0.0.100").unwrap();
    let ep1 = Endpoint::new(ip100, 100);
    let ep2 = Endpoint::from_u32(100, 100);
    let ep3 = Endpoint::from_u32(100, 101);
    let ep4 = Endpoint::from_u32(101, 100);

    assert_eq!(ep1, ep2); // C++: BOOST_CHECK( ep1 == ep2 )
    assert_ne!(ep1, ep3); // C++: BOOST_CHECK( ep1 != ep3 )
    assert!(ep1 < ep3); // C++: BOOST_CHECK( ep1 < ep3 )
    assert!(ep1 < ep4); // C++: BOOST_CHECK( ep1 < ep4 )
    assert!(ep3 < ep4); // C++: BOOST_CHECK( ep3 < ep4 )
}

#[test]
fn tcp_server_reuse_address_test() {
    for i in 0..=1u16 {
        for j in 0..=1u16 {
            let ep1 = Endpoint::from_string("0.0.0.0:0").unwrap();

            let mut server1 = TcpServer::new();
            if i == 0 {
                server1.set_reuse_address(true);
            }
            server1.listen_endpoint(ep1).unwrap();

            let port1 = server1.get_port().unwrap();
            let ep2 = Endpoint::from_string(&format!("0.0.0.0:{port1}")).unwrap();
            let ep3 = Endpoint::from_string(&format!("127.0.0.1:{port1}")).unwrap();

            let mut server2a = TcpServer::new();
            if j == 0 {
                server2a.set_reuse_address(true);
            }
            assert!(server2a.listen_endpoint(ep2).is_err());

            let mut server3a = TcpServer::new();
            if j == 0 {
                server3a.set_reuse_address(true);
            }
            assert!(server3a.listen_endpoint(ep3).is_err());
        }
    }
}

#[test]
fn tcpconstructor_test() {
    // Running this through valgrind showed a leak in the C++ destructor; the
    // port has no such leak and no assertion either.
    let _socket = TcpSocket::new();
}

/// `tcp_tests/number_threads_test`: the thread count can be controlled from
/// outside.
#[test]
fn number_threads_test() {
    use platform_net::asio;

    let _guard = asio::test_lock();
    // Erase leftovers from previous tests (the C++ `reset_num_threads`).
    asio::reset_num_threads();

    asio::set_num_threads(12).unwrap();

    let my_class = asio::DefaultIoServiceScope::new();

    assert_eq!(12, my_class.get_num_threads());
}

/// `tcp_tests/default_number_threads_test`: with no configured count, the
/// scope chooses one that is greater than one.
#[test]
fn default_number_threads_test() {
    use platform_net::asio;

    let _guard = asio::test_lock();
    asio::reset_num_threads();

    let my_class = asio::DefaultIoServiceScope::new();

    asio::default_io_service();

    assert!(my_class.get_num_threads() > 1);
}

// The port keeps the count in `platform_net::asio`, over the same worker-pool
// shape as `fc::asio::default_io_service_scope`; see that module for what
// differs (there is no asio event loop, since the sockets are blocking).

// ---------------------------------------------------------------------------
// websocket_test.cpp
//
// The C++ server runs on fc fibers and delivers messages through callbacks;
// the port is synchronous, so the server below is a thread and the client
// blocks in `recv` instead of sleeping for 100 ms. The C++ server also
// dispatches non-Upgrade requests to `on_http_handler`; the port's
// `WebSocket::accept` rejects them, so the test server peeks at the head and
// hands plain HTTP connections to platform-net's HTTP connection, as the C++
// server did.
//
// The C++ `ws_test_server`/`ws_test_client` programs are the same transport
// with no BOOST cases, so they are not ported as tests.

/// Peek at the HTTP head of `stream` without consuming it.
fn peek_http_head(stream: &TcpStream) -> String {
    let mut head = Vec::new();
    let mut buffer = [0u8; 512];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.peek(&mut buffer).expect("peek at the HTTP head");
        if read == 0 {
            break;
        }
        head.extend_from_slice(&buffer[..read]);
        assert!(head.len() < 16 * 1024, "HTTP head is too large");
    }
    String::from_utf8_lossy(&head).into_owned()
}

/// Serve one connection of the websocket test server.
///
/// `messages` is `Some(n)` for a WebSocket that echoes `n` text messages and
/// then closes, and `None` for the plain-HTTP fallback. `forward_header` is the
/// header the C++ server was constructed to look for.
fn serve_connection(
    server: &mut TcpServer,
    messages: Option<usize>,
    forward_header: Option<(&str, &str)>,
) {
    let mut accepted = TcpSocket::new();
    server.accept(&mut accepted).unwrap();
    let stream = accepted.take_stream().unwrap();
    stream.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
    stream.set_write_timeout(Some(TEST_TIMEOUT)).unwrap();

    let head = peek_http_head(&stream).to_ascii_lowercase();
    if head.contains("sec-websocket-key") {
        let mut socket = WebSocket::accept(stream).unwrap();
        socket.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
        if let Some((key, value)) = forward_header {
            assert_eq!(socket.get_request_header(key), Some(value));
            assert_eq!(socket.forwarded_remote_endpoint_string(key).unwrap(), value);
        } else {
            // Without the header it reverts to the remote endpoint.
            let peer = socket
                .forwarded_remote_endpoint_string("MyProxyHeaderKey")
                .unwrap();
            assert!(peer.starts_with("127.0.0.1:"), "{peer}");
        }
        for _ in 0..messages.unwrap() {
            match socket.recv().unwrap() {
                Message::Text(text) => socket.send_text(&format!("echo: {text}")).unwrap(),
                other => panic!("expected a text message, got {other:?}"),
            }
        }
        // The C++ called `s_conn->close(0, "test")`; 0 is not a valid RFC 6455
        // close code, so the port sends a normal closure with the same reason.
        socket.send_close(Some(1000), "test").unwrap();
        assert!(matches!(socket.recv().unwrap(), Message::Close(_)));
    } else {
        let mut connection = HttpConnection::new();
        *connection.get_socket() = TcpSocket::from_stream(stream);
        let request = connection.read_request().unwrap();
        if let Some((key, value)) = forward_header {
            assert_eq!(request.get_header(key), value);
        }
        let body = format!("http-echo: {}", String::from_utf8_lossy(&request.body));
        let reply = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        connection
            .get_socket()
            .write_all(reply.as_bytes())
            .unwrap();
    }
}

/// The shared body of `websocket_test` and `websocket_test_with_proxy_header`.
fn run_websocket_test(proxy_header: bool) {
    let mut server = TcpServer::new();
    server
        .listen_endpoint(Endpoint::from_string("127.0.0.1:0").unwrap())
        .unwrap();
    let port = server.get_port().unwrap();
    let forward_header = if proxy_header {
        Some(("MyProxyHeaderKey", "MyServer:8080"))
    } else {
        None
    };

    let handle = thread::spawn(move || {
        // First connection: two echoes, then the server closes it.
        serve_connection(&mut server, Some(2), forward_header);
        // Reconnect: one echo, then the server closes it.
        serve_connection(&mut server, Some(1), forward_header);
        // The HTTP fallback on the same listening port.
        serve_connection(&mut server, None, forward_header);
    });

    let url = format!("ws://127.0.0.1:{port}/");
    let mut headers = Headers::new();
    if proxy_header {
        headers.push(Header::new("MyProxyHeaderKey", "MyServer:8080"));
    }

    let mut client = WebSocket::connect_with_headers(&url, &[], &headers).unwrap();
    client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
    client.send_text("hello world").unwrap();
    assert_eq!(
        client.recv().unwrap(),
        Message::Text("echo: hello world".into())
    );
    client.send_text("again").unwrap();
    assert_eq!(client.recv().unwrap(), Message::Text("echo: again".into()));
    // The server closed the connection, so sending now fails.
    assert!(matches!(client.recv().unwrap(), Message::Close(_)));
    assert!(client.send_text("again").is_err());

    // Reconnect.
    let mut client = WebSocket::connect_with_headers(&url, &[], &headers).unwrap();
    client.set_read_timeout(Some(TEST_TIMEOUT)).unwrap();
    client.send_text("hello world").unwrap();
    assert_eq!(
        client.recv().unwrap(),
        Message::Text("echo: hello world".into())
    );
    assert!(matches!(client.recv().unwrap(), Message::Close(_)));

    // Testing on_http.
    let mut http_client = HttpConnection::new();
    http_client
        .connect_to(Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap())
        .unwrap();
    let reply = http_client
        .request(
            "POST",
            &format!("http://localhost:{port}"),
            "hello world again",
            &headers,
        )
        .unwrap();
    assert_eq!(200, reply.status);
    assert_eq!(reply.body, b"http-echo: hello world again".to_vec());

    assert!(client.send_text("again").is_err());
    // The server thread owns the listener; joining it closes the port.
    handle.join().unwrap();
    assert!(WebSocket::connect_with_headers(&url, &[], &headers).is_err());
}

#[test]
fn websocket_test() {
    run_websocket_test(false);
}

#[test]
fn websocket_test_with_proxy_header() {
    run_websocket_test(true);
}
