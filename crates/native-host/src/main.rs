//! Bridge between the browser extension and the desktop app.
//!
//! The browser starts this program with its own arguments (the extension origin
//! or the manifest path). In that mode, only the protocol may go to standard
//! output. With one of the subcommands, it manages its own registration.

mod bridge;
mod install;

use std::{
    env,
    io::{self, IsTerminal},
    process::ExitCode,
};

use clap::{Args, Parser, Subcommand};
use install::{Browser, Locations};

#[derive(Parser)]
#[command(
    name = "aidm-native-host",
    version,
    about = "Connects the browser to the download manager"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Registers the host in the current user's browsers
    Install {
        #[command(flatten)]
        browsers: Browsers,
        /// Extension ID, if different from the default. Can be repeated
        #[arg(long = "extension-id", value_parser = install::ExtensionId::parse)]
        extension_ids: Vec<install::ExtensionId>,
    },
    /// Removes the host registration
    Uninstall(Browsers),
    /// Shows where the host is registered
    Status(Browsers),
}

#[derive(Args)]
struct Browsers {
    /// Affected browsers. Without this option, all of them
    #[arg(long = "browser", value_enum, value_delimiter = ',')]
    list: Vec<Browser>,
    /// Linux: system-wide registration (/etc and /usr/lib), for all users.
    /// Requires root; the .deb package uses it on install and removal
    #[cfg(all(unix, not(target_os = "macos")))]
    #[arg(long)]
    system: bool,
}

impl Browsers {
    fn get(&self) -> &[Browser] {
        if self.list.is_empty() {
            &Browser::ALL
        } else {
            &self.list
        }
    }
}

fn main() -> ExitCode {
    let is_command = env::args().nth(1).map_or(io::stdin().is_terminal(), |arg| {
        matches!(
            arg.as_str(),
            "install" | "uninstall" | "status" | "help" | "--help" | "-h" | "--version" | "-V"
        )
    });
    let result = if is_command {
        run_command(Cli::parse().command)
    } else {
        bridge::run()
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_command(command: Command) -> anyhow::Result<()> {
    let browsers = match &command {
        Command::Install { browsers, .. } => browsers,
        Command::Uninstall(browsers) | Command::Status(browsers) => browsers,
    };
    #[cfg(all(unix, not(target_os = "macos")))]
    let locations = if browsers.system {
        Locations::system()
    } else {
        Locations::current_user()?
    };
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let locations = Locations::current_user()?;
    #[cfg(windows)]
    if matches!(command, Command::Uninstall(_)) {
        install::check_removal(browsers.get())?;
    }
    for &browser in browsers.get() {
        let message = match &command {
            Command::Install { extension_ids, .. } => {
                install::install(&locations, browser, &env::current_exe()?, extension_ids)?;
                "registered".into()
            }
            Command::Uninstall(_) => {
                install::uninstall(&locations, browser)?;
                "registration removed".into()
            }
            Command::Status(_) => install::status(&locations, browser)?.to_string(),
        };
        println!("{}: {message}", browser.name());
    }
    if cfg!(windows) && matches!(command, Command::Install { .. }) {
        println!("On Windows, Brave uses the same registration as Chrome.");
    }
    Ok(())
}
