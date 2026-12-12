//! Local test server for HTTP/1.1, HTTP/2, and HTTP/3.

pub mod proxy;

use bytes::Bytes;
use futures_util::stream::{Stream, StreamExt, unfold};
use http::{HeaderMap, HeaderValue, Request, Response, StatusCode, Version, header};
use http_body_util::StreamBody;
use hyper::body::Frame;
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose,
};
use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::time::Instant;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;
use tokio_rustls::rustls::{ServerConfig, crypto::aws_lc_rs};

const CHUNK: usize = 16 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Protocol {
    /// HTTP/1.1 without TLS.
    Plain,
    Http1,
    Http2,
    Http3,
    /// HTTP/2 and HTTP/1.1 over TCP and HTTP/3 over UDP, on the same port.
    All,
}

#[derive(Clone, Default)]
pub struct Behavior {
    pub content: Bytes,
    pub etag: Option<&'static str>,
    pub last_modified: Option<&'static str>,
    pub ignore_range: bool,
    pub ignore_if_range: bool,
    /// Bytes per second on each connection.
    pub rate: Option<u64>,
    /// How many long responses will still be cut after `cut_after` bytes.
    pub cuts: usize,
    pub cut_after: usize,
    /// Responds 503 above this number of concurrent responses.
    pub max_active: Option<usize>,
    /// Shifts the `Content-Range` of segments, not that of the probe.
    pub wrong_range: bool,
    /// From this request on (counting from 1), uses this ETag.
    pub etag_after: Option<(usize, &'static str)>,
    /// Target of `/redirect`.
    pub redirect: Option<String>,
    /// Each `/redirect` hands out a new `token` in the query of its target, and
    /// a token serves this many requests. Other requests get 403.
    pub token_uses: Option<usize>,
    pub alt_svc: Option<String>,
    /// Omits `Content-Length`.
    pub unknown_size: bool,
    pub content_type: Option<&'static str>,
}

pub struct Seen {
    pub path: String,
    pub headers: HeaderMap,
    pub version: Version,
}

#[derive(Default)]
struct Shared {
    behavior: Mutex<Behavior>,
    seen: Mutex<Vec<Seen>>,
    sent: AtomicU64,
    active: AtomicUsize,
    peak: AtomicUsize,
    rejected: AtomicUsize,
    connections: AtomicUsize,
    refused: AtomicUsize,
    /// Requests served by each token handed out by `/redirect`.
    tokens: Mutex<Vec<usize>>,
}

pub struct Server {
    shared: Arc<Shared>,
    address: SocketAddr,
    protocol: Protocol,
    pub ca_pem: Vec<u8>,
}

type Body = Pin<Box<dyn Stream<Item = io::Result<Bytes>> + Send>>;
/// When the connection may send the next chunk.
type Pace = Arc<Mutex<Instant>>;

impl Server {
    pub async fn start(protocol: Protocol, behavior: Behavior) -> Self {
        let shared = Arc::new(Shared {
            behavior: Mutex::new(behavior),
            ..Shared::default()
        });
        let (tls, ca_pem) = tls_config();
        let (listener, endpoint) = loop {
            let local = SocketAddr::from(([127, 0, 0, 1], 0));
            if protocol == Protocol::Http3 {
                break (None, Some(quic_endpoint(&tls, local).unwrap()));
            }
            let listener = TcpListener::bind(local).await.unwrap();
            if protocol != Protocol::All {
                break (Some(listener), None);
            }
            // The same port may be taken on UDP: try another.
            if let Ok(endpoint) = quic_endpoint(&tls, listener.local_addr().unwrap()) {
                break (Some(listener), Some(endpoint));
            }
        };
        let address = match (&listener, &endpoint) {
            (Some(listener), _) => listener.local_addr().unwrap(),
            (None, endpoint) => endpoint.as_ref().unwrap().local_addr().unwrap(),
        };
        if let Some(endpoint) = endpoint {
            tokio::spawn(serve_http3(endpoint, shared.clone()));
        }
        if let Some(listener) = listener {
            let versions: &[&[u8]] = match protocol {
                Protocol::Http2 => &[b"h2"],
                Protocol::All => &[b"h2", b"http/1.1"],
                _ => &[b"http/1.1"],
            };
            let acceptor =
                (protocol != Protocol::Plain).then(|| TlsAcceptor::from(with_alpn(&tls, versions)));
            tokio::spawn(serve_tcp(listener, acceptor, shared.clone()));
        }
        Self {
            shared,
            address,
            protocol,
            ca_pem,
        }
    }

