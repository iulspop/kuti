use std::io::{self, BufRead, BufReader, IsTerminal, Read, Write};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub struct Stage {
    started: Instant,
    terminal: bool,
    stop: mpsc::Sender<()>,
    worker: Option<JoinHandle<()>>,
}

impl Stage {
    pub fn start(label: &'static str) -> Self {
        Self::track(label, String::new)
    }

    pub fn track(label: &'static str, detail: impl Fn() -> String + Send + 'static) -> Self {
        let terminal = io::stderr().is_terminal() && std::env::var("TERM").as_deref() != Ok("dumb");
        let started = Instant::now();
        let (stop, receiver) = mpsc::channel();
        let interval = if terminal {
            Duration::from_millis(160)
        } else {
            Duration::from_secs(5)
        };
        let mut frames = ['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏']
            .into_iter()
            .cycle();
        let mut display = move || {
            let frame = frames.next().unwrap();
            let detail = detail();
            let elapsed = format_duration(started.elapsed());
            let status = if detail.is_empty() {
                format!("{label} · {elapsed}")
            } else {
                format!("{label} · {detail} · {elapsed}")
            };
            if terminal {
                let mut stderr = io::stderr().lock();
                let _ = write!(stderr, "\r\x1b[2K{frame} {status}");
                let _ = stderr.flush();
            } else {
                eprintln!("{status}");
            }
        };
        display();
        let worker = thread::spawn(move || {
            while receiver.recv_timeout(interval) == Err(mpsc::RecvTimeoutError::Timeout) {
                display();
            }
        });
        Self {
            started,
            terminal,
            stop,
            worker: Some(worker),
        }
    }

    pub fn finish(mut self, summary: &str) {
        self.stop();
        eprintln!("✓ {summary} · {}", format_duration(self.started.elapsed()));
    }

    fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.stop.send(());
            let _ = worker.join();
            if self.terminal {
                eprint!("\r\x1b[2K");
            }
        }
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Default)]
pub struct FileProgress {
    checked: Option<(u64, u64, bool)>,
    updated: u64,
    transferred: u64,
    deleted: u64,
    sent: Option<u64>,
}

impl FileProgress {
    pub fn consume(&mut self, line: &str) -> bool {
        let line = line.trim();
        for (prefix, value) in [
            ("Number of regular files transferred: ", &mut self.updated),
            ("Number of deleted files: ", &mut self.deleted),
            ("Total transferred file size: ", &mut self.transferred),
        ] {
            if let Some(number) = field_number(line, prefix) {
                *value = number;
                return true;
            }
        }
        if let Some(sent) = field_number(line, "Total bytes sent: ") {
            self.sent = Some(sent);
            return true;
        }

        // Aggregate progress describes reconstructed file data. The final stats
        // report actual bytes sent, including protocol overhead, separately.
        let mut fields = line.split_whitespace();
        let Some(bytes) = fields
            .next()
            .and_then(|field| field.trim_end_matches('B').parse::<u64>().ok())
        else {
            return false;
        };
        if !fields.next().is_some_and(|field| field.ends_with('%'))
            || !fields.next().is_some_and(|field| field.ends_with("/s"))
            || !fields.next().is_some_and(|field| field.contains(':'))
        {
            return false;
        }
        self.transferred = bytes;
        if let Some((_, checks)) = line.split_once("(xfr#")
            && let Some((updated, checks)) = checks.trim_end_matches(')').split_once(", ")
            && let Some((kind, entries)) = checks.split_once('=')
            && matches!(kind, "ir-chk" | "to-chk")
            && let Some((remaining, total)) = entries.split_once('/')
            && let (Ok(updated), Ok(remaining), Ok(total)) = (
                updated.parse(),
                remaining.parse::<u64>(),
                total.parse::<u64>(),
            )
            && remaining <= total
        {
            self.updated = updated;
            self.checked = Some((total - remaining, total, kind == "to-chk"));
        }
        true
    }

