use aidm_core::header::{HeaderMap, HeaderName, HeaderValue};
use aidm_core::{ClientOptions, DownloadRequest, Limiter, ProtocolMode, Url};
use clap::Parser;
use std::io::IsTerminal;
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::sync::Arc;

const PASSWORD_VARIABLE: &str = "AIDM_PASSWORD";

/// Downloads a file over HTTP, with multiple connections and resume support.
#[derive(Parser)]
#[command(name = "aidm-cli", version)]
pub struct Args {
    /// http or https URL of the file
    url: String,
    /// Destination folder
    #[arg(short = 'd', long = "dir", value_name = "FOLDER", default_value = ".")]
    directory: PathBuf,
    /// Folder for partial data until the download finishes. Without it, it stays next to the destination
    #[arg(long = "temp-dir", value_name = "FOLDER")]
    temp_dir: Option<PathBuf>,
    /// File name, instead of the one suggested by the server
    #[arg(short = 'o', long, value_name = "NAME")]
    name: Option<String>,
    /// Concurrent connections, from 1 to 32
    #[arg(short, long, value_name = "N", default_value_t = 8, value_parser = clap::value_parser!(u8).range(1..=32))]
    connections: u8,
    /// HTTP version: auto, http1, http2, or http3
    #[arg(short, long, value_name = "MODE", default_value = "auto")]
    protocol: ProtocolMode,
    /// Speed limit per second, such as 500K, 2M, or 1.5M
    #[arg(short, long, value_name = "SPEED", value_parser = parse_speed)]
    limit: Option<NonZeroU64>,
    /// http, https, or socks5 proxy, instead of the system proxy
    #[arg(long, value_name = "URL")]
    proxy: Option<String>,
    /// Additional header, such as "Name: value". Can be repeated
    #[arg(short = 'H', long = "header", value_name = "HEADER")]
    headers: Vec<String>,
    /// User name. The password comes from the AIDM_PASSWORD variable or is asked for in the terminal
    #[arg(short, long, value_name = "USER")]
    user: Option<String>,
    /// Expected SHA-256, in hexadecimal
    #[arg(long, value_name = "HASH", value_parser = parse_sha256)]
    sha256: Option<[u8; 32]>,
    /// PEM file with additional root certificates. Can be repeated
    #[arg(long = "ca-cert", value_name = "FILE")]
    ca_certs: Vec<PathBuf>,
    /// Consecutive retries without progress
    #[arg(long, value_name = "N", default_value_t = 5)]
    retries: u32,
    /// Ignores saved progress and starts over
    #[arg(long)]
    restart: bool,
}

impl Args {
    pub fn client_options(&self) -> Result<ClientOptions, String> {
        let ca_pem = self
            .ca_certs
            .iter()
            .map(|path| {
                std::fs::read(path)
                    .map_err(|error| format!("could not read {}: {error}", path.display()))
            })
            .collect::<Result<_, _>>()?;
        Ok(ClientOptions {
            protocol: self.protocol,
            proxy: self.proxy.clone(),
            ca_pem,
            ..ClientOptions::default()
        })
    }

    pub fn download_request(self) -> Result<DownloadRequest, String> {
        // Messages never repeat the URL or the headers, which may hold secrets.
        let url = Url::parse(&self.url).map_err(|error| format!("invalid URL: {error}"))?;
        if url.password().is_some() {
            return Err(format!(
                "do not put the password in the URL: use --user and {PASSWORD_VARIABLE}"
            ));
        }
        let work_dir = match &self.temp_dir {
            Some(folder) => Some(work_dir(folder, &url, &self.directory)?),
            None => None,
        };
        let mut request = DownloadRequest::new(url, self.directory);
        request.work_dir = work_dir;
        request.headers = parse_headers(&self.headers)?;
        request.auth = match self.user {
            Some(user) if user.contains(':') => {
                return Err(format!(
                    "give only the user name: the password comes from {PASSWORD_VARIABLE} or the terminal"
                ));
            }
            Some(user) => {
                let password = read_password(&user)?;
                Some((user, password))
            }
            None => None,
        };
        request.file_name = self.name;
        request.connections = self.connections.into();
        request
            .limiters
            .extend(self.limit.map(|rate| Arc::new(Limiter::new(rate.get()))));
        request.sha256 = self.sha256;
        request.max_retries = self.retries;
        request.restart = self.restart;
        Ok(request)
    }
}