    pub fn url(&self, path: &str) -> String {
        let scheme = match self.protocol {
            Protocol::Plain => "http",
            _ => "https",
        };
        format!("{scheme}://{}{path}", self.address)
    }

    pub fn port(&self) -> u16 {
        self.address.port()
    }

    /// Starts advertising HTTP/3 on this same port.
    pub fn advertise_http3(&self) {
        self.behavior().alt_svc = Some(format!("h3=\":{}\"; ma=600", self.port()));
    }

    pub fn behavior(&self) -> MutexGuard<'_, Behavior> {
        self.shared.behavior.lock().unwrap()
    }

    pub fn seen(&self) -> MutexGuard<'_, Vec<Seen>> {
        self.shared.seen.lock().unwrap()
    }

    /// Body bytes sent so far.
    pub fn sent(&self) -> u64 {
        self.shared.sent.load(Ordering::SeqCst)
    }

    /// Highest number of responses accepted at the same time.
    pub fn peak(&self) -> usize {
        self.shared.peak.load(Ordering::SeqCst)
    }

    pub fn rejected(&self) -> usize {
        self.shared.rejected.load(Ordering::SeqCst)
    }

    pub fn connections(&self) -> usize {
        self.shared.connections.load(Ordering::SeqCst)
    }

    /// Connections refused during TLS.
    pub fn refused(&self) -> usize {
        self.shared.refused.load(Ordering::SeqCst)
    }
}

/// Content without short repetition, so swapped ranges do not go unnoticed.
pub fn content(size: usize, seed: u64) -> Bytes {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut data = Vec::with_capacity(size + 8);
    while data.len() < size {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        data.extend_from_slice(&state.to_le_bytes());
    }
    data.truncate(size);
    data.into()
}

fn tls_config() -> (ServerConfig, Vec<u8>) {
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    let ca_key = KeyPair::generate().unwrap();
    // Windows confuses different authorities that share the same name.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let name = format!("aidm test {} {id}", std::process::id());
    params.distinguished_name.push(DnType::CommonName, name);
    let ca = CertifiedIssuer::self_signed(params, ca_key).unwrap();
    let key = KeyPair::generate().unwrap();
    let certificate = CertificateParams::new(vec!["127.0.0.1".into()])
        .unwrap()
        .signed_by(&key, &ca)
        .unwrap();
    let config = ServerConfig::builder_with_provider(Arc::new(aws_lc_rs::default_provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.der().clone()],
            PrivateKeyDer::try_from(key.serialize_der()).unwrap(),
        )
        .unwrap();
    (config, ca.pem().into_bytes())
}

fn with_alpn(tls: &ServerConfig, versions: &[&[u8]]) -> Arc<ServerConfig> {
    let mut tls = tls.clone();
    tls.alpn_protocols = versions.iter().map(|version| version.to_vec()).collect();
    Arc::new(tls)
}

fn quic_endpoint(tls: &ServerConfig, address: SocketAddr) -> io::Result<quinn::Endpoint> {
    let tls = with_alpn(tls, &[b"h3"]);
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap();
    let config = quinn::ServerConfig::with_crypto(Arc::new(crypto));
    quinn::Endpoint::server(config, address)
}

async fn serve_tcp(listener: TcpListener, acceptor: Option<TlsAcceptor>, shared: Arc<Shared>) {
    while let Ok((stream, _)) = listener.accept().await {
        let (acceptor, shared) = (acceptor.clone(), shared.clone());
        tokio::spawn(async move {
            match acceptor {
                None => serve_connection(stream, shared).await,
                Some(acceptor) => match acceptor.accept(stream).await {
                    Ok(stream) => serve_connection(stream, shared).await,
                    Err(_) => {
                        shared.refused.fetch_add(1, Ordering::SeqCst);
                    }
                },
            }
        });
    }
}

