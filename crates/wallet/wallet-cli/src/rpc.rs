//! Wallet-side WebSocket/HTTP/TLS JSON-RPC listeners.
//!
//! Ports the `rpc-endpoint`, `rpc-http-endpoint` and `rpc-tls-endpoint`
//! servers of `programs/cli_wallet/main.cpp`. Each connection registers the
//! wallet API as API set 0, so an unqualified method call (or `call` with API
//! id 0) dispatches directly to [`crate::cli::WalletCli`]. The shell's command
//! handlers are reused for RPC calls, with the result captured before the CLI
//! formatter runs.

use std::cell::RefCell;
use std::io::{self, Read, Write};
use std::rc::Rc;
use std::time::Duration;

use fc_base::variant::Variant;
use platform_net::ip::Endpoint;
use platform_net::rpc::api_connection::{ApiConnection, ApiSetDispatcher};
use platform_net::rpc::state::RpcError;
use platform_net::rpc::websocket_api::{response_to_http_reply, WebSocketApiConnection};
use platform_net::tcp_socket::{TcpServer, TcpSocket};
use platform_net::tls::TlsAcceptor;
use platform_net::transport::Stream;
use platform_net::websocket::{
    accept_or_http, accept_tls_or_http, HandshakeRequest, Message, ServerHandshake, WebSocket,
};
use wallet_api::error::{WalletError, WalletResult};
use wallet_api::objects::MAX_DEPTH;
use wallet_api::remote::RemoteNode;

use crate::cli::WalletCli;
use crate::options::CliOptions;

/// How long a client may take to send its HTTP/WebSocket handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

fn is_would_block(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
    )
}

/// The API set dispatcher backed by the shared wallet CLI.
pub struct WalletRpcDispatcher<R: RemoteNode> {
    cli: Rc<RefCell<WalletCli<R>>>,
}

impl<R: RemoteNode> WalletRpcDispatcher<R> {
    /// Wrap the wallet shell the connection calls into.
    pub fn new(cli: Rc<RefCell<WalletCli<R>>>) -> Self {
        Self { cli }
    }

    fn call(&mut self, api_id: u32, method: &str, args: &[Variant]) -> Result<Variant, RpcError> {
        if api_id != 0 {
            return Err(RpcError::Assert(format!(
                "no wallet API set with id {api_id} is registered"
            )));
        }
        let result = self.cli.borrow_mut().execute_rpc(method, args);
        result.map_err(wallet_error_to_rpc)
    }
}

impl<R: RemoteNode> ApiSetDispatcher for WalletRpcDispatcher<R> {
    fn receive_call(
        &mut self,
        api_id: u32,
        method_name: &str,
        args: &[Variant],
    ) -> Result<Variant, RpcError> {
        self.call(api_id, method_name, args)
    }
}

fn wallet_error_to_rpc(error: WalletError) -> RpcError {
    match error {
        WalletError::InvalidArgument(message) if message.starts_with("Unknown command") => {
            RpcError::MethodNotFound(message)
        }
        WalletError::Canceled => RpcError::Assert("Canceled".to_string()),
        other => RpcError::Assert(other.to_string()),
    }
}

/// What one [`WalletRpcConnection::serve_once`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WalletConnectionState {
    /// A message was read and handled.
    Handled,
    /// Nothing was ready.
    Idle,
    /// The peer closed the connection.
    Closed,
}

/// One accepted wallet RPC connection.
pub struct WalletRpcConnection<R: RemoteNode + 'static> {
    websocket: WebSocket,
    api: WebSocketApiConnection<WalletRpcDispatcher<R>>,
}

