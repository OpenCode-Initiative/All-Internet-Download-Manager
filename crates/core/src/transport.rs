//! The only module that picks and configures the HTTP version.

use crate::error::refuses_version;
use crate::history::History;
use crate::{Error, Result};
use bytes::Bytes;
use hyper_util::client::proxy::matcher::Matcher;
use reqwest::header::{self, HeaderMap, HeaderValue};
use reqwest::{
    Certificate, Client, ClientBuilder, Proxy, Response, StatusCode, Url, Version, redirect,
};
use std::fmt;
use std::io;
use std::str::FromStr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime};
use tokio::time::timeout;

/// Connections used by HTTP/2 and HTTP/3. Each one carries several streams.
const MULTIPLEXED_CONNECTIONS: usize = 2;
const STREAM_WINDOW: u32 = 8 * 1024 * 1024;
const CONNECTION_WINDOW: u32 = 32 * 1024 * 1024;
const MAX_REDIRECTS: usize = 10;
/// Networks that block UDP give no notice: without proof that HTTP/3 works,
/// the wait for a response is short.
const HTTP3_TRIAL: Duration = Duration::from_secs(5);
/// Default and maximum lifetime of an `Alt-Svc`.
const ALT_SVC_LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ProtocolMode {
    #[default]
    Auto,
    Http1,
    Http2,
    Http3,
}

impl FromStr for ProtocolMode {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "http1" => Ok(Self::Http1),
            "http2" => Ok(Self::Http2),
            "http3" => Ok(Self::Http3),
            _ => Err("use auto, http1, http2, or http3".into()),
        }
    }
}

#[derive(Clone)]
pub struct ClientOptions {
    pub protocol: ProtocolMode,
    /// Overrides the system proxy.
    pub proxy: Option<String>,
    /// Without `proxy`, connects directly instead of using the system proxy.
    pub direct: bool,
    /// Additional root certificates, in PEM.
    pub ca_pem: Vec<Vec<u8>>,
    pub connect_timeout: Duration,
    /// Maximum time without receiving data.
    pub read_timeout: Duration,
}

impl fmt::Debug for ClientOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientOptions")
            .field("protocol", &self.protocol)
            // The URL may contain the password.
            .field("proxy", &self.proxy.as_ref().map(|_| "***"))
            .field("direct", &self.direct)
            .field("ca_pem", &self.ca_pem.len())
            .field("connect_timeout", &self.connect_timeout)
            .field("read_timeout", &self.read_timeout)
            .finish()
    }
}

impl Default for ClientOptions {
    fn default() -> Self {
        Self {
            protocol: ProtocolMode::Auto,
            proxy: None,
            direct: false,
            ca_pem: Vec::new(),
            connect_timeout: Duration::from_secs(15),
            read_timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Route {
    Http1,
    /// HTTP/2 or HTTP/1.1, decided by ALPN.
    Negotiated,
    Http2,
    Http3,
}

pub struct HttpClient {
    protocol: ProtocolMode,
    http1: Client,
    negotiated: Client,
    http2: Vec<Client>,
    http3: Vec<Client>,
    /// reqwest's HTTP/3 ignores the system proxy.
    system_proxy: Matcher,
    history: History,
    http3_trial: Duration,
    next_connection: AtomicUsize,
}

impl HttpClient {
    /// Must be called inside a Tokio runtime.
    pub fn new(options: &ClientOptions) -> Result<Self> {
        let uses = |mode| options.protocol == mode;
        if uses(ProtocolMode::Http3) && options.proxy.is_some() {
            return Err(Error::InvalidOption(
                "HTTP/3 cannot be used with a proxy".into(),
            ));
        }
        let http2 = if uses(ProtocolMode::Http2) {
            many(options, ClientBuilder::http2_prior_knowledge)?
        } else {
            Vec::new()
        };
        let allow_http3 =
            options.proxy.is_none() && (uses(ProtocolMode::Http3) || uses(ProtocolMode::Auto));
        let http3 = if allow_http3 {
            match many(options, ClientBuilder::http3_prior_knowledge) {
                Ok(clients) => clients,
                Err(error) if uses(ProtocolMode::Auto) => {
                    tracing::warn!(%error, "HTTP/3 unavailable on this system");
                    Vec::new()
                }
                Err(error) => return Err(error),
            }
        } else {
            Vec::new()
        };
        Ok(Self {
            protocol: options.protocol,
            http1: builder(options)?.http1_only().build()?,
            negotiated: builder(options)?.build()?,
            http2,
            http3,
            system_proxy: if options.direct && options.proxy.is_none() {
                Matcher::builder().build()
            } else {
                Matcher::from_system()
            },
            history: History::default(),
            http3_trial: options.connect_timeout.min(HTTP3_TRIAL),
            next_connection: AtomicUsize::new(0),
        })
    }

    /// Sends a GET over the best route for a single response, trying the others
    /// when the failure suggests another HTTP version. Never repeats a route.
    ///
    /// The full headers go only to the origin of `trusted`. Other origins,
    /// including after a redirect, get only those that do not identify the
    /// user, plus `Range` and `If-Range`. A status outside 2xx is an error.
    ///
    /// Read the body with [`chunk`](Self::chunk) or
    /// [`read_body`](Self::read_body).
    pub async fn fetch(&self, url: &Url, headers: &HeaderMap, trusted: &Url) -> Result<Response> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(Error::InvalidOption(
                "the URL must use http or https".into(),
            ));
        }
        let mut headers = if url.origin() == trusted.origin() {
            headers.clone()
        } else {
            public_headers(headers, url)
        };
        // The body is delivered as it arrived.
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("identity"),
        );
        let connection = self.next_connection.fetch_add(1, Ordering::Relaxed);
        let routes = self.routes(url, false);
        let mut index = 0;
        loop {
            let result = self
                .get(routes[index], connection, url, headers.clone(), None)
                .await
                .and_then(check_status);
            index += 1;
            match result {
                Err(error) if error.suggests_other_protocol() && index < routes.len() => {
                    tracing::debug!(%error, "trying another HTTP version");
                }
                result => return result,
            }
        }
    }