async fn serve_connection<T>(stream: T, shared: Arc<Shared>)
where
    T: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    shared.connections.fetch_add(1, Ordering::SeqCst);
    let pace = Arc::new(Mutex::new(Instant::now()));
    let service = service_fn(move |request: Request<hyper::body::Incoming>| {
        let response = respond(&shared, &pace, &request)
            .map(|body| StreamBody::new(body.map(|chunk| chunk.map(Frame::data))));
        async move { Ok::<_, Infallible>(response) }
    });
    let _ = auto::Builder::new(TokioExecutor::new())
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

async fn serve_http3(endpoint: quinn::Endpoint, shared: Arc<Shared>) {
    while let Some(incoming) = endpoint.accept().await {
        let shared = shared.clone();
        tokio::spawn(async move {
            let Ok(connection) = incoming.await else {
                return;
            };
            let Ok(mut connection) =
                h3::server::Connection::<_, Bytes>::new(h3_quinn::Connection::new(connection))
                    .await
            else {
                return;
            };
            shared.connections.fetch_add(1, Ordering::SeqCst);
            let pace = Arc::new(Mutex::new(Instant::now()));
            while let Ok(Some(resolver)) = connection.accept().await {
                let (shared, pace) = (shared.clone(), pace.clone());
                tokio::spawn(async move {
                    let Ok((request, mut stream)) = resolver.resolve_request().await else {
                        return;
                    };
                    let (parts, mut body) = respond(&shared, &pace, &request).into_parts();
                    let head = Response::from_parts(parts, ());
                    if stream.send_response(head).await.is_err() {
                        return;
                    }
                    while let Some(chunk) = body.next().await {
                        let Ok(chunk) = chunk else {
                            stream.stop_stream(h3::error::Code::H3_INTERNAL_ERROR);
                            return;
                        };
                        if stream.send_data(chunk).await.is_err() {
                            return;
                        }
                    }
                    let _ = stream.finish().await;
                });
            }
        });
    }
}