/// Hidden folder inside `--temp-dir`, always the same for the same URL and
/// destination: running again resumes where it stopped.
fn work_dir(
    folder: &std::path::Path,
    url: &Url,
    directory: &std::path::Path,
) -> Result<PathBuf, String> {
    use sha2::Digest as _;
    let folder = std::path::absolute(folder)
        .map_err(|error| format!("invalid temporary folder: {error}"))?;
    if !folder.is_dir() {
        return Err(format!(
            "the temporary folder {} does not exist",
            folder.display()
        ));
    }
    let directory = std::path::absolute(directory).unwrap_or_else(|_| directory.to_owned());
    let mut hash = sha2::Sha256::new();
    hash.update(url.as_str().as_bytes());
    hash.update([0]);
    hash.update(directory.as_os_str().as_encoded_bytes());
    let digest = hash.finalize();
    let name: String = digest[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(folder.join(format!(".aidm-{name}")))
}

fn read_password(user: &str) -> Result<String, String> {
    match std::env::var(PASSWORD_VARIABLE) {
        Ok(password) => Ok(password),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(format!("{PASSWORD_VARIABLE} is not valid text"))
        }
        Err(_) if !std::io::stdin().is_terminal() => Err(format!(
            "set the password in the {PASSWORD_VARIABLE} variable"
        )),
        Err(_) => rpassword::prompt_password(format!("Password for {user}: "))
            .map_err(|error| format!("could not read the password: {error}")),
    }
}

fn parse_headers(values: &[String]) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    for (index, text) in values.iter().enumerate() {
        let (name, mut value) = text
            .split_once(':')
            .and_then(|(name, value)| {
                let name: HeaderName = name.trim().parse().ok()?;
                Some((name, HeaderValue::from_str(value.trim()).ok()?))
            })
            .ok_or_else(|| format!("invalid header {}: use \"Name: value\"", index + 1))?;
        value.set_sensitive(true);
        headers.append(name, value);
    }
    Ok(headers)
}

/// Accepts `K`, `M`, and `G` as multiples of 1024.
fn parse_speed(text: &str) -> Result<NonZeroU64, String> {
    let (number, unit) = match text.char_indices().next_back() {
        Some((index, 'k' | 'K')) => (&text[..index], 1u64 << 10),
        Some((index, 'm' | 'M')) => (&text[..index], 1 << 20),
        Some((index, 'g' | 'G')) => (&text[..index], 1 << 30),
        _ => (text, 1),
    };
    number
        .parse::<f64>()
        .ok()
        .filter(|number| number.is_finite())
        // The conversion saturates: negative values become zero.
        .and_then(|number| NonZeroU64::new((number * unit as f64) as u64))
        .ok_or_else(|| "use a value such as 500K, 2M, or 1.5M".into())
}

fn parse_sha256(text: &str) -> Result<[u8; 32], String> {
    let mut hash = [0; 32];
    if text.len() != 64 || !text.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err("use 64 hexadecimal digits".into());
    }
    for (index, byte) in hash.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * index..2 * index + 2], 16)
            .map_err(|error| error.to_string())?;
    }
    Ok(hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_definition_is_valid() {
        use clap::CommandFactory;
        Args::command().debug_assert();
    }

    #[test]
    fn parses_speed() {
        for (text, expected) in [("100", 100), ("500k", 512_000), ("1.5M", 1_572_864)] {
            assert_eq!(parse_speed(text).unwrap().get(), expected);
        }
        for invalid in ["", "M", "0", "-1M", "2X", "nan", "inf", "2é"] {
            assert!(parse_speed(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn parses_sha256() {
        assert_eq!(parse_sha256(&"aB".repeat(32)), Ok([0xab; 32]));
        assert!(parse_sha256("ab").is_err());
        assert!(parse_sha256(&"é".repeat(32)).is_err());
    }

    #[test]
    fn header_errors_do_not_reveal_values() {
        let headers = parse_headers(&["X-A: 1:2".into(), "x-a: 3".into()]).unwrap();
        let values: Vec<_> = headers.get_all("x-a").iter().collect();
        assert_eq!(values, ["1:2", "3"]);
        let error = parse_headers(&["Authorization secret".into()]).unwrap_err();
        assert!(!error.contains("secret"));
    }
}