    /// Next chunk of the body, or `None` at the end.
    pub async fn chunk(&self, response: &mut Response) -> Result<Option<Bytes>> {
        let chunk = response.chunk().await;
        match &chunk {
            Ok(Some(_)) => {}
            Ok(None) => self.finished(response),
            Err(_) => {
                if self.learns() && response.version() == Version::HTTP_3 {
                    self.history.failed(&origin(response.url()), Route::Http3);
                }
            }
        }
        Ok(chunk?)
    }

    /// Reads the whole body and rejects bodies larger than `limit` bytes.
    pub async fn read_body(&self, mut response: Response, limit: usize) -> Result<Vec<u8>> {
        const TOO_LARGE: &str = "response larger than allowed";
        let expected = response.content_length();
        if expected.is_some_and(|size| size > limit as u64) {
            return Err(Error::InvalidResponse(TOO_LARGE));
        }
        let mut body = Vec::new();
        while let Some(chunk) = self.chunk(&mut response).await? {
            if chunk.len() > limit - body.len() {
                return Err(Error::InvalidResponse(TOO_LARGE));
            }
            body.extend_from_slice(&chunk);
        }
        if expected.is_some_and(|size| size != body.len() as u64) {
            return Err(Error::Truncated);
        }
        Ok(body)
    }

    /// The body arrived as far as needed. Over QUIC, only this proves the route
    /// works: some networks block only large packets.
    pub(crate) fn finished(&self, response: &Response) {
        if self.learns() && response.version() == Version::HTTP_3 {
            self.history.worked(&origin(response.url()), Route::Http3);
        }
    }

    /// Routes in order of preference. `many` means several connections for the
    /// same file, in which case HTTP/1.1 guarantees separate connections.
    pub(crate) fn routes(&self, url: &Url, many: bool) -> Vec<Route> {
        let mut routes = match self.protocol {
            ProtocolMode::Http1 => return vec![Route::Http1],
            ProtocolMode::Http2 => return vec![Route::Http2],
            ProtocolMode::Http3 => return vec![Route::Http3],
            ProtocolMode::Auto if many => vec![Route::Http1, Route::Negotiated],
            ProtocolMode::Auto => vec![Route::Negotiated, Route::Http1],
        };
        if self.http3_usable(url) {
            routes.insert(if many { routes.len() } else { 0 }, Route::Http3);
        }
        let origin = origin(url);
        routes.sort_by_key(|route| self.history.avoids(&origin, *route));
        routes
    }

    /// Only automatic mode has a choice to make.
    fn learns(&self) -> bool {
        self.protocol == ProtocolMode::Auto
    }

    /// In automatic mode, HTTP/3 applies only if the origin itself advertised it
    /// and no proxy should be used.
    fn http3_usable(&self, url: &Url) -> bool {
        !self.http3.is_empty()
            && url.scheme() == "https"
            && self.history.http3_advertised(&origin(url))
            && self.bypasses_system_proxy(url)
    }

