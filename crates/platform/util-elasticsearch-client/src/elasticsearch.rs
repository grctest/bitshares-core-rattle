//! Port of `libraries/utilities/elasticsearch.cpp` and
//! `libraries/utilities/include/graphene/utilities/elasticsearch.hpp`.
//!
//! Two halves are ported here:
//!
//! * [`EsClient`] with its transport [`CurlWrapper`], the `es_client` /
//!   `detail::curl_wrapper` pair. The C++ transport is libcurl; this port uses
//!   [`platform_net::http::Connection`] over [`platform_net::tcp_socket`].
//! * [`EsDataAdaptor`], which reshapes an operation object into the redundant
//!   string/object form that the Elasticsearch plugins index.
//!
//! ## Behaviour kept
//!
//! * The request methods are the C++ curl options' effective methods
//!   ([`HttpRequestMethod::effective_method`]): `GET`, `POST`, `PUT`,
//!   `DELETE`, `PATCH`, `OPTIONS`, and `HEAD` really sent as `GET`.
//! * `Content-Type: application/json`, `User-Agent: bitshares-core/6.1` and,
//!   when `auth` is non-empty, the Basic authorization header that curl built
//!   from `CURLOPT_USERPWD`.
//! * URLs are built by plain concatenation (`base_url + path`), with no
//!   escaping, exactly as in the C++.
//! * The status handling of [`EsClient::check_status`], [`EsClient::del`],
//!   [`EsClient::get`], [`EsClient::query`], [`EsClient::get_version`],
//!   [`EsClient::send_bulk`] and `handle_bulk_response`.
//! * No timeouts and no retries: the C++ sets neither, so neither does the
//!   port.
//! * Transport failures are not errors: the C++ ignored
//!   `curl_easy_perform`'s return value, so a failed transfer produced code 0
//!   and an empty body. [`CurlWrapper::request`] does the same. One edge case
//!   differs: curl could leave a partial body from a transfer that failed
//!   after some bytes arrived, while the port reports an empty body.
//!
//! ## Deferred
//!
//! * **TLS.** curl was configured for TLS 1.2, but `std` and `platform-net`
//!   have no TLS provider, so only `http://` URLs can be fetched. A
//!   `https://` URL fails like any other transport error (code 0, empty
//!   body), which is what a curl without a working TLS backend would report.
//! * **Query strings in the URL.** `platform_net::http::Connection` sends only
//!   the URL path, not its query string. The C++ curl sent the query. The
//!   Elasticsearch callers in this tree use plain paths, so the port does not
//!   paper over the gap.
//! * **The `Host` header** written by `platform_net` omits a non-default port,
//!   while curl included it.
//! * **Chunked responses** are not decoded, because `platform_net`'s HTTP
//!   layer reads a `Content-Length` body only. Elasticsearch replies carry a
//!   `Content-Length`.
//! * **Logging** is written with `eprintln!` instead of `fc::logger`, keeping
//!   the message text of the `ilog`/`wlog`/`elog` call sites.
//! * `init_curl`'s `FC_THROW("Unable to init cURL")` and the header
//!   `FC_ASSERT` have no counterpart: the std transport cannot fail to
//!   initialise, so [`Error`] does not carry those cases.
//!
//! ## Errors
//!
//! The C++ throws `fc::exception`s (and lets `fc::json` and `fc::variant`
//! throw their own). They become [`Error`], whose cases stay distinguishable:
//! a non-200 [`EsClient::get_version`] reply, a JSON failure, a variant cast
//! failure and an `FC_ASSERT` failure.

use std::error::Error as StdError;
use std::fmt;
use std::io;

use fc_base::variant::{Variant, VariantError, Variants};
use fc_base::variant_object::{MutableVariantObject, VariantObject};
use fc_crypto::base64;
use fc_io::json;
use platform_net::http::{Connection, Header, Headers};
use platform_net::ip::{Address, Endpoint};
use platform_net::resolve;
use platform_net::url::Url;

/// The user agent that `curl_wrapper` sets.
pub const USER_AGENT: &str = "bitshares-core/6.1";

/// The default HTTP port, used when the URL has none.
const DEFAULT_HTTP_PORT: u16 = 80;

/// A failed Elasticsearch client operation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The `FC_THROW` in `es_client::get_version` for a non-200 reply.
    HttpStatus {
        /// The response code.
        code: u16,
        /// The response body.
        message: String,
    },
    /// An `fc::json` parse or serialization failure.
    Json(json::Error),
    /// An `fc::variant` cast or lookup failure.
    Variant(VariantError),
    /// An `FC_ASSERT` failure, such as a malformed map or static-variant pair.
    Assert(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            // The C++ message, including its trailing space.
            Error::HttpStatus { code, message } => write!(
                f,
                "Error on es_client::get_version(): code = {code}, message = {message} "
            ),
            Error::Json(error) => write!(f, "{error}"),
            Error::Variant(error) => write!(f, "{error}"),
            Error::Assert(message) => write!(f, "{message}"),
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Error::Json(error) => Some(error),
            Error::Variant(error) => Some(error),
            _ => None,
        }
    }
}

impl From<json::Error> for Error {
    fn from(error: json::Error) -> Self {
        Error::Json(error)
    }
}

impl From<VariantError> for Error {
    fn from(error: VariantError) -> Self {
        Error::Variant(error)
    }
}

/// `detail::curl_wrapper::http_request_method`, with the C++ numeric values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HttpRequestMethod {
    /// `HTTP_GET` (0).
    Get = 0,
    /// `HTTP_POST` (1).
    Post = 1,
    /// `HTTP_HEAD` (2).
    Head = 2,
    /// `HTTP_PUT` (3).
    Put = 3,
    /// `HTTP_DELETE` (4).
    Delete = 4,
    /// `HTTP_PATCH` (5).
    Patch = 5,
    /// `HTTP_OPTIONS` (6).
    Options = 6,
}

