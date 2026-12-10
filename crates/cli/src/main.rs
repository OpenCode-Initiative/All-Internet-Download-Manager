mod args;
mod display;

use aidm_core::{CancellationToken, Error, HttpClient, Progress, download};
use args::Args;
use clap::Parser;
use display::Display;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use tracing_subscriber::filter::{EnvFilter, FilterExt, filter_fn};
use tracing_subscriber::prelude::*;

/// Conventional exit code for programs stopped by Ctrl+C.
const INTERRUPTED: u8 = 130;

fn main() -> ExitCode {
    init_logs();
    match run(Args::parse()) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn init_logs() {
    // Only the project's own code: HTTP libraries may log URLs and headers.
    let own = filter_fn(|metadata| metadata.target().starts_with("aidm"));
    let layer = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_filter(EnvFilter::from_default_env().and(own));
    tracing_subscriber::registry().with(layer).init();
}

fn run(args: Args) -> Result<ExitCode, String> {
    let options = args.client_options()?;
    let request = args.download_request()?;
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    runtime.block_on(async {
        let client = HttpClient::new(&options).map_err(|error| error.to_string())?;
        let (sender, receiver) = watch::channel(Progress::default());
        let cancel = CancellationToken::new();
        tokio::spawn(cancel_on_ctrl_c(cancel.clone()));

        let mut display = Display::new(receiver.clone());
        let download = download(Arc::new(client), request, sender, cancel);
        tokio::pin!(download);
        let mut tick = tokio::time::interval(Duration::from_millis(200));
        let result = loop {
            tokio::select! {
                result = &mut download => break result,
                _ = tick.tick() => display.update(),
            }
        };
        display.finish();

        match result {
            Ok(outcome) => {
                eprintln!(
                    "Done: {} over {}{}",
                    display::bytes(outcome.size),
                    display::version(outcome.version),
                    match outcome.resumed_from {
                        0 => String::new(),
                        bytes => format!(", {} reused", display::bytes(bytes)),
                    }
                );
                println!("{}", outcome.path.display());
                Ok(ExitCode::SUCCESS)
            }
            Err(Error::Cancelled) => {
                // There are segments only when the server allows resuming.
                eprintln!(
                    "{}",
                    if receiver.borrow().segments.is_empty() {
                        "Interrupted. There is no progress to resume."
                    } else {
                        "Interrupted. Progress saved: run the command again to continue."
                    }
                );
                Ok(ExitCode::from(INTERRUPTED))
            }
            Err(error) => Err(error.to_string()),
        }
    })
}

/// The first Ctrl+C saves and exits. The second exits immediately.
async fn cancel_on_ctrl_c(cancel: CancellationToken) {
    if tokio::signal::ctrl_c().await.is_ok() {
        cancel.cancel();
        if tokio::signal::ctrl_c().await.is_ok() {
            std::process::exit(INTERRUPTED.into());
        }
    }
}