    fn bypasses_system_proxy(&self, url: &Url) -> bool {
        url.as_str()
            .parse::<http::Uri>()
            .is_ok_and(|uri| self.system_proxy.intercept(&uri).is_none())
    }

    pub(crate) async fn get(
        &self,
        route: Route,
        connection: usize,
        url: &Url,
        mut headers: HeaderMap,
        mut auth: Option<&(String, String)>,
    ) -> Result<Response> {
        if auth.is_some() {
            headers.remove(header::AUTHORIZATION);
        }
        let mut url = url.clone();
        for _ in 0..=MAX_REDIRECTS {
            // Each origin along the way must accept HTTP/3 on its own.
            let route = if route == Route::Http3 && self.learns() && !self.http3_usable(&url) {
                Route::Negotiated
            } else {
                route
            };
            let response = self.send(route, connection, &url, &headers, auth).await?;
            let Some(next) = redirect_target(&response, &url)? else {
                return Ok(response);
            };
            if next.origin() != url.origin() {
                headers = public_headers(&headers, &next);
                auth = None;
            }
            url = next;
        }
        Err(Error::InvalidResponse("too many redirects"))
    }

    /// Request straight to `target`, an address that `from` redirected to. It
    /// carries only what `get` would have carried along those redirects.
    pub(crate) async fn get_redirected(
        &self,
        route: Route,
        connection: usize,
        from: &Url,
        target: &Url,
        headers: HeaderMap,
        auth: Option<&(String, String)>,
    ) -> Result<Response> {
        if target.origin() == from.origin() {
            return self.get(route, connection, target, headers, auth).await;
        }
        let headers = public_headers(&headers, target);
        self.get(route, connection, target, headers, None).await
    }

    /// A single request, without following redirects.
    async fn send(
        &self,
        route: Route,
        connection: usize,
        url: &Url,
        headers: &HeaderMap,
        auth: Option<&(String, String)>,
    ) -> Result<Response> {
        // Connecting directly would expose the address the proxy should hide.
        if route == Route::Http3 && !self.bypasses_system_proxy(url) {
            return Err(Error::InvalidOption(
                "HTTP/3 cannot be used with the system proxy".into(),
            ));
        }
        let client = match route {
            Route::Http1 => &self.http1,
            Route::Negotiated => &self.negotiated,
            Route::Http2 => &self.http2[connection % self.http2.len()],
            Route::Http3 => &self.http3[connection % self.http3.len()],
        };
        let mut request = client.get(url.clone()).headers(headers.clone());
        if route == Route::Http3 {
            request = request.version(Version::HTTP_3);
        }
        if let Some((user, password)) = auth {
            request = request.basic_auth(user, Some(password));
        }
        let trial =
            self.learns() && route == Route::Http3 && !self.history.http3_works(&origin(url));
        let result = if trial {
            match timeout(self.http3_trial, request.send()).await {
                Ok(result) => result.map_err(Error::from),
                Err(_) => Err(Error::Timeout),
            }
        } else {
            request.send().await.map_err(Error::from)
        };
        if self.learns() {
            self.learn(route, url, &result);
        }
        let response = result?;
        check_version(route, &response)?;
        Ok(response)
    }

    fn learn(&self, route: Route, url: &Url, result: &Result<Response>) {
        let origin = origin(url);
        let response = match result {
            Ok(response) => response,
            Err(error) => {
                // Over TCP, a plain failure says nothing about the HTTP version.
                if route == Route::Http3 || is_incompatible(error) {
                    self.history.failed(&origin, route);
                } else {
                    self.history.network_failed(&origin);
                }
                return;
            }
        };
        if refuses_version(response.status().as_u16()) {
            self.history.failed(&origin, route);
        } else if route != Route::Http3 {
            self.history.worked(&origin, route);
        }
        // Without TLS, anyone along the path could forge the advertisement.
        if url.scheme() == "https"
            && let Some(port) = url.port_or_known_default()
            && response.headers().contains_key(header::ALT_SVC)
        {
            let lifetime = response
                .headers()
                .get_all(header::ALT_SVC)
                .iter()
                .find_map(|value| http3_lifetime(value.as_bytes(), port));
            self.history.advertise_http3(&origin, lifetime);
        }
    }
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}

/// TLS refused the connection, as when the server rejects the offered ALPN.
fn is_incompatible(error: &Error) -> bool {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(error) = cause {
        cause = match error.downcast_ref::<io::Error>() {
            Some(error) if error.kind() == io::ErrorKind::InvalidData => return true,
            // `source` would skip the error wrapped inside this one.
            Some(error) => error.get_ref().map(|inner| inner as _),
            None => error.source(),
        };
    }
    false
}