impl HttpRequestMethod {
    /// The C++ `http_request_method_custom_str` entry: empty for GET, POST and
    /// HEAD, and the method name for the rest.
    pub fn custom_request(self) -> &'static str {
        match self {
            HttpRequestMethod::Get
            | HttpRequestMethod::Post
            | HttpRequestMethod::Head => "",
            HttpRequestMethod::Put => "PUT",
            HttpRequestMethod::Delete => "DELETE",
            HttpRequestMethod::Patch => "PATCH",
            HttpRequestMethod::Options => "OPTIONS",
        }
    }

    /// The method string the C++ curl options end up sending.
    ///
    /// `CURLOPT_CUSTOMREQUEST` wins when it is set. Otherwise `CURLOPT_POST`
    /// makes a POST and `CURLOPT_HTTPGET` makes a GET, and the C++ sets the
    /// latter for every method except POST and PUT. So HEAD, PATCH and OPTIONS
    /// go out as GET unless their custom request string is non-empty: HEAD is
    /// really a GET, while PATCH and OPTIONS keep their names.
    pub fn effective_method(self) -> &'static str {
        match self {
            HttpRequestMethod::Get | HttpRequestMethod::Head => "GET",
            HttpRequestMethod::Post => "POST",
            HttpRequestMethod::Put => "PUT",
            HttpRequestMethod::Delete => "DELETE",
            HttpRequestMethod::Patch => "PATCH",
            HttpRequestMethod::Options => "OPTIONS",
        }
    }

    /// Whether the C++ sets `CURLOPT_POSTFIELDS` (and so sends `query`).
    pub fn has_body(self) -> bool {
        matches!(self, HttpRequestMethod::Post | HttpRequestMethod::Put)
    }
}

/// `detail::curl_wrapper::http_response`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpResponse {
    /// The HTTP status, truncated to 16 bits like the C++ cast.
    pub code: u16,
    /// The response body.
    pub content: String,
}

impl HttpResponse {
    /// `http_response_code::HTTP_200`.
    pub const HTTP_200: u16 = 200;
    /// `http_response_code::HTTP_401`.
    pub const HTTP_401: u16 = 401;
    /// `http_response_code::HTTP_413`.
    pub const HTTP_413: u16 = 413;

    /// `http_response::is_200`.
    pub fn is_200(&self) -> bool {
        self.code == Self::HTTP_200
    }
}

/// `detail::curl_wrapper`: the HTTP transport.
///
/// The C++ wraps a long-lived libcurl easy handle. The port opens one
/// [`Connection`] per request, which is observably the same on the wire apart
/// from connection reuse. As documented on the module, transport errors are
/// swallowed into code 0 and an empty body, exactly as the C++ ignored
/// `curl_easy_perform`'s result.
#[derive(Clone, Debug, Default)]
pub struct CurlWrapper;

impl CurlWrapper {
    /// `curl_wrapper()`: nothing to initialise without libcurl.
    pub fn new() -> Self {
        CurlWrapper
    }

    /// `request(method, url, auth, query)`.
    pub fn request(
        &self,
        method: HttpRequestMethod,
        url: &str,
        auth: &str,
        query: &str,
    ) -> HttpResponse {
        match self.try_request(method, url, auth, query) {
            Ok(response) => response,
            // `curl_easy_perform`'s error was ignored: no status line means
            // code 0, and no bytes means an empty body.
            Err(_) => HttpResponse::default(),
        }
    }

    /// `get(url, auth)`.
    pub fn get(&self, url: &str, auth: &str) -> HttpResponse {
        self.request(HttpRequestMethod::Get, url, auth, "")
    }

    /// `del(url, auth)`.
    pub fn del(&self, url: &str, auth: &str) -> HttpResponse {
        self.request(HttpRequestMethod::Delete, url, auth, "")
    }

    /// `post(url, auth, query)`.
    pub fn post(&self, url: &str, auth: &str, query: &str) -> HttpResponse {
        self.request(HttpRequestMethod::Post, url, auth, query)
    }

    /// `put(url, auth, query)`.
    pub fn put(&self, url: &str, auth: &str, query: &str) -> HttpResponse {
        self.request(HttpRequestMethod::Put, url, auth, query)
    }

    fn try_request(
        &self,
        method: HttpRequestMethod,
        url: &str,
        auth: &str,
        query: &str,
    ) -> io::Result<HttpResponse> {
        let parsed = Url::parse(url).map_err(io::Error::from)?;
        if parsed.proto() != "http" {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                format!("unsupported URL scheme: {}", parsed.proto()),
            ));
        }
        let host = match parsed.host() {
            Some(host) if !host.is_empty() => host,
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "URL has no host",
                ))
            }
        };
        let port = parsed.port().unwrap_or(DEFAULT_HTTP_PORT);
        let endpoint = self.endpoint_for(host, port)?;

        let mut connection = Connection::new();
        connection.connect_to(endpoint)?;

        let mut headers = Headers::new();
        headers.push(Header::new("User-Agent", USER_AGENT));
        if !auth.is_empty() {
            // `CURLOPT_USERPWD`: curl sends Basic credentials. Without a
            // colon, curl treats the whole string as the user name and sends
            // an empty password.
            headers.push(Header::new("Authorization", basic_auth_header(auth)));
        }
        let body = if method.has_body() { query } else { "" };
        let reply = connection.request(method.effective_method(), url, body, &headers)?;

        Ok(HttpResponse {
            // static_cast<uint16_t>( long code ) in the C++.
            code: reply.status as u16,
            content: String::from_utf8_lossy(&reply.body).into_owned(),
        })
    }

    /// Resolve the URL authority to an IPv4 endpoint, as curl did.
    fn endpoint_for(&self, host: &str, port: u16) -> io::Result<Endpoint> {
        if let Ok(address) = Address::from_string(host) {
            return Ok(Endpoint::new(address, port));
        }
        let endpoints = resolve::resolve(host, port)?;
        endpoints.first().copied().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                format!("no IPv4 address for {host}"),
            )
        })
    }
}

