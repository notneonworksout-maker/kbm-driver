use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024; // 2 MiB automatic rotation

#[derive(Clone)]
pub struct Logger {
    path: PathBuf,
    file: Arc<Mutex<File>>,
}

impl Logger {
    pub fn new<P: AsRef<Path>>(path: P) -> std::io::Result<Self> {
        let path_buf = path.as_ref().to_path_buf();
        if let Some(parent) = path_buf.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        // Rotate log file if it exceeds MAX_LOG_BYTES
        if let Ok(meta) = std::fs::metadata(&path_buf) {
            if meta.len() >= MAX_LOG_BYTES {
                let mut rotated = path_buf.as_os_str().to_os_string();
                rotated.push(".1");
                let _ = std::fs::rename(&path_buf, rotated);
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path_buf)?;
        Ok(Self {
            path: path_buf,
            file: Arc::new(Mutex::new(file)),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn log(&self, category: &str, message: &str) {
        let ts = format_timestamp();
        let line = format!("[{}] [{}] {}\n", ts, category, message);
        if let Ok(mut f) = self.file.lock() {
            // Runtime log rotation: keep log file capped at MAX_LOG_BYTES even in long-running tray mode
            if let Ok(meta) = f.metadata() {
                if meta.len() >= MAX_LOG_BYTES {
                    let mut rotated = self.path.as_os_str().to_os_string();
                    rotated.push(".1");
                    let _ = std::fs::rename(&self.path, &rotated);
                    if let Ok(new_file) = OpenOptions::new().create(true).append(true).open(&self.path) {
                        *f = new_file;
                    }
                }
            }
            let _ = f.write_all(line.as_bytes());
            let _ = f.flush();
        }
        if category != "HTTP" {
            print!("{}", line);
        }
    }

    pub fn info(&self, msg: &str) {
        self.log("INFO", msg);
    }

    pub fn warn(&self, msg: &str) {
        self.log("WARN", msg);
    }

    pub fn error(&self, msg: &str) {
        self.log("ERROR", msg);
    }

    pub fn read_tail(&self, max_bytes: u64) -> String {
        let Ok(mut f) = File::open(&self.path) else {
            return String::new();
        };
        let Ok(meta) = f.metadata() else {
            return String::new();
        };
        let len = meta.len();
        if len > max_bytes {
            let _ = f.seek(SeekFrom::Start(len - max_bytes));
        }
        let mut buf = Vec::new();
        let _ = f.read_to_end(&mut buf);
        String::from_utf8_lossy(&buf).into_owned()
    }
}

pub fn format_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        out.push_str(&format!("{:02X}", b));
    }
    out
}

fn format_timestamp() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let total_secs = dur.as_secs() as i64;
    let millis = dur.subsec_millis();

    let days = total_secs.div_euclid(86_400);
    let secs_of_day = total_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let min = (secs_of_day % 3600) / 60;
    let sec = secs_of_day % 60;

    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        year, month, day, hour, min, sec, millis
    )
}

// Howard Hinnant's civil_from_days algorithm (exact Gregorian calendar conversion)
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}