/// Lifetime of an HTTP/3 advertisement for the same server and port, the only
/// one reqwest connects to (`h3=":443"; ma=86400`).
fn http3_lifetime(value: &[u8], port: u16) -> Option<Duration> {
    let authority = format!("\":{port}\"");
    std::str::from_utf8(value)
        .ok()?
        .split(',')
        .find_map(|entry| {
            let mut parts = entry.split(';').map(str::trim);
            if parts.next()?.strip_prefix("h3=")? != authority {
                return None;
            }
            let lifetime = parts
                .find_map(|part| part.strip_prefix("ma=")?.trim_matches('"').parse().ok())
                .map_or(ALT_SVC_LIFETIME, Duration::from_secs);
            Some(lifetime.min(ALT_SVC_LIFETIME))
        })
}

pub(crate) fn check_status(response: Response) -> Result<Response> {
    if response.status().is_success() {
        return Ok(response);
    }
    Err(Error::Status {
        code: response.status().as_u16(),
        retry_after: text(response.headers(), header::RETRY_AFTER)
            .and_then(|value| parse_retry_after(&value)),
    })
}

pub(crate) fn text(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    Some(headers.get(name)?.to_str().ok()?.trim().to_owned())
}

fn parse_retry_after(value: &str) -> Option<Duration> {
    if let Ok(seconds) = value.parse() {
        return Some(Duration::from_secs(seconds));
    }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(date.duration_since(SystemTime::now()).unwrap_or_default())
}

fn check_version(route: Route, response: &Response) -> Result<()> {
    // A forced mode never switches versions silently.
    let expected = match route {
        Route::Http2 => Version::HTTP_2,
        Route::Http3 => Version::HTTP_3,
        _ => return Ok(()),
    };
    if response.version() != expected {
        return Err(Error::InvalidResponse(
            "HTTP version differs from the required one",
        ));
    }
    Ok(())
}