    pub fn detail(&self) -> String {
        if self.sent.is_some() {
            return "Finishing up".into();
        }
        let mut detail = match self.checked {
            Some((checked, total, true)) if total > 0 => {
                let percent = (100 * u128::from(checked) / u128::from(total)) as usize;
                let filled = percent / 10;
                let bar = format!("{}{}", "━".repeat(filled), "─".repeat(10 - filled));
                format!("{bar} {percent}% checked")
            }
            Some((checked, _, _)) => format!("{checked} checked so far"),
            None => "Scanning workspace".into(),
        };
        if self.transferred > 0 {
            detail.push_str(&format!(" · {} synced", format_size(self.transferred)));
        }
        detail
    }

    pub fn summary(&self) -> String {
        let Some(sent) = self.sent else {
            return "Workspace synced".into();
        };
        let files = if self.updated == 1 { "file" } else { "files" };
        let mut summary = format!("{} {files} updated", self.updated);
        if self.deleted > 0 {
            summary.push_str(&format!(" · {} removed", self.deleted));
        }
        summary.push_str(&format!(" · {} uploaded", format_size(sent)));
        summary
    }
}

fn field_number(line: &str, prefix: &str) -> Option<u64> {
    line.strip_prefix(prefix)?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

// Progress records use carriage returns as well as newlines. Retain only a
// bounded diagnostic tail and continue draining even if a record is very long.
pub fn read_stderr(reader: impl Read, mut consume: impl FnMut(&str) -> bool) -> Vec<u8> {
    const LOG_LIMIT: usize = 32 * 1024;
    let mut log = Vec::new();
    let mut record = Vec::new();
    let mut reader = BufReader::new(reader);
    loop {
        let buf = reader.fill_buf().unwrap_or_default();
        let end = buf.is_empty();
        let delimiter = buf.iter().position(|byte| matches!(byte, b'\r' | b'\n'));
        let length = delimiter.unwrap_or(buf.len());
        record.extend_from_slice(&buf[..length.min(LOG_LIMIT - 1 - record.len())]);
        reader.consume(length + usize::from(delimiter.is_some()));
        if (end || delimiter.is_some()) && !record.is_empty() {
            if !consume(&String::from_utf8_lossy(&record)) {
                let discard = (log.len() + record.len() + 1).saturating_sub(LOG_LIMIT);
                log.drain(..discard.min(log.len()));
                log.extend_from_slice(&record);
                log.push(b'\n');
            }
            record.clear();
        }
        if end {
            return log;
        }
    }
}

pub fn format_duration(elapsed: Duration) -> String {
    let seconds = elapsed.as_secs();
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m {:02}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {:02}m", seconds / 3600, seconds / 60 % 60)
    }
}

pub fn format_size(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut size = bytes as f64;
    for unit in ["KiB", "MiB", "GiB", "TiB", "PiB"] {
        size /= 1024.0;
        if size < 1024.0 {
            return format!("{size:.1} {unit}");
        }
    }
    format!("{:.1} EiB", size / 1024.0)
}

#[cfg(test)]
mod tests {
    use super::{FileProgress, read_stderr};

    #[test]
    fn sync_counts_checked_entries_only_after_the_total_is_known() {
        let mut progress = FileProgress::default();
        assert_eq!(progress.detail(), "Scanning workspace");

        assert!(progress.consume("32768B 2% 80000B/s 0:00:30 (xfr#1, ir-chk=8/10)"));
        assert_eq!(progress.detail(), "2 checked so far · 32.0 KiB synced");

        assert!(progress.consume("524288B 18% 880000B/s 0:00:10 (xfr#8, to-chk=5/10)"));
        assert_eq!(
            progress.detail(),
            "━━━━━───── 50% checked · 512.0 KiB synced"
        );
    }

    #[test]
    fn sync_output_uses_actual_sent_bytes_and_retains_failure_details() {
        let mut progress = FileProgress::default();
        let output = b"\r524288B 18% 880000B/s 0:00:10 (xfr#8, to-chk=5/10)\r\n\
            Number of regular files transferred: 8\nNumber of deleted files: 2\n\
            Total transferred file size: 524288 bytes\nTotal bytes sent: 16384\n\
            rsync: connection closed unexpectedly";
        let log = read_stderr(&output[..], |line| progress.consume(line));
        assert_eq!(progress.detail(), "Finishing up");
        assert_eq!(
            progress.summary(),
            "8 files updated · 2 removed · 16.0 KiB uploaded"
        );
        assert_eq!(log, b"rsync: connection closed unexpectedly\n");
    }
}
