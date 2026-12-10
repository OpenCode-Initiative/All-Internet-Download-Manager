//! Local server, fake ffmpeg and sample content.

use aidm_core::{CancellationToken, ClientOptions, HttpClient, Url};
use aidm_media::*;
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::{HeaderMap, Request, Response, Version, header, service::service_fn};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::conn::auto;
use rcgen::{
    BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair, KeyUsagePurpose,
};
use std::collections::HashMap;
use std::convert::Infallible;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::{net::TcpListener, sync::watch};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::pki_types::PrivateKeyDer;
use tokio_rustls::rustls::{ServerConfig, crypto::aws_lc_rs};

#[derive(Clone)]
pub enum Route {
    Body(Vec<u8>),
    Redirect(String),
    /// Fails this many times, then responds.
    Flaky(u32, Vec<u8>),
    Status(u16),
    Hang,
}

pub struct Seen {
    path: String,
    headers: HeaderMap,
    version: Version,
}

#[derive(Default)]
pub struct State {
    routes: Mutex<HashMap<String, Route>>,
    pub requests: Mutex<Vec<Seen>>,
    alt_svc: Mutex<Option<String>>,
}

pub struct Server {
    pub state: Arc<State>,
    pub origin: String,
    pub port: u16,
    pub ca_pem: Vec<u8>,
}

impl Server {
    /// HTTP/1.1 without TLS.
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = Arc::new(State::default());
        tokio::spawn(serve_tcp(listener, None, state.clone()));
        Self {
            state,
            origin: format!("http://{address}"),
            port: address.port(),
            ca_pem: Vec::new(),
        }
    }

    /// TLS with a private CA: HTTP/2 over TCP, HTTP/3 over UDP, or both on the same port.
    pub async fn secure(http2: bool, http3: bool) -> Self {
        let (tls, ca_pem) = tls_config();
        let (listener, endpoint) = loop {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            if !http3 {
                break (listener, None);
            }
            // The same port may be taken on UDP: try another one.
            if let Ok(endpoint) = quic_endpoint(&tls, listener.local_addr().unwrap()) {
                break (listener, Some(endpoint));
            }
        };
        let address = listener.local_addr().unwrap();
        let state = Arc::new(State::default());
        if let Some(endpoint) = endpoint {
            tokio::spawn(serve_http3(endpoint, state.clone()));
        }
        if http2 {
            let acceptor = TlsAcceptor::from(with_alpn(&tls, b"h2"));
            tokio::spawn(serve_tcp(listener, Some(acceptor), state.clone()));
        }
        Self {
            state,
            origin: format!("https://{address}"),
            port: address.port(),
            ca_pem,
        }
    }

    pub fn route(&self, path: &str, route: Route) {
        self.state.routes.lock().unwrap().insert(path.into(), route);
    }

    pub fn route_of(&self, path: &str) -> Option<Route> {
        self.state.routes.lock().unwrap().get(path).cloned()
    }

    pub fn body(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.route(path, Route::Body(body.into()));
    }

    pub fn url(&self, path: &str) -> Url {
        format!("{}{path}", self.origin).parse().unwrap()
    }

    /// Advertises HTTP/3 on the same port in every response.
    pub fn advertise(&self) {
        *self.state.alt_svc.lock().unwrap() = Some(format!("h3=\":{}\"; ma=600", self.port));
    }

    pub fn headers_of(&self, path: &str) -> Vec<HeaderMap> {
        let requests = self.state.requests.lock().unwrap();
        let found = requests.iter().filter(|seen| seen.path == path);
        found.map(|seen| seen.headers.clone()).collect()
    }

    pub fn versions(&self) -> Vec<Version> {
        let requests = self.state.requests.lock().unwrap();
        requests.iter().map(|seen| seen.version).collect()
    }
}

fn tls_config() -> (ServerConfig, Vec<u8>) {
    let mut params = CertificateParams::new(Vec::new()).unwrap();
    params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign];
    // Windows confuses different authorities that share a name.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let name = format!("aidm media {} {id}", std::process::id());
    params.distinguished_name.push(DnType::CommonName, name);
    let ca = CertifiedIssuer::self_signed(params, KeyPair::generate().unwrap()).unwrap();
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

fn with_alpn(tls: &ServerConfig, version: &[u8]) -> Arc<ServerConfig> {
    let mut tls = tls.clone();
    tls.alpn_protocols = vec![version.to_vec()];
    Arc::new(tls)
}