/// `CURLOPT_USERPWD` plus curl's Basic encoding: `user:password`, with an
/// empty password when the credentials have no colon.
fn basic_auth_header(auth: &str) -> String {
    let credentials = if auth.contains(':') {
        auth.to_string()
    } else {
        format!("{auth}:")
    };
    format!("Basic {}", base64::encode(credentials.as_bytes()))
}

/// `detail::handle_bulk_response`.
fn handle_bulk_response(http_code: u16, curl_read_buffer: &str) -> Result<bool, Error> {
    if http_code == HttpResponse::HTTP_200 {
        // All good, but check errors in response.
        let j = json::from_string(curl_read_buffer)?;
        let errors = j.index_key("errors")?.as_bool()?;
        if errors {
            eprintln!("ES returned 200 but with errors: {curl_read_buffer}");
            return Ok(false);
        }
        return Ok(true);
    }

    if http_code == HttpResponse::HTTP_413 {
        eprintln!("413 error: Request too large. Can be low disk space. {curl_read_buffer}");
    } else if http_code == HttpResponse::HTTP_401 {
        eprintln!("401 error: Unauthorized. {curl_read_buffer}");
    } else {
        eprintln!("{http_code} error: {curl_read_buffer}");
    }
    Ok(false)
}

/// `es_client`: the Elasticsearch HTTP client.
#[derive(Clone, Debug)]
pub struct EsClient {
    base_url: String,
    auth: String,
    curl: CurlWrapper,
}

impl EsClient {
    /// `es_client::request_size_threshold`: call [`EsClient::send_bulk`] when
    /// pending data reaches this size.
    pub const REQUEST_SIZE_THRESHOLD: usize = 4 * 1024 * 1024; // 4MB

    /// `es_client(base_url, auth)`.
    pub fn new(base_url: &str, auth: &str) -> Self {
        EsClient {
            base_url: base_url.to_string(),
            auth: auth.to_string(),
            curl: CurlWrapper::new(),
        }
    }

    /// The configured base URL.
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The configured credentials, in curl's `user:password` form.
    pub fn auth(&self) -> &str {
        &self.auth
    }

    /// The C++ `base_url + path` concatenation, without any escaping.
    fn endpoint_url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    /// `check_status`: `GET <base_url>_nodes`, code ignored.
    pub fn check_status(&self) -> bool {
        let response = self.curl.get(&self.endpoint_url("_nodes"), &self.auth);
        !response.content.is_empty()
    }

    /// `get_version`: `GET <base_url>` and read `version.number`.
    pub fn get_version(&self) -> Result<String, Error> {
        let response = self.curl.get(&self.base_url, &self.auth);
        if !response.is_200() {
            return Err(Error::HttpStatus {
                code: response.code,
                message: response.content,
            });
        }
        let content = json::from_string(&response.content)?;
        Ok(content.index_key("version")?.index_key("number")?.as_string()?)
    }

    /// `check_version_7_or_above(bool& result) noexcept`.
    ///
    /// The C++ out-parameter becomes the return value. Any failure assumes
    /// version 7 or above, as the catch-all did.
    pub fn check_version_7_or_above(&self) -> bool {
        const VERSION_7: i32 = 7;
        match self.get_version() {
            Ok(es_version) => {
                eprintln!("ES version detected: {es_version}");
                let dot_pos = es_version.find('.');
                let major_text = match dot_pos {
                    Some(position) => &es_version[..position],
                    None => es_version.as_str(),
                };
                match stoi(major_text) {
                    Some(major) => major >= VERSION_7,
                    // std::stoi threw: the catch-all assumes 7 or above.
                    None => {
                        eprintln!("Unable to get ES version, assuming it is 7 or above");
                        true
                    }
                }
            }
            Err(_) => {
                eprintln!("Unable to get ES version, assuming it is 7 or above");
                true
            }
        }
    }

    /// `send_bulk`: POST the newline-joined lines plus a trailing newline to
    /// `<base_url>_bulk`.
    pub fn send_bulk(&self, bulk_lines: &[String]) -> Result<bool, Error> {
        let bulk_str = format!("{}\n", bulk_lines.join("\n"));
        let response = self.curl.post(&self.endpoint_url("_bulk"), &self.auth, &bulk_str);
        handle_bulk_response(response.code, &response.content)
    }

    /// `del`: `DELETE <base_url><path>`, code ignored.
    pub fn del(&self, path: &str) -> bool {
        !self.del_response(path).is_empty()
    }

    /// The raw body of a `DELETE`, for helpers that inspect ES errors.
    pub fn del_response(&self, path: &str) -> String {
        self.curl.del(&self.endpoint_url(path), &self.auth).content
    }

    /// `get`: `GET <base_url><path>`, code ignored.
    pub fn get(&self, path: &str) -> String {
        self.curl
            .get(&self.endpoint_url(path), &self.auth)
            .content
    }

    /// `query`: `POST <base_url><path>` with the JSON query, code ignored.
    pub fn query(&self, path: &str, query: &str) -> String {
        self.curl
            .post(&self.endpoint_url(path), &self.auth, query)
            .content
    }
}

