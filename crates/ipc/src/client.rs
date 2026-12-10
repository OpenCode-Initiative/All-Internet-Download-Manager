use std::io;

use tokio::time::timeout;

use crate::{CLIENT_TIMEOUT, Endpoint, Error, Request, Response, read_frame, write_frame};

/// Sends a request to the current user's app.
pub async fn send(request: &Request) -> Result<Response, Error> {
    send_to(&Endpoint::current_user()?, request).await
}

/// Like [`send`], with a chosen endpoint.
pub async fn send_to(endpoint: &Endpoint, request: &Request) -> Result<Response, Error> {
    request.validate()?;
    let body = serde_json::to_vec(request)?;
    timeout(CLIENT_TIMEOUT, async {
        let mut stream = endpoint.connect().await?;
        write_frame(&mut stream, &body).await?;
        let response = read_frame(&mut stream)
            .await?
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        Ok(serde_json::from_slice(&response)?)
    })
    .await
    .map_err(|_| Error::Timeout)?
}
