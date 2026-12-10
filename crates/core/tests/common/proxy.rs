//! HTTP and SOCKS5 test proxy.

use std::io;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Http,
    Socks5,
}

/// Accepted credentials, also in HTTP header form.
pub const USER: &str = "ana";
pub const PASSWORD: &str = "secret";
const BASIC: &str = "Basic YW5hOnNlY3JldA==";

#[derive(Default)]
struct Shared {
    targets: Mutex<Vec<String>>,
    refused: AtomicUsize,
}

pub struct Proxy {
    shared: Arc<Shared>,
    pub address: SocketAddr,
}

impl Proxy {
    /// Every target goes to 127.0.0.1 on the requested port: a name that does
    /// not exist works only if it really is handed to the proxy.
    pub async fn start(kind: Kind, authenticated: bool) -> Self {
        let shared = Arc::new(Shared::default());
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let state = shared.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let shared = state.clone();
                tokio::spawn(async move {
                    let _ = match kind {
                        Kind::Http => http(stream, authenticated, &shared).await,
                        Kind::Socks5 => socks5(stream, authenticated, &shared).await,
                    };
                });
            }
        });
        Self { shared, address }
    }

    /// Accepted targets, as requested.
    pub fn targets(&self) -> MutexGuard<'_, Vec<String>> {
        self.shared.targets.lock().unwrap()
    }

    /// Connections refused for a missing or wrong password.
    pub fn refused(&self) -> usize {
        self.shared.refused.load(Ordering::SeqCst)
    }
}

impl Shared {
    async fn connect(&self, target: String) -> io::Result<TcpStream> {
        let port = target.rsplit_once(':').unwrap().1.parse::<u16>().unwrap();
        self.targets.lock().unwrap().push(target);
        TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await
    }

    fn refuse(&self) {
        self.refused.fetch_add(1, Ordering::SeqCst);
    }
}

async fn http(mut client: TcpStream, authenticated: bool, shared: &Shared) -> io::Result<()> {
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(client.read_u8().await?);
    }
    let head = String::from_utf8(head).unwrap();
    let (first, headers) = head.trim_end().split_once("\r\n").unwrap();
    let mut credentials = None;
    let mut forwarded = String::new();
    for line in headers.lines() {
        let (name, value) = line.split_once(": ").unwrap();
        if name.eq_ignore_ascii_case("proxy-authorization") {
            credentials = Some(value);
        } else if !name.eq_ignore_ascii_case("connection") {
            forwarded.push_str(&format!("{line}\r\n"));
        }
    }
    if authenticated && credentials != Some(BASIC) {
        shared.refuse();
        let refusal = "HTTP/1.1 407 Proxy Authentication Required\r\n\
            Proxy-Authenticate: Basic realm=\"test\"\r\n\
            Content-Length: 0\r\nConnection: close\r\n\r\n";
        return client.write_all(refusal.as_bytes()).await;
    }

    let mut words = first.split(' ');
    let (method, target) = (words.next().unwrap(), words.next().unwrap());
    let mut server;
    if method == "CONNECT" {
        server = shared.connect(target.into()).await?;
        client.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await?;
    } else {
        let (host, path) = target
            .strip_prefix("http://")
            .and_then(|target| target.split_once('/'))
            .unwrap();
        server = shared.connect(host.into()).await?;
        // One request per connection: further ones would have to be read here.
        let request = format!("{method} /{path} HTTP/1.1\r\n{forwarded}Connection: close\r\n\r\n");
        server.write_all(request.as_bytes()).await?;
    }
    copy_bidirectional(&mut client, &mut server).await?;
    Ok(())
}

/// RFC 1928 and RFC 1929.
async fn socks5(mut client: TcpStream, authenticated: bool, shared: &Shared) -> io::Result<()> {
    assert_eq!(client.read_u8().await?, 5);
    let methods = field(&mut client).await?;
    let method = if authenticated { 2 } else { 0 };
    if !methods.contains(&method) {
        shared.refuse();
        return client.write_all(&[5, 0xff]).await;
    }
    client.write_all(&[5, method]).await?;
    if authenticated {
        assert_eq!(client.read_u8().await?, 1);
        let user = field(&mut client).await?;
        let password = field(&mut client).await?;
        if (user.as_slice(), password.as_slice()) != (USER.as_bytes(), PASSWORD.as_bytes()) {
            shared.refuse();
            return client.write_all(&[1, 1]).await;
        }
        client.write_all(&[1, 0]).await?;
    }

    let mut request = [0; 4];
    client.read_exact(&mut request).await?;
    assert_eq!(request[..3], [5, 1, 0]);
    let host = match request[3] {
        1 => Ipv4Addr::from(client.read_u32().await?).to_string(),
        3 => String::from_utf8(field(&mut client).await?).unwrap(),
        other => panic!("unexpected address type: {other}"),
    };
    let port = client.read_u16().await?;
    let mut server = shared.connect(format!("{host}:{port}")).await?;
    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    copy_bidirectional(&mut client, &mut server).await?;
    Ok(())
}

/// One length byte, then the content.
async fn field(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    let mut value = vec![0; stream.read_u8().await?.into()];
    stream.read_exact(&mut value).await?;
    Ok(value)
}