/// `createBulk`: wrap an index header and one data line into the two lines of
/// a bulk request.
pub fn create_bulk(
    bulk_header: &MutableVariantObject,
    data: String,
) -> Result<Vec<String>, Error> {
    let mut bulk = Vec::new();
    let mut final_bulk_header = MutableVariantObject::new();
    final_bulk_header.set("index", bulk_header.as_variant());
    bulk.push(json::to_string(&final_bulk_header.as_variant())?);
    bulk.push(data);
    Ok(bulk)
}

/// `es_data_adaptor::data_type`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataType {
    /// `static_variant_type`.
    StaticVariant,
    /// `map_type`.
    Map,
    /// `array_type`: simple arrays, object arrays, static-variant arrays, or
    /// nested arrays.
    Array,
}

/// The fields stored both as a string array under their original name and as
/// an adapted object array under `_object`.
fn is_to_string_array_field(name: &str) -> bool {
    matches!(name, "account_auths" | "address_auths" | "key_auths")
}

/// `es_data_adaptor`'s `to_string_fields` map.
fn to_string_field_type(name: &str) -> Option<DataType> {
    match name {
        "parameters" => Some(DataType::Array), // committee proposals, current_fees.parameters
        "op" => Some(DataType::StaticVariant), // proposal_create_op.proposed_ops[*].op
        "proposed_ops" => Some(DataType::Array), // proposal_create_op.proposed_ops
        "operations" => Some(DataType::Array), // proposal_object.operations
        "initializer" => Some(DataType::StaticVariant), // for workers
        "policy" => Some(DataType::StaticVariant), // for vesting balances
        "predicates" => Some(DataType::Array), // for assert_operation
        "active_special_authority" => Some(DataType::StaticVariant), // for accounts
        "owner_special_authority" => Some(DataType::StaticVariant), // for accounts
        "htlc_preimage_hash" => Some(DataType::StaticVariant), // for HTLCs
        "argument" => Some(DataType::StaticVariant), // custom authority, restriction.argument
        "feeds" => Some(DataType::Map),          // asset_bitasset_data_object.feeds
        "acceptable_collateral" => Some(DataType::Map), // credit offers
        "acceptable_borrowers" => Some(DataType::Map), // credit offers
        "on_fill" => Some(DataType::Array),      // limit orders
        _ => None,
    }
}

/// `es_data_adaptor`: converts operation data to the shape indexed by ES.
pub struct EsDataAdaptor;

impl EsDataAdaptor {
    /// `adapt(const fc::variant_object& op, uint16_t max_depth)`.
    pub fn adapt(op: &VariantObject, max_depth: u16) -> Result<Variant, Error> {
        if max_depth == 0 {
            return Ok(Variant::String(json::to_string(&op.as_variant())?));
        }

        let mut o = MutableVariantObject::from(op);

        // The fields that keep a copy of their original array, under
        // `<name>_object`, after the array itself is converted.
        let mut original_arrays: Vec<(String, Variants)> = Vec::new();
        let mut keys_to_rename: Vec<String> = Vec::new();
        // The C++ mutates each entry in place, and `variant_object` allows
        // duplicate keys, so remember the new value by position.
        let mut replacements: Vec<Option<Variant>> = vec![None; o.size()];

        for index in 0..o.size() {
            let name = o.entries()[index].key().to_string();
            let element = o.entries()[index].value().clone();
            match element {
                Variant::Object(vo) => {
                    // transfer_operation.amount.amount
                    if vo.contains(&name) {
                        keys_to_rename.push(name);
                    }
                    replacements[index] = Some(Self::adapt(&vo, max_depth - 1)?);
                }
                Variant::Array(mut array) => {
                    if to_string_field_type(&name).is_some() {
                        // Make a backup (only if depth is sufficient) and
                        // convert to a string.
                        if max_depth > 1 {
                            original_arrays.push((name, array.clone()));
                        }
                        let text = json::to_string(&Variant::Array(array))?;
                        replacements[index] = Some(Variant::String(text));
                    } else {
                        // Make a backup (only if depth is sufficient) and
                        // adapt the original.
                        if is_to_string_array_field(&name) && max_depth > 1 {
                            original_arrays.push((name, array.clone()));
                        }
                        Self::in_situ_adapt(&mut array, max_depth - 1)?;
                        replacements[index] = Some(Variant::Array(array));
                    }
                }
                _ => {}
            }
        }
        for (entry, replacement) in o.iter_mut().zip(replacements) {
            if let Some(value) = replacement {
                entry.set(value);
            }
        }

        for key in keys_to_rename {
            // transfer_operation.amount
            let new_name = format!("{key}_");
            let value = o.index(&key)?.clone();
            o.set(new_name, value);
            o.erase(&key);
        }

        if o.contains("nonce") {
            let nonce = o.index("nonce")?.clone();
            o.set("nonce", Variant::String(nonce.as_string()?));
        }

        if o.contains("owner") && o.index("owner")?.is_string() {
            // vesting_balance_*_operation.owner
            let owner = o.index("owner")?.as_string()?;
            o.set("owner_", Variant::String(owner));
            o.erase("owner");
        }

        for (name, value) in original_arrays {
            let data_type = to_string_field_type(&name).unwrap_or(DataType::Map);
            let adapted = Self::adapt_variants(&value, data_type, max_depth - 1)?;
            o.set(format!("{name}_object"), adapted);
        }

        Ok(o.as_variant())
    }

