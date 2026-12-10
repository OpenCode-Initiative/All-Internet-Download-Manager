use std::{sync::Arc, time::Duration};

use tokio::{sync::Semaphore, task::JoinSet, time::timeout};

use crate::{
    Endpoint, Error, HANDLER_TIMEOUT, IO_TIMEOUT, Request, Response,
    endpoint::{Listener, Stream},
    read_frame, write_frame,
};

const MAX_CONNECTIONS: usize = 32;
/// Time to finish in-flight requests when shutting down.
const DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

/// App server. While it exists, no other instance can take the same endpoint.
pub struct Server(Listener);

impl Server {
    /// Takes the endpoint. Returns [`Error::AlreadyRunning`] if another instance
    /// is active. Must be called inside a tokio runtime.
    pub fn bind(endpoint: &Endpoint) -> Result<Self, Error> {
        endpoint.listen().map(Self)
    }

    /// Serves until `cancel` fires. The handler only gets validated requests
    /// and must answer `Ok` only after the download is safely stored in the
    /// app, because the browser discards its own copy right after. If it takes
    /// longer than [`HANDLER_TIMEOUT`], the handler is cancelled and the client
    /// gets an error.
    pub async fn serve<H, F>(self, handler: H, cancel: impl Future<Output = ()>)
    where
        H: Fn(Request) -> F + Send + Sync + 'static,
        F: Future<Output = Response> + Send + 'static,
    {
        let handler = Arc::new(handler);
        let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
        let mut connections = JoinSet::new();
        tokio::pin!(cancel);
        loop {
            let accept = async {
                let slot = slots.clone().acquire_owned().await;
                (slot, self.0.accept().await)
            };
            tokio::select! {
                () = &mut cancel => break,
                // Reaps finished tasks.
                Some(_) = connections.join_next() => {}
                (slot, stream) = accept => match stream {
                    Ok(stream) => {
                        let handler = handler.clone();
                        connections.spawn(async move {
                            let _slot = slot;
                            handle(stream, &*handler).await;
                        });
                    }
                    // Avoids a tight loop if a system resource runs out.
                    Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
                },
            }
        }
        let _ = timeout(DRAIN_TIMEOUT, async {
            while connections.join_next().await.is_some() {}
        })
        .await;
    }
}

async fn handle<H, F>(mut stream: impl Stream, handler: &H)
where
    H: Fn(Request) -> F,
    F: Future<Output = Response>,
{
    let request = match timeout(IO_TIMEOUT, read_frame(&mut stream)).await {
        Ok(Ok(Some(body))) => parse(&body),
        Ok(Err(e)) => Err(e.into()),
        // The client gave up or did not send the whole message.
        Ok(Ok(None)) | Err(_) => return,
    };
    let response = match request {
        Ok(request) => timeout(HANDLER_TIMEOUT, handler(request))
            .await
            .unwrap_or_else(|_| Response::error("the app took too long to respond")),
        Err(e) => Response::error(e),
    };
    let Ok(body) = serde_json::to_vec(&response) else {
        return;
    };
    // If the client already left, there is no one to tell.
    let _ = timeout(IO_TIMEOUT, write_frame(&mut stream, &body)).await;
}

fn parse(body: &[u8]) -> Result<Request, Error> {
    let request: Request = serde_json::from_slice(body)?;
    request.validate()?;
    Ok(request)
}