fn quic_endpoint(tls: &ServerConfig, address: SocketAddr) -> std::io::Result<quinn::Endpoint> {
    let crypto = quinn::crypto::rustls::QuicServerConfig::try_from(with_alpn(tls, b"h3")).unwrap();
    quinn::Endpoint::server(quinn::ServerConfig::with_crypto(Arc::new(crypto)), address)
}

async fn serve_tcp(listener: TcpListener, acceptor: Option<TlsAcceptor>, state: Arc<State>) {
    while let Ok((stream, _)) = listener.accept().await {
        let (acceptor, state) = (acceptor.clone(), state.clone());
        tokio::spawn(async move {
            let Some(acceptor) = acceptor else {
                return serve_connection(stream, state).await;
            };
            if let Ok(stream) = acceptor.accept(stream).await {
                serve_connection(stream, state).await;
            }
        });
    }
}

async fn serve_connection<T>(stream: T, state: Arc<State>)
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let service = service_fn(move |request: Request<Incoming>| {
        let response = respond(state.clone(), request.map(|_| ()));
        async move { Ok::<_, Infallible>(response.await) }
    });
    let _ = auto::Builder::new(TokioExecutor::new())
        .serve_connection(TokioIo::new(stream), service)
        .await;
}

async fn serve_http3(endpoint: quinn::Endpoint, state: Arc<State>) {
    while let Some(incoming) = endpoint.accept().await {
        let state = state.clone();
        tokio::spawn(async move {
            let Ok(connection) = incoming.await else {
                return;
            };
            let connection = h3_quinn::Connection::new(connection);
            let mut connection = h3::server::Connection::<_, Bytes>::new(connection)
                .await
                .unwrap();
            while let Ok(Some(resolver)) = connection.accept().await {
                let state = state.clone();
                tokio::spawn(async move {
                    let Ok((request, mut stream)) = resolver.resolve_request().await else {
                        return;
                    };
                    let (parts, body) = respond(state, request).await.into_parts();
                    let body = body.collect().await.unwrap().to_bytes();
                    let head = Response::from_parts(parts, ());
                    if stream.send_response(head).await.is_ok()
                        && stream.send_data(body).await.is_ok()
                    {
                        let _ = stream.finish().await;
                    }
                });
            }
        });
    }
}

async fn respond(state: Arc<State>, request: Request<()>) -> Response<Full<Bytes>> {
    let path = request.uri().path().to_owned();
    let headers = request.headers().clone();
    state.requests.lock().unwrap().push(Seen {
        path: path.clone(),
        headers: headers.clone(),
        version: request.version(),
    });
    let route = {
        let mut routes = state.routes.lock().unwrap();
        match routes.get_mut(&path) {
            Some(Route::Flaky(failures, _)) if *failures > 0 => {
                *failures -= 1;
                Route::Status(503)
            }
            Some(Route::Flaky(_, body)) => Route::Body(body.clone()),
            Some(route) => route.clone(),
            None => Route::Status(404),
        }
    };
    let mut response = Response::builder();
    if let Some(value) = &*state.alt_svc.lock().unwrap() {
        response = response.header(header::ALT_SVC, value);
    }
    let response = match route {
        Route::Hang => std::future::pending().await,
        Route::Status(code) => response
            .status(code)
            .header(header::RETRY_AFTER, "0")
            .body(Full::default()),
        Route::Redirect(to) => response
            .status(302)
            .header(header::LOCATION, to)
            .body(Full::default()),
        Route::Flaky(..) => unreachable!(),
        Route::Body(body) => match headers.get(header::RANGE) {
            None => response.body(Full::from(body)),
            Some(range) => {
                let range = range.to_str().unwrap().strip_prefix("bytes=").unwrap();
                let (start, end) = range.split_once('-').unwrap();
                let (start, end): (usize, usize) = (start.parse().unwrap(), end.parse().unwrap());
                response
                    .status(206)
                    .header(
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{}", body.len()),
                    )
                    .body(Full::from(body[start..=end].to_vec()))
            }
        },
    };
    response.unwrap()
}

/// Segment with an MP4 signature and recognizable content.
pub fn segment(text: &str) -> Vec<u8> {
    [b"\0\0\0\x08styp", text.as_bytes()].concat()
}

