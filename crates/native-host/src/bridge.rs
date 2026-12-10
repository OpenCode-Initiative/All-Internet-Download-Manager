//! Native Messaging over standard input and output.

use std::{
    env, io,
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};

use aidm_ipc::{Endpoint, Error, Request, Response, read_frame, send_to, write_frame};
use anyhow::{Context, bail};
use tokio::time::{Instant, sleep, timeout};

const PING_TIMEOUT: Duration = Duration::from_secs(2);
const START_TIMEOUT: Duration = Duration::from_secs(10);

#[tokio::main(flavor = "current_thread")]
pub async fn run() -> anyhow::Result<()> {
    let mut stdin = tokio::io::stdin();
    let mut stdout = tokio::io::stdout();
    loop {
        let message = read_frame(&mut stdin).await;
        // After a read error there is no way to find the next message.
        let (response, end) = match message {
            Ok(None) => return Ok(()),
            Ok(Some(body)) => (respond(&body).await, false),
            Err(e) => (Response::error(e), true),
        };
        write_frame(&mut stdout, &serde_json::to_vec(&response)?).await?;
        if end {
            return Ok(());
        }
    }
}

async fn respond(body: &[u8]) -> Response {
    forward(body)
        .await
        .unwrap_or_else(|e| Response::error(format!("{e:#}")))
}

async fn forward(body: &[u8]) -> anyhow::Result<Response> {
    let request: Request = serde_json::from_slice(body).context("invalid message")?;
    request.validate()?;
    let endpoint = Endpoint::current_user()?;
    let state = ping(&endpoint).await;
    if request == Request::Ping {
        // Checking the state must not open the app.
        state?;
        return Ok(Response::Ok);
    }
    match state {
        Ok(()) => {}
        Err(Error::NotRunning) => start_app(&endpoint).await?,
        Err(e) => return Err(e.into()),
    }
    Ok(send_to(&endpoint, &request).await?)
}

async fn ping(endpoint: &Endpoint) -> Result<(), Error> {
    timeout(PING_TIMEOUT, send_to(endpoint, &Request::Ping))
        .await
        .map_err(|_| Error::Timeout)?
        .map(drop)
}

async fn start_app(endpoint: &Endpoint) -> anyhow::Result<()> {
    let app = env::current_exe()?.with_file_name(format!("aidm{}", env::consts::EXE_SUFFIX));
    if !app.is_file() {
        bail!("the app is not running and was not found next to the host");
    }
    spawn_detached(&app).context("could not start the app")?;
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        match ping(endpoint).await {
            Ok(()) => return Ok(()),
            // Waiting does not change the channel's owner or permissions.
            Err(e @ (Error::AccessDenied | Error::ForeignServer)) => return Err(e.into()),
            Err(_) => {}
        }
        sleep(Duration::from_millis(150)).await;
    }
    bail!("the app was started but did not respond in time")
}

fn command(app: &Path) -> Command {
    let mut command = Command::new(app);
    command
        .arg("--hidden")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// The browser may end the host along with its whole job. The app must leave it.
#[cfg(windows)]
fn spawn_detached(app: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;

    const DETACHED_PROCESS: u32 = 0x0000_0008;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
    const FLAGS: u32 = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;

    command(app)
        .creation_flags(FLAGS | CREATE_BREAKAWAY_FROM_JOB)
        .spawn()
        // Some jobs do not allow leaving.
        .or_else(|_| command(app).creation_flags(FLAGS).spawn())
        .map(drop)
}

/// A separate group keeps signals sent to the host from reaching the app.
#[cfg(unix)]
fn spawn_detached(app: &Path) -> io::Result<()> {
    use std::os::unix::process::CommandExt;

    command(app).process_group(0).spawn().map(drop)
}