    /// `adapt(const fc::variants& v, data_type type, uint16_t max_depth)`.
    ///
    /// The C++ overloads `adapt`; Rust cannot, so this one is named after its
    /// second parameter.
    pub fn adapt_variants(
        v: &Variants,
        data_type: DataType,
        max_depth: u16,
    ) -> Result<Variant, Error> {
        if data_type == DataType::StaticVariant {
            return Self::adapt_static_variant(v, max_depth);
        }

        // Map or array type.
        let mut vs: Variants = Vec::with_capacity(v.len());
        for item in v {
            match item {
                Variant::Array(array) => {
                    if data_type == DataType::Map {
                        vs.push(Self::adapt_map_item(array, max_depth)?);
                    } else {
                        // Assume it is a static_variant array.
                        vs.push(Self::adapt_static_variant(array, max_depth)?);
                    }
                }
                // Object array.
                Variant::Object(object) => vs.push(Self::adapt(object, max_depth)?),
                _ => eprintln!("Type of item is unexpected: {}", variant_text(item)),
            }
        }
        Ok(Variant::Array(vs))
    }

    /// `adapt_map_item(const fc::variants& v, uint16_t max_depth)`.
    pub fn adapt_map_item(v: &Variants, max_depth: u16) -> Result<Variant, Error> {
        if max_depth == 0 {
            return Ok(Variant::String(json::to_string(&Variant::Array(
                v.clone(),
            ))?));
        }

        if v.len() != 2 {
            return Err(Error::Assert("Internal error".to_string()));
        }
        let mut mv = MutableVariantObject::new();

        Self::extract_data_from_variant(&v[0], &mut mv, "key", max_depth)?;
        Self::extract_data_from_variant(&v[1], &mut mv, "data", max_depth)?;

        Ok(mv.as_variant())
    }

    /// `adapt_static_variant(const fc::variants& v, uint16_t max_depth)`.
    pub fn adapt_static_variant(v: &Variants, max_depth: u16) -> Result<Variant, Error> {
        if max_depth == 0 {
            return Ok(Variant::String(json::to_string(&Variant::Array(
                v.clone(),
            ))?));
        }

        if v.len() != 2 {
            return Err(Error::Assert("Internal error".to_string()));
        }
        let mut mv = MutableVariantObject::new();

        mv.set("which", v[0].clone());
        Self::extract_data_from_variant(&v[1], &mut mv, "data", max_depth)?;

        Ok(mv.as_variant())
    }

    /// `in_situ_adapt(fc::variants& v, uint16_t max_depth)`: update directly,
    /// no return.
    pub fn in_situ_adapt(v: &mut Variants, max_depth: u16) -> Result<(), Error> {
        for array_element in v.iter_mut() {
            if array_element.is_object() {
                let object = array_element.get_object()?.clone();
                *array_element = Self::adapt(&object, max_depth)?;
            } else if array_element.is_array() {
                if let Variant::Array(items) = array_element {
                    Self::in_situ_adapt(items, max_depth)?;
                }
            } else {
                let text = array_element.as_string()?;
                *array_element = Variant::String(text);
            }
        }
        Ok(())
    }

    /// `extract_data_from_variant(v, mv, prefix, max_depth)`: extract data
    /// from `v` into `mv`.
    pub fn extract_data_from_variant(
        v: &Variant,
        mv: &mut MutableVariantObject,
        prefix: &str,
        max_depth: u16,
    ) -> Result<(), Error> {
        if max_depth == 0 {
            return Err(Error::Assert("Internal error".to_string()));
        }
        if v.is_object() {
            let adapted = Self::adapt(v.get_object()?, max_depth - 1)?;
            mv.set(format!("{prefix}_object"), adapted);
        } else if v.is_int64() || v.is_uint64() {
            mv.set(format!("{prefix}_int"), v.clone());
        } else if v.is_bool() {
            mv.set(format!("{prefix}_bool"), v.clone());
        } else if v.is_string() {
            mv.set(
                format!("{prefix}_string"),
                Variant::String(v.get_string()?.to_string()),
            );
        } else {
            // Nulls and blobs, arrays and pairs, and static variants and maps
            // all become their JSON string.
            mv.set(
                format!("{prefix}_string"),
                Variant::String(json::to_string(v)?),
            );
        }
        Ok(())
    }
}

/// `fc::variant`'s string form for a log message: JSON for containers, the
/// scalar text otherwise.
fn variant_text(value: &Variant) -> String {
    if value.is_object() || value.is_array() {
        json::to_string(value)
            .unwrap_or_else(|_| "[\"ERROR_WHILE_CONVERTING_VALUE_TO_STRING\"]".to_string())
    } else {
        value.as_string().unwrap_or_default()
    }
}