pub struct Setup {
    pub server: Server,
    pub client: Arc<HttpClient>,
    pub root: TempDir,
    ffmpeg: PathBuf,
}

impl Setup {
    pub async fn new() -> Self {
        Self::with(Server::start().await, &ClientOptions::default())
    }

    pub fn with(server: Server, options: &ClientOptions) -> Self {
        // Same volume as the executable, so a hard link works.
        let root = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
        let name = format!("fake_ffmpeg{}", std::env::consts::EXE_SUFFIX);
        let built = std::env::current_exe()
            .unwrap()
            .ancestors()
            .map(|path| path.join("examples").join(&name))
            .find(|path| path.is_file())
            .expect("build with `cargo test -p aidm-media`, which includes the examples");
        let ffmpeg = root.path().join(&name);
        fs::hard_link(built, &ffmpeg).unwrap();
        fs::create_dir(root.path().join("out")).unwrap();
        Self {
            server,
            client: HttpClient::new(options).unwrap().into(),
            root,
            ffmpeg,
        }
    }

    pub fn out(&self) -> PathBuf {
        self.root.path().join("out")
    }

    pub fn request(&self, path: &str) -> MediaRequest {
        let mut request = MediaRequest::new(self.server.url(path), self.out());
        request.ffmpeg = Some(self.ffmpeg.clone());
        request.max_retries = 2;
        request
    }

    /// Downloads and confirms the result, as the caller that records it does.
    pub async fn run(&self, request: MediaRequest) -> Result<MediaOutcome> {
        let outcome = self.control(request, &Control::default()).await?;
        remove_temporary(&outcome.temporary).unwrap();
        Ok(outcome)
    }

    /// Downloads without confirming.
    pub async fn control(&self, request: MediaRequest, control: &Control) -> Result<MediaOutcome> {
        download_media(
            &self.client,
            request,
            control.progress.clone(),
            control.cancel.clone(),
            control.finish.clone(),
        )
        .await
    }

    pub async fn inspect(&self, path: &str) -> Result<MediaInfo> {
        let url = self.server.url(path);
        inspect(&self.client, &url, &Default::default(), None).await
    }

    /// Names in the destination folder.
    pub fn files(&self) -> Vec<String> {
        let mut files: Vec<_> = fs::read_dir(self.out())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        files
    }
}

#[derive(Default)]
pub struct Control {
    pub progress: watch::Sender<MediaProgress>,
    pub cancel: CancellationToken,
    pub finish: CancellationToken,
}

impl Control {
    pub async fn wait(&self, condition: impl FnMut(&MediaProgress) -> bool) {
        let mut observed = self.progress.subscribe();
        let wait = tokio::time::timeout(
            std::time::Duration::from_secs(60),
            observed.wait_for(condition),
        );
        let reached = wait.await.is_ok_and(|result| result.is_ok());
        assert!(reached, "{:?}", self.now());
    }

    pub fn now(&self) -> MediaProgress {
        self.progress.borrow().clone()
    }
}

pub fn read(path: &Path) -> String {
    String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned()
}

pub const MASTER: &str = "#EXTM3U\n\
    #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g\",NAME=\"Portuguese\",LANGUAGE=\"pt\",DEFAULT=YES,URI=\"pt.m3u8\"\n\
    #EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g\",NAME=\"English\",LANGUAGE=\"en\",URI=\"en.m3u8\"\n\
    #EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=640x360,CODECS=\"avc1.4d,mp4a.40.2\",FRAME-RATE=25,AUDIO=\"g\"\nlow.m3u8\n\
    #EXT-X-STREAM-INF:BANDWIDTH=900,RESOLUTION=1920x1080,CODECS=\"avc1.64,mp4a.40.2\",FRAME-RATE=50,AUDIO=\"g\"\nhigh.m3u8\n";

pub fn serve_master(server: &Server) {
    // The redirect changes the base of relative URLs.
    server.route("/start", Route::Redirect("/v/master.m3u8".into()));
    server.body("/v/master.m3u8", MASTER);
    for name in ["low", "high", "pt", "en"] {
        server.body(
            &format!("/v/{name}.m3u8"),
            format!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\n{name}-0\n#EXTINF:2,\n{name}-1\n#EXT-X-ENDLIST"
            ),
        );
        for index in 0..2 {
            let name = format!("{name}-{index}");
            server.body(&format!("/v/{name}"), segment(&format!("<{name}>")));
        }
    }
}