impl<R: RemoteNode + 'static> WalletRpcConnection<R> {
    /// The underlying websocket.
    pub fn websocket(&self) -> &WebSocket {
        &self.websocket
    }

    /// Read one message if one is ready and answer it.
    pub fn serve_once(&mut self) -> io::Result<WalletConnectionState> {
        let mut probe = [0u8; 1];
        match self.websocket.stream().peek(&mut probe) {
            Ok(0) => return Ok(WalletConnectionState::Closed),
            Ok(_) => {}
            Err(error) if is_would_block(&error) => return Ok(WalletConnectionState::Idle),
            Err(error) => return Err(error),
        }
        match self.websocket.recv_auto() {
            Ok(Message::Text(text)) => {
                self.reply(&text)?;
                Ok(WalletConnectionState::Handled)
            }
            Ok(Message::Binary(data)) => {
                let text = String::from_utf8_lossy(&data).into_owned();
                self.reply(&text)?;
                Ok(WalletConnectionState::Handled)
            }
            Ok(Message::Ping(_)) | Ok(Message::Pong(_)) => {
                Ok(WalletConnectionState::Handled)
            }
            Ok(Message::Close(_)) => {
                let _ = self.websocket.send_close(None, "");
                Ok(WalletConnectionState::Closed)
            }
            Err(error) if is_would_block(&error) => Ok(WalletConnectionState::Idle),
            Err(error) => Err(error),
        }
    }

    fn reply(&mut self, text: &str) -> io::Result<()> {
        let response = self.api.on_message(text);
        if response.is_empty() {
            return Ok(());
        }
        let encoded = response
            .encode()
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error.to_string()))?;
        self.websocket.send_text(&encoded)
    }
}

/// One listening wallet RPC server.
pub struct WalletRpcServer<R: RemoteNode + 'static> {
    listener: TcpServer,
    cli: Rc<RefCell<WalletCli<R>>>,
    tls: Option<TlsAcceptor>,
}

impl<R: RemoteNode + 'static> WalletRpcServer<R> {
    /// Listen for WebSocket and plain HTTP JSON-RPC on `endpoint`.
    pub fn listen(cli: Rc<RefCell<WalletCli<R>>>, endpoint: Endpoint) -> io::Result<Self> {
        Self::listen_with(cli, endpoint, None)
    }

    /// Listen for TLS WebSocket and HTTPS JSON-RPC using `acceptor`.
    pub fn listen_tls(
        cli: Rc<RefCell<WalletCli<R>>>,
        endpoint: Endpoint,
        acceptor: TlsAcceptor,
    ) -> io::Result<Self> {
        Self::listen_with(cli, endpoint, Some(acceptor))
    }

    fn listen_with(
        cli: Rc<RefCell<WalletCli<R>>>,
        endpoint: Endpoint,
        tls: Option<TlsAcceptor>,
    ) -> io::Result<Self> {
        let mut listener = TcpServer::new();
        listener.listen_endpoint(endpoint)?;
        if let Some(listener) = listener.listener() {
            listener.set_nonblocking(true)?;
        }
        Ok(Self { listener, cli, tls })
    }

    /// The bound endpoint (useful with port 0).
    pub fn local_endpoint(&self) -> io::Result<Endpoint> {
        self.listener.get_local_endpoint()
    }

    /// Close the listener.
    pub fn close(&mut self) {
        self.listener.close();
    }

    /// Accept one connection, or `None` when nobody is waiting.
    pub fn accept_once(&mut self) -> io::Result<Option<WalletRpcConnection<R>>> {
        let mut socket = TcpSocket::new();
        match self.listener.accept(&mut socket) {
            Ok(()) => {}
            Err(error) if is_would_block(&error) => return Ok(None),
            Err(error) => return Err(error),
        }
        let stream = socket.take_stream().ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotConnected, "accepted socket has no stream")
        })?;
        stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
        let handshake = match &self.tls {
            Some(acceptor) => accept_tls_or_http(stream, acceptor, &[])?,
            None => accept_or_http(Stream::tcp(stream), &[])?,
        };
        let websocket = match handshake {
            ServerHandshake::WebSocket(websocket) => websocket,
            ServerHandshake::Http { stream, request } => {
                self.handle_http_request(stream, request)?;
                return Ok(None);
            }
        };
        let dispatcher = WalletRpcDispatcher::new(Rc::clone(&self.cli));
        let api = WebSocketApiConnection::new(ApiConnection::with_max_depth(
            dispatcher, MAX_DEPTH,
        ));
        let connection = WalletRpcConnection { websocket, api };
        connection.websocket.stream().set_nonblocking(true)?;
        Ok(Some(connection))
    }

    fn handle_http_request(
        &mut self,
        mut stream: Stream,
        request: HandshakeRequest,
    ) -> io::Result<()> {
        let length = match request.get_header("Content-Length") {
            Some(text) => text.trim().parse::<usize>().map_err(|_| {
                io::Error::new(io::ErrorKind::InvalidData, "invalid Content-Length")
            })?,
            None => 0,
        };
        if length >= 1024 * 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "HTTP request body is too large",
            ));
        }
        let mut body = vec![0u8; length];
        if length > 0 {
            stream.read_exact(&mut body)?;
        }
        let text = String::from_utf8_lossy(&body).into_owned();
        let dispatcher = WalletRpcDispatcher::new(Rc::clone(&self.cli));
        let mut api = WebSocketApiConnection::new(ApiConnection::with_max_depth(
            dispatcher, MAX_DEPTH,
        ));
        let response = api.on_message(&text);
        let reply = response_to_http_reply(&response);
        let body = reply.body_as_string.as_bytes();
        let reason = match reply.status {
            200 => "OK",
            201 => "Created",
            204 => "No Content",
            400 => "Bad Request",
            401 => "Not Authorized",
            404 => "Not Found",
            500 => "Internal Server Error",
            _ => "OK",
        };
        let head = format!(
            "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            reply.status,
            reason,
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        if !body.is_empty() {
            stream.write_all(body)?;
        }
        stream.flush()?;
        let _ = stream.shutdown(std::net::Shutdown::Both);
        Ok(())
    }
}