/// `std::stoi`: skip whitespace, take an optional sign and digits, and ignore
/// trailing text. `None` where the C++ throws (no digits, or out of range).
fn stoi(text: &str) -> Option<i32> {
    let bytes = text.as_bytes();
    let mut index = 0;
    while index < bytes.len()
        && (bytes[index] == b' ' || (b'\t'..=b'\r').contains(&bytes[index]))
    {
        index += 1;
    }
    let mut negative = false;
    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        negative = bytes[index] == b'-';
        index += 1;
    }
    let digits_start = index;
    let mut value: i64 = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        value = value.checked_mul(10)?.checked_add((bytes[index] - b'0') as i64)?;
        index += 1;
    }
    if index == digits_start {
        return None;
    }
    let signed = if negative { -value } else { value };
    i32::try_from(signed).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use platform_net::http::{Connection as HttpConnection, Request};
    use platform_net::tcp_socket::TcpServer;
    use std::io::Write;
    use std::thread;

    fn loopback(port: u16) -> Endpoint {
        Endpoint::from_string(&format!("127.0.0.1:{port}")).unwrap()
    }

    /// One HTTP reply with a `Content-Length` body.
    fn reply(status: u16, body: &str) -> String {
        format!(
            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    /// A reply without a body and without `Content-Length`.
    fn empty_reply(status: u16) -> String {
        format!("HTTP/1.1 {status} X\r\n\r\n")
    }

    /// Serve one connection per reply, returning the port and the requests
    /// that arrived.
    fn serve(replies: Vec<String>) -> (u16, thread::JoinHandle<Vec<Request>>) {
        let mut server = TcpServer::new();
        server.listen_endpoint(loopback(0)).unwrap();
        let port = server.get_port().unwrap();
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for reply in replies {
                let mut connection = HttpConnection::new();
                server.accept(connection.get_socket()).unwrap();
                requests.push(connection.read_request().unwrap());
                connection
                    .get_socket()
                    .write_all(reply.as_bytes())
                    .unwrap();
                connection.get_socket().flush().unwrap();
            }
            requests
        });
        (port, handle)
    }

    fn client_for(port: u16, auth: &str) -> EsClient {
        EsClient::new(&format!("http://127.0.0.1:{port}/"), auth)
    }

    fn parse(text: &str) -> Variant {
        json::from_string(text).unwrap()
    }

    fn object(text: &str) -> VariantObject {
        parse(text).get_object().unwrap().clone()
    }

    fn array(text: &str) -> Variants {
        parse(text).get_array().unwrap().clone()
    }

    // ---- request construction -------------------------------------------

    #[test]
    fn post_request_carries_method_headers_auth_and_body() {
        let response_body = r#"{"acknowledged":true}"#;
        let (port, handle) = serve(vec![reply(200, response_body)]);
        let client = client_for(port, "user:pass");

        let query = r#"{"query":{"match_all":{}}}"#;
        let content = client.query("/_search", query);
        assert_eq!(content, response_body);

        let requests = handle.join().unwrap();
        assert_eq!(requests.len(), 1);
        let request = &requests[0];
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/_search");
        assert_eq!(request.domain, "127.0.0.1");
        assert_eq!(request.get_header("content-type"), "application/json");
        assert_eq!(request.get_header("user-agent"), USER_AGENT);
        // base64("user:pass")
        assert_eq!(request.get_header("authorization"), "Basic dXNlcjpwYXNz");
        assert_eq!(request.body, query.as_bytes());
    }

    #[test]
    fn get_and_delete_use_the_cpp_methods() {
        let (port, handle) = serve(vec![reply(200, "hello"), reply(200, "ack")]);
        let client = client_for(port, "");

        assert_eq!(client.get("/index/_doc/1"), "hello");
        assert!(client.del("/index/_doc/1"));

        let requests = handle.join().unwrap();
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].path, "/index/_doc/1");
        assert!(requests[0].body.is_empty());
        assert_eq!(requests[1].method, "DELETE");
        assert_eq!(requests[1].path, "/index/_doc/1");
        // No credentials, no Authorization header.
        assert_eq!(requests[0].get_header("authorization"), "");
    }

    #[test]
    fn check_status_ignores_the_code() {
        // A 500 with a body still counts as "up": only emptiness matters.
        let (port, handle) = serve(vec![empty_reply(200), reply(500, "oops")]);
        let client = client_for(port, "");

        assert!(!client.check_status());
        assert!(client.check_status());

        let requests = handle.join().unwrap();
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].path, "/_nodes");
        assert_eq!(requests[1].path, "/_nodes");
    }

    #[test]
    fn url_is_base_plus_path_without_escaping() {
        let client = EsClient::new("http://h:9200/base/", "");
        assert_eq!(client.endpoint_url("_nodes"), "http://h:9200/base/_nodes");
        assert_eq!(
            client.endpoint_url("index/_search?q=a%2Fb&x=1"),
            "http://h:9200/base/index/_search?q=a%2Fb&x=1"
        );
        // An empty base URL concatenates directly, as in the C++.
        let client = EsClient::new("", "");
        assert_eq!(client.endpoint_url("_bulk"), "_bulk");
    }

    #[test]
    fn the_request_threshold_is_four_megabytes() {
        assert_eq!(EsClient::REQUEST_SIZE_THRESHOLD, 4 * 1024 * 1024);
    }

    #[test]
    fn request_methods_match_the_cpp_curl_options() {
        assert_eq!(HttpRequestMethod::Get.effective_method(), "GET");
        assert_eq!(HttpRequestMethod::Post.effective_method(), "POST");
        // CURLOPT_HTTPGET overwrote the HEAD request in the C++.
        assert_eq!(HttpRequestMethod::Head.effective_method(), "GET");
        assert_eq!(HttpRequestMethod::Put.effective_method(), "PUT");
        assert_eq!(HttpRequestMethod::Delete.effective_method(), "DELETE");
        assert_eq!(HttpRequestMethod::Patch.effective_method(), "PATCH");
        assert_eq!(HttpRequestMethod::Options.effective_method(), "OPTIONS");
        assert_eq!(HttpRequestMethod::Delete.custom_request(), "DELETE");
        assert_eq!(HttpRequestMethod::Get.custom_request(), "");
        assert!(HttpRequestMethod::Post.has_body());
        assert!(HttpRequestMethod::Put.has_body());
        assert!(!HttpRequestMethod::Delete.has_body());
    }

    #[test]
    fn basic_auth_matches_curl() {
        assert_eq!(basic_auth_header("user:pass"), "Basic dXNlcjpwYXNz");
        // curl adds the empty password itself.
        assert_eq!(basic_auth_header("user"), "Basic dXNlcjo=");
    }

    #[test]
    fn put_sends_the_query_as_the_body() {
        let (port, handle) = serve(vec![reply(200, "ok")]);
        let wrapper = CurlWrapper::new();
        let response = wrapper.put(&format!("http://127.0.0.1:{port}/index"), "", r#"{"a":1}"#);
        assert_eq!(response.code, 200);
        assert_eq!(response.content, "ok");

        let requests = handle.join().unwrap();
        assert_eq!(requests[0].method, "PUT");
        assert_eq!(requests[0].body, r#"{"a":1}"#.as_bytes());
    }

    #[test]
    fn transport_failures_report_code_zero() {
        let wrapper = CurlWrapper::new();
        // A scheme that the std transport does not have.
        let response = wrapper.get("https://127.0.0.1:1/", "");
        assert_eq!(response, HttpResponse::default());
        // A refused connection: curl's error was ignored in the C++.
        let port = {
            let mut server = TcpServer::new();
            server.listen_endpoint(loopback(0)).unwrap();
            server.get_port().unwrap()
        };
        let response = wrapper.get(&format!("http://127.0.0.1:{port}/"), "");
        assert_eq!(response, HttpResponse::default());
    }

    // ---- JSON responses --------------------------------------------------

    #[test]
    fn get_version_reads_the_version_number() {
        let (port, handle) = serve(vec![reply(200, r#"{"version":{"number":"7.10.2"}}"#)]);
        let client = client_for(port, "");
        assert_eq!(client.get_version().unwrap(), "7.10.2");
        handle.join().unwrap();
    }

    #[test]
    fn get_version_error_body_is_reported_with_the_code() {
        let body = r#"{"error":"unauthorized"}"#;
        let (port, handle) = serve(vec![reply(401, body)]);
        let client = client_for(port, "");
        let error = client.get_version().unwrap_err();
        assert_eq!(
            error,
            Error::HttpStatus {
                code: 401,
                message: body.to_string()
            }
        );
        assert_eq!(
            error.to_string(),
            format!("Error on es_client::get_version(): code = 401, message = {body} ")
        );
        handle.join().unwrap();
    }

    #[test]
    fn get_version_rejects_a_200_without_the_field() {
        let (port, handle) = serve(vec![reply(200, r#"{"name":"node"}"#)]);
        let client = client_for(port, "");
        let error = client.get_version().unwrap_err();
        assert!(matches!(error, Error::Variant(VariantError::KeyNotFound { .. })));
        handle.join().unwrap();
    }

    #[test]
    fn check_version_uses_the_major_number_or_assumes_seven() {
        let (port, handle) = serve(vec![
            reply(200, r#"{"version":{"number":"6.8.23"}}"#),
            reply(200, r#"{"version":{"number":"7.0.0"}}"#),
            reply(200, r#"{"version":{"number":"not-a-number"}}"#),
            reply(500, "down"),
        ]);
        let client = client_for(port, "");
        assert!(!client.check_version_7_or_above());
        assert!(client.check_version_7_or_above());
        assert!(client.check_version_7_or_above());
        assert!(client.check_version_7_or_above());
        handle.join().unwrap();
    }

    #[test]
    fn stoi_keeps_the_cpp_prefix_behaviour() {
        assert_eq!(stoi("7"), Some(7));
        assert_eq!(stoi("7.10.2"), Some(7));
        assert_eq!(stoi("  -12abc"), Some(-12));
        assert_eq!(stoi("+3"), Some(3));
        assert_eq!(stoi("abc"), None);
        assert_eq!(stoi(""), None);
        assert_eq!(stoi("99999999999999999999"), None);
    }

    #[test]
    fn send_bulk_checks_the_errors_flag() {
        let (port, handle) = serve(vec![
            reply(200, r#"{"took":1,"errors":false,"items":[]}"#),
            reply(200, r#"{"took":1,"errors":true,"items":[]}"#),
            reply(413, "too large"),
            reply(401, "denied"),
            reply(500, "boom"),
        ]);
        let client = client_for(port, "");
        let lines = vec![
            r#"{"index":{"_index":"objects"}}"#.to_string(),
            r#"{"id":1}"#.to_string(),
        ];
        assert!(client.send_bulk(&lines).unwrap());
        assert!(!client.send_bulk(&lines).unwrap());
        assert!(!client.send_bulk(&lines).unwrap());
        assert!(!client.send_bulk(&lines).unwrap());
        assert!(!client.send_bulk(&lines).unwrap());

        let requests = handle.join().unwrap();
        assert_eq!(requests[0].method, "POST");
        assert_eq!(requests[0].path, "/_bulk");
        assert_eq!(
            String::from_utf8_lossy(&requests[0].body).into_owned(),
            "{\"index\":{\"_index\":\"objects\"}}\n{\"id\":1}\n"
        );
    }

    #[test]
    fn send_bulk_reports_a_malformed_200_body() {
        let (port, handle) = serve(vec![reply(200, "{")]);
        let client = client_for(port, "");
        let error = client.send_bulk(&["{}".to_string()]).unwrap_err();
        assert!(matches!(error, Error::Json(_)));
        handle.join().unwrap();
    }

    // ---- bulk creation ---------------------------------------------------

    #[test]
    fn create_bulk_wraps_the_header_and_keeps_the_data() {
        let mut header = MutableVariantObject::new();
        header.set("_index", Variant::String("objects".to_string()));
        header.set("_id", Variant::String("1".to_string()));
        let bulk = create_bulk(&header, r#"{"a":"b"}"#.to_string()).unwrap();
        assert_eq!(
            bulk,
            vec![
                r#"{"index":{"_index":"objects","_id":"1"}}"#.to_string(),
                r#"{"a":"b"}"#.to_string()
            ]
        );
    }

    // ---- data adaptor ----------------------------------------------------

    #[test]
    fn adapt_at_depth_zero_serializes_the_object() {
        let adapted = EsDataAdaptor::adapt(&object(r#"{"x":1}"#), 0).unwrap();
        assert!(adapted.identical(&Variant::String(r#"{"x":1}"#.to_string())));
    }

    #[test]
    fn adapt_recurses_and_stringifies_array_scalars() {
        let adapted = EsDataAdaptor::adapt(
            &object(r#"{"a":1,"b":{"c":2},"d":[1,"x",{"e":3}]}"#),
            5,
        )
        .unwrap();
        let expected = parse(r#"{"a":1,"b":{"c":2},"d":["1","x",{"e":3}]}"#);
        assert!(adapted.identical(&expected), "{adapted:?}");
    }

    #[test]
    fn adapt_renames_a_self_named_object_key() {
        let adapted = EsDataAdaptor::adapt(&object(r#"{"amount":{"amount":5}}"#), 5).unwrap();
        assert!(adapted.identical(&parse(r#"{"amount_":{"amount":5}}"#)));
    }

    #[test]
    fn adapt_stringifies_nonce_and_renames_a_string_owner() {
        let adapted = EsDataAdaptor::adapt(
            &object(r#"{"nonce":12345,"owner":"alice","other":1}"#),
            5,
        )
        .unwrap();
        assert!(adapted.identical(&parse(
            r#"{"nonce":"12345","other":1,"owner_":"alice"}"#
        )));

        // A non-string owner is left alone.
        let adapted = EsDataAdaptor::adapt(&object(r#"{"owner":1}"#), 5).unwrap();
        assert!(adapted.identical(&parse(r#"{"owner":1}"#)));
    }

    #[test]
    fn adapt_stores_special_arrays_as_strings_and_objects() {
        let adapted = EsDataAdaptor::adapt(&object(r#"{"op":[1,{"a":2}]}"#), 4).unwrap();
        let expected = parse(
            r#"{"op":"[1,{\"a\":2}]","op_object":{"which":1,"data_object":{"a":2}}}"#,
        );
        assert!(adapted.identical(&expected), "{adapted:?}");
    }

    #[test]
    fn adapt_handles_string_array_fields() {
        let adapted =
            EsDataAdaptor::adapt(&object(r#"{"key_auths":[["PUBKEY",1]]}"#), 4).unwrap();
        let expected = parse(
            r#"{"key_auths":[["PUBKEY","1"]],"key_auths_object":[{"key_string":"PUBKEY","data_int":1}]}"#,
        );
        assert!(adapted.identical(&expected), "{adapted:?}");
    }

    #[test]
    fn adapt_at_depth_one_has_no_backups() {
        let adapted = EsDataAdaptor::adapt(&object(r#"{"op":[1,2],"x":{"y":1}}"#), 1).unwrap();
        let expected = parse(r#"{"op":"[1,2]","x":"{\"y\":1}"}"#);
        assert!(adapted.identical(&expected), "{adapted:?}");
    }

    #[test]
    fn adapt_map_and_static_variant_items() {
        let map_item = EsDataAdaptor::adapt_map_item(&array(r#"[2,{"a":1}]"#), 5).unwrap();
        assert!(map_item.identical(&parse(r#"{"key_int":2,"data_object":{"a":1}}"#)));

        let static_variant =
            EsDataAdaptor::adapt_static_variant(&array(r#"["tag","value"]"#), 5).unwrap();
        assert!(static_variant.identical(&parse(
            r#"{"which":"tag","data_string":"value"}"#
        )));

        // At depth zero the whole pair becomes a JSON string.
        let map_item = EsDataAdaptor::adapt_map_item(&array(r#"[2,3]"#), 0).unwrap();
        assert!(map_item.identical(&Variant::String("[2,3]".to_string())));
    }

    #[test]
    fn adapt_map_item_rejects_a_bad_pair() {
        assert_eq!(
            EsDataAdaptor::adapt_map_item(&array("[1]"), 5).unwrap_err(),
            Error::Assert("Internal error".to_string())
        );
        assert_eq!(
            EsDataAdaptor::adapt_static_variant(&array("[1,2,3]"), 5).unwrap_err(),
            Error::Assert("Internal error".to_string())
        );
    }

    #[test]
    fn extract_data_from_variant_covers_every_kind() {
        let mut mv = MutableVariantObject::new();
        EsDataAdaptor::extract_data_from_variant(&parse("1"), &mut mv, "n", 5).unwrap();
        EsDataAdaptor::extract_data_from_variant(&parse("true"), &mut mv, "b", 5).unwrap();
        EsDataAdaptor::extract_data_from_variant(&parse(r#""s""#), &mut mv, "s", 5).unwrap();
        EsDataAdaptor::extract_data_from_variant(&parse("null"), &mut mv, "z", 5).unwrap();
        assert!(mv
            .as_variant()
            .identical(&parse(r#"{"n_int":1,"b_bool":true,"s_string":"s","z_string":"null"}"#)));

        let mut mv = MutableVariantObject::new();
        let error =
            EsDataAdaptor::extract_data_from_variant(&parse("1"), &mut mv, "n", 0).unwrap_err();
        assert_eq!(error, Error::Assert("Internal error".to_string()));
    }

    #[test]
    fn adapt_updates_duplicate_keys_in_place() {
        // variant_object allows repeated keys, and the C++ mutates each entry
        // where it is rather than looking the key up again.
        let mut mutable = MutableVariantObject::new();
        mutable.push("dup", parse(r#"{"a":1}"#));
        mutable.push("dup", parse(r#"{"b":[1]}"#));
        let adapted = EsDataAdaptor::adapt(&mutable.into_object(), 5).unwrap();
        let expected = parse(r#"{"dup":{"a":1},"dup":{"b":["1"]}}"#);
        assert!(adapted.identical(&expected), "{adapted:?}");
    }

    #[test]
    fn in_situ_adapt_updates_every_element() {
        let mut items = array(r#"[1,"a",{"b":2},[3]]"#);
        EsDataAdaptor::in_situ_adapt(&mut items, 3).unwrap();
        let expected = array(r#"["1","a",{"b":2},["3"]]"#);
        // `Variant`'s `PartialEq` never equates arrays, so compare structurally.
        assert!(Variant::Array(items).identical(&Variant::Array(expected)));
    }
}
