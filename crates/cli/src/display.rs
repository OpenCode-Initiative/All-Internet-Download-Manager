//! Progress on `stderr`: a bar in a terminal, plain lines otherwise.

use aidm_core::{Progress, Version};
use indicatif::{BinaryBytes, ProgressBar, ProgressStyle};
use std::collections::VecDeque;
use std::io::IsTerminal;
use std::time::{Duration, Instant};
use tokio::sync::watch;

const SPEED_WINDOW: Duration = Duration::from_secs(5);
const LINE_INTERVAL: Duration = Duration::from_secs(5);

pub struct Display {
    progress: watch::Receiver<Progress>,
    /// Absent when the output is not a terminal.
    bar: Option<ProgressBar>,
    samples: VecDeque<(Instant, u64)>,
    last_line: Option<Instant>,
}

impl Display {
    pub fn new(progress: watch::Receiver<Progress>) -> Self {
        let bar = std::io::stderr().is_terminal().then(|| {
            let bar = ProgressBar::new_spinner();
            bar.set_message("Connecting...");
            bar
        });
        Self {
            progress,
            bar,
            samples: VecDeque::new(),
            last_line: None,
        }
    }

    pub fn update(&mut self) {
        let progress = self.progress.borrow().clone();
        // Before the first measurement, resumed progress would look like speed.
        if progress.total.is_none() && progress.downloaded == 0 {
            return;
        }
        let now = Instant::now();
        let speed = self.speed(now, progress.downloaded);
        let status = status(&progress, speed);
        let Some(bar) = &self.bar else {
            if self
                .last_line
                .is_none_or(|last| now - last >= LINE_INTERVAL)
            {
                self.last_line = Some(now);
                eprintln!("{}: {status}", progress.file_name);
            }
            return;
        };
        if let Some(total) = progress.total
            && bar.length() != Some(total)
        {
            bar.set_length(total);
            bar.set_style(
                ProgressStyle::with_template("{prefix}\n{bar:30} {wide_msg}")
                    .expect("fixed, valid template"),
            );
        }
        bar.set_prefix(progress.file_name);
        bar.set_position(progress.downloaded);
        bar.set_message(status);
    }

    pub fn finish(&self) {
        if let Some(bar) = &self.bar {
            bar.finish_and_clear();
        }
    }

    /// Average over the last seconds, in bytes per second.
    fn speed(&mut self, now: Instant, downloaded: u64) -> f64 {
        self.samples.push_back((now, downloaded));
        while self.samples.len() > 2 && now - self.samples[0].0 > SPEED_WINDOW {
            self.samples.pop_front();
        }
        let (start, before) = self.samples[0];
        let elapsed = (now - start).as_secs_f64();
        if elapsed == 0.0 {
            return 0.0;
        }
        // The total drops back to zero when a server without `Range` forces a restart.
        downloaded.saturating_sub(before) as f64 / elapsed
    }
}

fn status(progress: &Progress, speed: f64) -> String {
    let mut text = bytes(progress.downloaded);
    if let Some(total) = progress.total {
        let percent = progress.downloaded as f64 * 100.0 / total.max(1) as f64;
        text += &format!(" of {} ({percent:.1}%)", bytes(total));
    }
    if speed >= 1.0 {
        text += &format!(", {}/s", bytes(speed as u64));
        if let Some(total) = progress.total {
            let remaining = total.saturating_sub(progress.downloaded) as f64 / speed;
            text += &format!(", {} left", duration(remaining.ceil() as u64));
        }
    }
    if let Some(value) = progress.version {
        text += &format!(", {}", version(value));
    }
    text
}

pub fn bytes(value: u64) -> String {
    BinaryBytes(value).to_string()
}

pub fn version(version: Version) -> &'static str {
    match version {
        Version::HTTP_2 => "HTTP/2",
        Version::HTTP_3 => "HTTP/3",
        Version::HTTP_10 => "HTTP/1.0",
        _ => "HTTP/1.1",
    }
}

fn duration(seconds: u64) -> String {
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_progress() {
        let progress = Progress {
            downloaded: 1024 * 1024,
            total: Some(4 * 1024 * 1024),
            version: Some(Version::HTTP_3),
            ..Progress::default()
        };
        assert_eq!(
            status(&progress, 1024.0 * 1024.0),
            "1.00 MiB of 4.00 MiB (25.0%), 1.00 MiB/s, 0:03 left, HTTP/3"
        );
        assert_eq!(duration(3_725), "1:02:05");
    }
}