fn redirect_target(response: &Response, current: &Url) -> Result<Option<Url>> {
    if !matches!(
        response.status(),
        StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT
    ) {
        return Ok(None);
    }
    let Some(location) = response.headers().get(header::LOCATION) else {
        return Ok(None);
    };
    std::str::from_utf8(location.as_bytes())
        .ok()
        .and_then(|location| current.join(location).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .map(Some)
        .ok_or(Error::InvalidResponse("invalid redirect"))
}

/// Headers that may go to another origin. Any other, even a custom one
/// (`X-Api-Key`), may be a credential for the original origin.
fn public_headers(headers: &HeaderMap, to: &Url) -> HeaderMap {
    let mut public = HeaderMap::new();
    for name in [
        header::ACCEPT,
        header::ACCEPT_ENCODING,
        header::ACCEPT_LANGUAGE,
        header::IF_RANGE,
        header::RANGE,
        header::USER_AGENT,
    ] {
        if let Some(value) = headers.get(&name) {
            public.insert(name, value.clone());
        }
    }
    // As in browsers: only the page origin, and never from HTTPS to HTTP.
    for name in [header::REFERER, header::ORIGIN] {
        let page = headers
            .get(&name)
            .and_then(|value| Url::parse(value.to_str().ok()?).ok())
            .filter(|page| match page.scheme() {
                "https" => to.scheme() == "https",
                scheme => scheme == "http",
            });
        let Some(page) = page else { continue };
        let mut value = origin(&page);
        if name == header::REFERER {
            value.push('/');
        }
        if let Ok(value) = HeaderValue::from_str(&value) {
            public.insert(name, value);
        }
    }
    public
}

fn many(
    options: &ClientOptions,
    configure: fn(ClientBuilder) -> ClientBuilder,
) -> Result<Vec<Client>> {
    (0..MULTIPLEXED_CONNECTIONS)
        .map(|_| Ok(configure(builder(options)?).build()?))
        .collect()
}

fn builder(options: &ClientOptions) -> Result<ClientBuilder> {
    let mut builder = Client::builder()
        .user_agent(concat!("AIDM/", env!("CARGO_PKG_VERSION")))
        .referer(false)
        // Followed in `get`: reqwest would forward custom headers.
        .redirect(redirect::Policy::none())
        .connect_timeout(options.connect_timeout)
        .read_timeout(options.read_timeout)
        .http2_initial_stream_window_size(STREAM_WINDOW)
        .http2_initial_connection_window_size(CONNECTION_WINDOW)
        .http3_stream_receive_window(STREAM_WINDOW.into())
        .http3_conn_receive_window(CONNECTION_WINDOW.into());
    if let Some(proxy) = &options.proxy {
        builder = builder.proxy(Proxy::all(proxy)?);
    } else if options.direct {
        builder = builder.no_proxy();
    }
    let mut certificates = Vec::new();
    for pem in &options.ca_pem {
        certificates.extend(Certificate::from_pem_bundle(pem)?);
    }
    if !certificates.is_empty() {
        builder = builder.tls_certs_merge(certificates);
    }
    Ok(builder)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(value: &str) -> Url {
        value.parse().unwrap()
    }

    #[test]
    fn recognizes_only_same_port_http3() {
        let hour = Some(Duration::from_secs(3600));
        let day = Some(ALT_SVC_LIFETIME);
        for (value, port, expected) in [
            ("h2=\":443\", h3=\":443\"; ma=3600", 443, hour),
            ("h3=\":8443\"; persist=1; ma=3600", 8443, hour),
            ("h3=\":443\"", 443, day),
            ("h3=\":443\"; ma=999999999", 443, day),
            ("h3=\":8443\"", 443, None),
            ("h3=\"other.com:443\"", 443, None),
            ("h3-29=\":443\"", 443, None),
            ("clear", 443, None),
        ] {
            assert_eq!(http3_lifetime(value.as_bytes(), port), expected, "{value}");
        }
    }

    #[test]
    fn other_origins_get_only_public_headers() {
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("cookie", "a=1"),
            ("authorization", "Basic eA=="),
            ("x-api-key", "secret"),
            ("range", "bytes=0-1"),
            ("referer", "https://page.com/account?token=1"),
            ("origin", "https://page.com"),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        let secure = public_headers(&headers, &url("https://other.com/"));
        assert_eq!(secure.len(), 3);
        assert_eq!(secure["range"], "bytes=0-1");
        assert_eq!(secure["referer"], "https://page.com/");
        assert_eq!(secure["origin"], "https://page.com");
        let plain = public_headers(&headers, &url("http://other.com/"));
        assert_eq!(plain.len(), 1);
    }

    #[tokio::test]
    async fn auto_uses_http3_only_when_advertised_and_without_system_proxy() {
        let mut client = HttpClient::new(&ClientOptions::default()).unwrap();
        client.system_proxy = Matcher::builder()
            .https("http://127.0.0.1:1")
            .no("direct.com")
            .build();
        let (direct, proxied) = (url("https://direct.com/a"), url("https://proxied.com/a"));
        let tcp = [Route::Negotiated, Route::Http1];
        assert_eq!(client.routes(&direct, false), tcp);
        for url in [&direct, &proxied] {
            client
                .history
                .advertise_http3(&origin(url), Some(ALT_SVC_LIFETIME));
        }
        assert_eq!(client.routes(&proxied, false), tcp);
        assert_eq!(
            client.routes(&direct, false),
            [Route::Http3, Route::Negotiated, Route::Http1]
        );
        assert_eq!(
            client.routes(&direct, true),
            [Route::Http1, Route::Negotiated, Route::Http3]
        );
        client.history.failed(&origin(&direct), Route::Http3);
        assert_eq!(
            client.routes(&direct, false),
            [Route::Negotiated, Route::Http1, Route::Http3]
        );
    }

    #[tokio::test]
    async fn forced_http3_never_bypasses_the_system_proxy() {
        let mut client = HttpClient::new(&ClientOptions {
            protocol: ProtocolMode::Http3,
            ..ClientOptions::default()
        })
        .unwrap();
        client.system_proxy = Matcher::builder().https("http://127.0.0.1:1").build();
        let url = url("https://proxied.invalid/a");
        let result = client.fetch(&url, &HeaderMap::new(), &url).await;
        assert!(matches!(result, Err(Error::InvalidOption(_))));
    }

    #[tokio::test]
    async fn direct_ignores_the_system_proxy() {
        let client = HttpClient::new(&ClientOptions {
            direct: true,
            ..ClientOptions::default()
        })
        .unwrap();
        assert!(client.bypasses_system_proxy(&url("https://any.com/a")));
    }

    #[test]
    fn debug_hides_the_proxy_password() {
        let options = ClientOptions {
            proxy: Some("http://ana:secret@proxy:8080".into()),
            ..ClientOptions::default()
        };
        assert!(!format!("{options:?}").contains("secret"));
    }
}
