//! Manifest and segment requests, on top of the `aidm-core` transport.

use crate::{Error, MediaProgress, Result};
use aidm_core::header::{self, HeaderMap, HeaderValue};
use aidm_core::{HttpClient, Response, StatusCode, Url};
use base64::prelude::{BASE64_STANDARD, Engine};
use bytes::Bytes;
use std::sync::Arc;
use tokio::sync::watch;

/// Range with an exclusive end, never empty.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Range {
    pub start: u64,
    pub end: u64,
}

pub(crate) struct Session {
    client: Arc<HttpClient>,
    /// The origin of this URL is the only one that receives the user's headers.
    trusted: Url,
    headers: HeaderMap,
    max_retries: u32,
    pub progress: watch::Sender<MediaProgress>,
}

impl Session {
    pub fn new(
        client: &Arc<HttpClient>,
        url: &Url,
        headers: &HeaderMap,
        auth: Option<&(String, String)>,
        max_retries: u32,
        progress: watch::Sender<MediaProgress>,
    ) -> Result<Self> {
        if !is_http(url) {
            return Err(Error::InvalidOption("the URL must use http or https"));
        }
        let mut headers = headers.clone();
        // Controlled by this module or by the connection.
        for name in [
            header::HOST,
            header::CONNECTION,
            header::CONTENT_LENGTH,
            header::TRANSFER_ENCODING,
            header::UPGRADE,
            header::RANGE,
            header::IF_RANGE,
            header::IF_MATCH,
            header::IF_NONE_MATCH,
            header::IF_MODIFIED_SINCE,
            header::IF_UNMODIFIED_SINCE,
        ] {
            headers.remove(name);
        }
        if let Some((user, password)) = auth {
            let text = BASE64_STANDARD.encode(format!("{user}:{password}"));
            let mut value =
                HeaderValue::from_str(&format!("Basic {text}")).expect("base64 is ASCII only");
            value.set_sensitive(true);
            headers.insert(header::AUTHORIZATION, value);
        }
        Ok(Self {
            client: client.clone(),
            trusted: url.clone(),
            headers,
            max_retries,
            progress,
        })
    }

    /// A single attempt. With `range`, only the exact range is accepted.
    pub async fn get(&self, url: &Url, range: Option<Range>) -> Result<Response> {
        let response = self.send(url, range).await?;
        let Some(range) = range else {
            if response.status() != StatusCode::OK {
                return Err(Error::InvalidResponse("expected status 200"));
            }
            return Ok(response);
        };
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(Error::InvalidResponse(
                "the server ignored the requested range",
            ));
        }
        match content_range(&response) {
            Some((start, end, _)) if (start, end) == (range.start, range.end - 1) => Ok(response),
            _ => Err(Error::InvalidResponse(
                "range differs from the request or lacks Content-Range",
            )),
        }
    }

    /// Size and ETag, if the server accepts ranges.
    pub async fn probe(&self, url: &Url) -> Result<Option<(u64, Option<String>)>> {
        self.retry(async || {
            let response = match self.send(url, Some(Range { start: 0, end: 1 })).await {
                Err(error) if error.status() == Some(416) => return Ok(None),
                other => other?,
            };
            Ok(match content_range(&response) {
                Some((0, 0, Some(total))) if response.status() == StatusCode::PARTIAL_CONTENT => {
                    Some((total, strong_etag(&response)))
                }
                _ => None,
            })
        })
        .await
    }

    /// Downloads a small resource and also returns the final URL.
    pub async fn fetch(&self, url: &Url, limit: usize) -> Result<(Url, Vec<u8>)> {
        self.retry(async || {
            let mut response = self.get(url, None).await?;
            let url = response.url().clone();
            let mut body = Vec::new();
            while let Some(chunk) = self.chunk(&mut response).await? {
                if chunk.len() > limit - body.len() {
                    return Err(Error::Limit("response too large"));
                }
                body.extend_from_slice(&chunk);
            }
            Ok((url, body))
        })
        .await
    }

    /// Next chunk of the body, already counted in the progress.
    pub async fn chunk(&self, response: &mut Response) -> Result<Option<Bytes>> {
        let chunk = self.client.chunk(response).await?;
        if let Some(chunk) = &chunk {
            let length = chunk.len() as u64;
            self.progress.send_modify(|p| p.received += length);
        }
        Ok(chunk)
    }

    pub async fn retry<T>(&self, mut operation: impl AsyncFnMut() -> Result<T>) -> Result<T> {
        let mut failures = 0;
        loop {
            match operation().await {
                Err(Error::Network(error))
                    if error.is_transient() && failures < self.max_retries =>
                {
                    failures += 1;
                    tracing::debug!(%error, failures, "retrying");
                    tokio::time::sleep(error.retry_delay(failures)).await;
                }
                result => return result,
            }
        }
    }

    async fn send(&self, url: &Url, range: Option<Range>) -> Result<Response> {
        let mut headers = self.headers.clone();
        if let Some(range) = range {
            let value = format!("bytes={}-{}", range.start, range.end - 1);
            headers.insert(header::RANGE, value.parse().expect("digits only"));
        }
        let response = self.client.fetch(url, &headers, &self.trusted).await?;
        if response
            .headers()
            .get(header::CONTENT_ENCODING)
            .is_some_and(|value| !value.as_bytes().eq_ignore_ascii_case(b"identity"))
        {
            return Err(Error::InvalidResponse("unrequested compression"));
        }
        Ok(response)
    }
}

pub(crate) fn is_http(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https")
}

/// Weak ETags do not guarantee identical bytes.
pub(crate) fn strong_etag(response: &Response) -> Option<String> {
    let value = response.headers().get(header::ETAG)?.to_str().ok()?.trim();
    value.starts_with('"').then(|| value.to_owned())
}

/// Reads `bytes start-end/total`, with an inclusive end and optional total.
pub(crate) fn content_range(response: &Response) -> Option<(u64, u64, Option<u64>)> {
    let value = response.headers().get(header::CONTENT_RANGE)?;
    let (unit, rest) = value.to_str().ok()?.trim().split_once(' ')?;
    let (range, total) = rest.trim().split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let total = match total {
        "*" => None,
        total => Some(total.parse().ok()?),
    };
    let (start, end) = (start.parse().ok()?, end.parse().ok()?);
    (unit.eq_ignore_ascii_case("bytes") && start <= end && total.is_none_or(|total| end < total))
        .then_some((start, end, total))
}
