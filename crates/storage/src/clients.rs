//! HTTP clients shared between downloads.

use crate::Result;
use crate::types::Protocol;
use aidm_core::{ClientOptions, HttpClient};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// The system proxy and the network may change: after this, the client is rebuilt.
const CLIENT_LIFETIME: Duration = Duration::from_secs(10 * 60);

struct Cached {
    protocol: Protocol,
    proxy: Option<String>,
    direct: bool,
    ca_pem: Option<String>,
    created: Instant,
    client: Arc<HttpClient>,
}

#[derive(Default)]
pub(crate) struct Clients(Mutex<Vec<Cached>>);

impl Clients {
    /// The same client for the same options.
    pub fn get(
        &self,
        protocol: Protocol,
        proxy: Option<String>,
        direct: bool,
        ca_pem: Option<String>,
    ) -> Result<Arc<HttpClient>> {
        let mut clients = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        clients.retain(|cached| {
            cached.created.elapsed() < CLIENT_LIFETIME
                && cached.proxy == proxy
                && cached.direct == direct
                && cached.ca_pem == ca_pem
        });
        if let Some(cached) = clients.iter().find(|cached| cached.protocol == protocol) {
            return Ok(cached.client.clone());
        }
        let client = Arc::new(HttpClient::new(&ClientOptions {
            protocol: protocol.into(),
            proxy: proxy.clone(),
            direct,
            ca_pem: ca_pem.iter().map(|pem| pem.clone().into_bytes()).collect(),
            ..ClientOptions::default()
        })?);
        clients.push(Cached {
            protocol,
            proxy,
            direct,
            ca_pem,
            created: Instant::now(),
            client: client.clone(),
        });
        Ok(client)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn equal_options_share_the_client() {
        let clients = Clients::default();
        let get = |protocol, proxy: Option<&str>| {
            clients
                .get(protocol, proxy.map(str::to_owned), false, None)
                .unwrap()
        };
        let first = get(Protocol::Auto, None);
        let other = get(Protocol::Http1, None);
        assert!(!Arc::ptr_eq(&first, &other));
        assert!(Arc::ptr_eq(&first, &get(Protocol::Auto, None)));
        let proxied = get(Protocol::Auto, Some("http://127.0.0.1:9/"));
        assert!(!Arc::ptr_eq(&first, &proxied));
        let direct = clients.get(Protocol::Auto, None, true, None).unwrap();
        assert!(!Arc::ptr_eq(&first, &direct));
    }
}