fn listen_plain<R: RemoteNode + 'static>(
    cli: &Rc<RefCell<WalletCli<R>>>,
    text: &str,
) -> WalletResult<WalletRpcServer<R>> {
    let endpoint = Endpoint::from_string(text).map_err(|error| {
        WalletError::InvalidArgument(format!("invalid RPC endpoint '{text}': {error}"))
    })?;
    Ok(WalletRpcServer::listen(Rc::clone(cli), endpoint)?)
}

/// All configured wallet RPC servers and their accepted connections.
pub struct WalletRpcService<R: RemoteNode + 'static> {
    servers: Vec<WalletRpcServer<R>>,
    connections: Vec<WalletRpcConnection<R>>,
    cli: Rc<RefCell<WalletCli<R>>>,
}

impl<R: RemoteNode + 'static> WalletRpcService<R> {
    /// Start the servers enabled by `rpc-endpoint`, `rpc-http-endpoint` and
    /// `rpc-tls-endpoint`, in the C++ startup order.
    pub fn start(cli: Rc<RefCell<WalletCli<R>>>, options: &CliOptions) -> WalletResult<Self> {
        let mut servers = Vec::new();
        if let Some(endpoint) = &options.rpc_endpoint {
            servers.push(listen_plain(&cli, endpoint)?);
        }
        if let Some(endpoint) = &options.rpc_tls_endpoint {
            let endpoint = Endpoint::from_string(endpoint).map_err(|error| {
                WalletError::InvalidArgument(format!("invalid TLS RPC endpoint: {error}"))
            })?;
            let acceptor = TlsAcceptor::new(&options.rpc_tls_certificate, "")?;
            servers.push(WalletRpcServer::listen_tls(
                Rc::clone(&cli),
                endpoint,
                acceptor,
            )?);
        }
        if let Some(endpoint) = &options.rpc_http_endpoint {
            servers.push(listen_plain(&cli, endpoint)?);
        }
        Ok(Self {
            servers,
            connections: Vec::new(),
            cli,
        })
    }

    /// The bound endpoints of the configured servers.
    pub fn local_endpoints(&self) -> io::Result<Vec<Endpoint>> {
        self.servers.iter().map(|server| server.local_endpoint()).collect()
    }

    /// Whether any listener was configured.
    pub fn is_empty(&self) -> bool {
        self.servers.is_empty()
    }

    /// The shared wallet shell.
    pub fn cli(&self) -> &Rc<RefCell<WalletCli<R>>> {
        &self.cli
    }

    /// Accept waiting clients and serve their pending messages.
    pub fn drive_once(&mut self) {
        for server in &mut self.servers {
            loop {
                match server.accept_once() {
                    Ok(Some(connection)) => self.connections.push(connection),
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
        }
        let mut keep = Vec::new();
        for mut connection in std::mem::take(&mut self.connections) {
            let mut closed = false;
            for _ in 0..16 {
                match connection.serve_once() {
                    Ok(WalletConnectionState::Handled) => {}
                    Ok(WalletConnectionState::Idle) => break,
                    Ok(WalletConnectionState::Closed) | Err(_) => {
                        closed = true;
                        break;
                    }
                }
            }
            if !closed {
                keep.push(connection);
            }
        }
        self.connections = keep;
    }

    /// Stop accepting and drop all clients.
    pub fn close(&mut self) {
        self.connections.clear();
        for server in &mut self.servers {
            server.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpStream;
    use std::sync::mpsc;
    use std::time::Instant;

    use fc_io::json;
    use wallet_api::fixture::FixtureNode;
    use wallet_api::wallet::WalletApi;
    use wallet_api::wallet_data::WalletData;

    use crate::options;

    fn rpc_cli() -> Rc<RefCell<WalletCli<FixtureNode>>> {
        let wallet = WalletApi::new(WalletData::default(), FixtureNode::new()).unwrap();
        Rc::new(RefCell::new(WalletCli::new(wallet)))
    }

    fn service(args: &[&str]) -> WalletRpcService<FixtureNode> {
        let argv: Vec<String> = std::iter::once("cli_wallet")
            .chain(args.iter().copied())
            .map(str::to_string)
            .collect();
        let mut options = options::parse(&argv).unwrap();
        if options.rpc_http_endpoint.is_none() {
            options.rpc_http_endpoint = Some("127.0.0.1:0".to_string());
        }
        WalletRpcService::start(rpc_cli(), &options).unwrap()
    }

    #[test]
    fn structured_calls_capture_raw_variants() {
        let cli = rpc_cli();
        let mut cli = cli.borrow_mut();
        let result = cli
            .execute_rpc("get_wallet_filename", &[])
            .expect("get_wallet_filename");
        assert!(matches!(result, Variant::String(_)));
        cli.execute_rpc(
            "set_password",
            &[Variant::String("secret".to_string())],
        )
        .unwrap();
        let is_new = cli.execute_rpc("is_new", &[]).unwrap();
        assert!(matches!(is_new, Variant::Bool(false)));
    }

    #[test]
    fn websocket_listener_serves_wallet_methods() {
        let mut service = service(&[]);
        let port = service.local_endpoints().unwrap()[0].port();
        let client = std::thread::spawn(move || -> Vec<String> {
            let mut ws = WebSocket::connect(&format!("ws://127.0.0.1:{port}"), &[]).unwrap();
            ws.send_text(r#"{"id":1,"method":"set_password","params":["pw"]}"#)
                .unwrap();
            let first = ws.recv_auto().unwrap().as_text().unwrap().to_string();
            ws.send_text(r#"{"id":2,"method":"is_new","params":[]}"#)
                .unwrap();
            let second = ws.recv_auto().unwrap().as_text().unwrap().to_string();
            ws.send_text(r#"{"id":3,"method":"no_such_method","params":[]}"#)
                .unwrap();
            let third = ws.recv_auto().unwrap().as_text().unwrap().to_string();
            ws.send_close(None, "").unwrap();
            vec![first, second, third]
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while !client.is_finished() {
            service.drive_once();
            assert!(Instant::now() < deadline, "websocket client timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
        let replies = client.join().unwrap();
        assert!(replies[0].contains(r#""result":null"#), "{}", replies[0]);
        assert!(replies[1].contains(r#""result":false"#), "{}", replies[1]);
        assert!(replies[2].contains("-32601"), "{}", replies[2]);
    }

    #[test]
    fn http_listener_returns_json_rpc_reply() {
        let mut service = service(&[]);
        let port = service.local_endpoints().unwrap()[0].port();
        let (sender, receiver) = mpsc::channel();
        let client = std::thread::spawn(move || {
            let body = r#"{"id":7,"method":"is_new","params":[]}"#;
            let request = format!(
                "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
            stream.write_all(request.as_bytes()).unwrap();
            let mut reply = String::new();
            stream.read_to_string(&mut reply).unwrap();
            sender.send(reply).unwrap();
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        let reply = loop {
            service.drive_once();
            if let Ok(reply) = receiver.try_recv() {
                break reply;
            }
            assert!(Instant::now() < deadline, "HTTP client timed out");
            std::thread::sleep(Duration::from_millis(2));
        };
        client.join().unwrap();
        assert!(reply.starts_with("HTTP/1.1 200 OK"), "{reply}");
        let body = reply.split("\r\n\r\n").nth(1).unwrap();
        let parsed = json::from_string(body).unwrap();
        let object = parsed.get_object().unwrap();
        assert_eq!(
            format!("{:?}", object.get("id")),
            format!("{:?}", Some(&Variant::Uint64(7)))
        );
        assert_eq!(
            format!("{:?}", object.get("result")),
            format!("{:?}", Some(&Variant::Bool(true)))
        );
    }
}