fn respond<T>(shared: &Arc<Shared>, pace: &Pace, request: &Request<T>) -> Response<Body> {
    let mut behavior = shared.behavior.lock().unwrap();
    let count = {
        let mut seen = shared.seen.lock().unwrap();
        seen.push(Seen {
            path: request.uri().path().into(),
            headers: request.headers().clone(),
            version: request.version(),
        });
        seen.len()
    };
    if request.uri().path() == "/redirect"
        && let Some(target) = &behavior.redirect
    {
        if behavior.token_uses.is_none() {
            return empty(StatusCode::FOUND, header::LOCATION, target);
        }
        let mut tokens = shared.tokens.lock().unwrap();
        tokens.push(0);
        let target = format!("{target}?token={}", tokens.len() - 1);
        return empty(StatusCode::FOUND, header::LOCATION, &target);
    }
    if let Some(uses) = behavior.token_uses {
        let token = request
            .uri()
            .query()
            .and_then(|query| query.strip_prefix("token="))
            .and_then(|token| token.parse::<usize>().ok());
        let mut tokens = shared.tokens.lock().unwrap();
        match token.and_then(|token| tokens.get_mut(token)) {
            Some(used) if *used < uses => *used += 1,
            _ => return empty(StatusCode::FORBIDDEN, header::CONTENT_LENGTH, "0"),
        }
    }

    let slot = Slot::new(shared.clone());
    if behavior.max_active.is_some_and(|max| slot.active > max) {
        shared.rejected.fetch_add(1, Ordering::SeqCst);
        return empty(StatusCode::SERVICE_UNAVAILABLE, header::RETRY_AFTER, "1");
    }
    shared.peak.fetch_max(slot.active, Ordering::SeqCst);

    let etag = match behavior.etag_after {
        Some((from, etag)) if count >= from => Some(etag),
        _ => behavior.etag,
    };
    let size = behavior.content.len();
    let text = |name| request.headers().get(name)?.to_str().ok();
    let current = behavior.ignore_if_range
        || text(header::IF_RANGE)
            .is_none_or(|value| Some(value) == etag || Some(value) == behavior.last_modified);
    let range = text(header::RANGE)
        .filter(|_| current && !behavior.ignore_range)
        .map(|range| {
            let range = range.strip_prefix("bytes=").unwrap();
            let (start, end) = range.split_once('-').unwrap();
            let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
            start..size.min(end + 1)
        });

    let mut response = Response::builder();
    if let Some(kind) = behavior.content_type {
        response = response.header(header::CONTENT_TYPE, kind);
    }
    if let Some(etag) = etag {
        response = response.header(header::ETAG, etag);
    }
    if let Some(date) = behavior.last_modified {
        response = response.header(header::LAST_MODIFIED, date);
    }
    if let Some(alt_svc) = &behavior.alt_svc {
        response = response.header(header::ALT_SVC, alt_svc);
    }
    let range = match range {
        None => 0..size,
        Some(range) if range.start >= size => {
            return empty(
                StatusCode::RANGE_NOT_SATISFIABLE,
                header::CONTENT_RANGE,
                &format!("bytes */{size}"),
            );
        }
        Some(range) => {
            let shift = usize::from(behavior.wrong_range && range.len() > 1);
            let last = (range.end - 1 + shift).min(size - 1);
            let value = format!("bytes {}-{last}/{size}", range.start + shift);
            response = response
                .status(StatusCode::PARTIAL_CONTENT)
                .header(header::CONTENT_RANGE, value);
            range
        }
    };
    let cut = behavior.cuts > 0 && range.len() > behavior.cut_after;
    let allowed = if cut {
        behavior.cuts -= 1;
        behavior.cut_after
    } else {
        range.len()
    };
    if !behavior.unknown_size {
        response = response.header(header::CONTENT_LENGTH, range.len());
    }
    response
        .body(body(
            behavior.content.slice(range),
            allowed,
            behavior.rate,
            pace.clone(),
            slot,
        ))
        .unwrap()
}

fn empty(status: StatusCode, name: header::HeaderName, value: &str) -> Response<Body> {
    let mut response = Response::new(Box::pin(futures_util::stream::empty()) as Body);
    *response.status_mut() = status;
    let value = HeaderValue::from_str(value).unwrap();
    response.headers_mut().insert(name, value);
    response
}

/// Sends `data` and cuts the response if `allowed` is less than the total.
fn body(data: Bytes, allowed: usize, rate: Option<u64>, pace: Pace, slot: Slot) -> Body {
    let state = (data, allowed, false, pace, slot);
    Box::pin(unfold(
        state,
        move |(mut data, allowed, ended, pace, slot)| async move {
            if ended || data.is_empty() {
                return None;
            }
            if allowed == 0 {
                // Gives the client time to receive what came before the cut.
                tokio::time::sleep(Duration::from_millis(50)).await;
                let error = Err(io::Error::other("cut"));
                return Some((error, (data, 0, true, pace, slot)));
            }
            let chunk = data.split_to(CHUNK.min(allowed).min(data.len()));
            if let Some(rate) = rate {
                let until = {
                    let mut next = pace.lock().unwrap();
                    // Makes up for system timer lag.
                    let start = (*next).max(Instant::now() - Duration::from_millis(100));
                    *next = start + Duration::from_secs_f64(chunk.len() as f64 / rate as f64);
                    *next
                };
                tokio::time::sleep_until(until).await;
            }
            let sent = chunk.len();
            slot.shared.sent.fetch_add(sent as u64, Ordering::SeqCst);
            Some((Ok(chunk), (data, allowed - sent, false, pace, slot)))
        },
    ))
}

/// Counts one concurrent response while it exists.
struct Slot {
    shared: Arc<Shared>,
    active: usize,
}

impl Slot {
    fn new(shared: Arc<Shared>) -> Self {
        let active = shared.active.fetch_add(1, Ordering::SeqCst) + 1;
        Self { shared, active }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.shared.active.fetch_sub(1, Ordering::SeqCst);
    }
}
