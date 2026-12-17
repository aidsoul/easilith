use crate::config::{reject_symlink_path, resolve_appdata_config_path, resolve_config_path};
use std::collections::VecDeque;
use std::fs::{self, OpenOptions};
use std::io::Write;
#[cfg(windows)]
use std::os::windows::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Mutex, OnceLock,
};
use std::time::{SystemTime, UNIX_EPOCH};

const RING_CAPACITY: usize = 64;
const MAX_LOG_FILE_BYTES: u64 = 512 * 1024;
const LOG_FILE_NAME: &str = "easilith.log";
#[cfg(windows)]
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;

static FILE_LOGGING_ENABLED: AtomicBool = AtomicBool::new(false);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagLevel {
    Info,
    Warn,
    Error,
}

impl DiagLevel {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            DiagLevel::Info => "INFO",
            DiagLevel::Warn => "WARN",
            DiagLevel::Error => "ERROR",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiagEntry {
    pub unix_secs: u64,
    pub pid: u32,
    pub level: DiagLevel,
    pub component: &'static str,
    pub message: String,
}

struct DiagBuffer {
    entries: VecDeque<DiagEntry>,
}

impl DiagBuffer {
    fn new() -> Self {
        Self {
            entries: VecDeque::with_capacity(RING_CAPACITY),
        }
    }

    fn push(&mut self, entry: DiagEntry) {
        if self.entries.len() >= RING_CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back(entry);
    }
}

fn ring_buffer() -> &'static Mutex<DiagBuffer> {
    static RING: OnceLock<Mutex<DiagBuffer>> = OnceLock::new();
    RING.get_or_init(|| Mutex::new(DiagBuffer::new()))
}

fn file_write_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

#[inline]
fn unix_secs_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Enables optional disk logging (`easilith.log`) when `--log` is passed on the command line.
/// Disabled by default so normal operation performs zero disk writes.
pub fn enable_file_logging() {
    FILE_LOGGING_ENABLED.store(true, Ordering::Release);
    log_info("core", "Diagnostic file logging enabled (--log)");
}

#[inline]
pub fn is_file_logging_enabled() -> bool {
    FILE_LOGGING_ENABLED.load(Ordering::Acquire)
}

pub fn log_info(component: &'static str, message: impl Into<String>) {
    if !is_file_logging_enabled() {
        return;
    }
    record_entry(DiagLevel::Info, component, message.into());
}

pub fn log_warn(component: &'static str, message: impl Into<String>) {
    record_entry(DiagLevel::Warn, component, message.into());
}

pub fn log_error(component: &'static str, message: impl Into<String>) {
    record_entry(DiagLevel::Error, component, message.into());
}

fn record_entry(level: DiagLevel, component: &'static str, message: String) {
    let entry = DiagEntry {
        unix_secs: unix_secs_now(),
        pid: std::process::id(),
        level,
        component,
        message,
    };

    if level != DiagLevel::Info {
        if let Ok(mut ring) = ring_buffer().lock() {
            ring.push(entry.clone());
        }
    }

    if is_file_logging_enabled() {
        write_entry_to_file(&entry);
    }
}

/// Returns a snapshot of recent in-memory warning/error entries (up to 64).
#[allow(dead_code)]
pub fn recent_entries() -> Vec<DiagEntry> {
    ring_buffer()
        .lock()
        .map(|ring| ring.entries.iter().cloned().collect())
        .unwrap_or_default()
}

fn resolve_writable_log_path() -> Option<PathBuf> {
    let portable = resolve_config_path(LOG_FILE_NAME);
    if reject_symlink_path(&portable, "symlink log path").is_ok() {
        if let Some(parent) = portable.parent() {
            if !parent.as_os_str().is_empty() && parent.exists() {
                if try_open_log_file(&portable).is_some() {
                    return Some(portable);
                }
            }
        } else if try_open_log_file(&portable).is_some() {
            return Some(portable);
        }
    }

    let appdata = resolve_appdata_config_path(LOG_FILE_NAME)?;
    if let Some(dir) = appdata.parent() {
        if reject_symlink_path(dir, "symlink log AppData dir").is_err() {
            return None;
        }
        let _ = fs::create_dir_all(dir);
        if reject_symlink_path(dir, "symlink log AppData dir").is_err() {
            return None;
        }
    }
    if reject_symlink_path(&appdata, "symlink log AppData path").is_ok() {
        Some(appdata)
    } else {
        None
    }
}

fn try_open_log_file(path: &PathBuf) -> Option<fs::File> {
    if reject_symlink_path(path, "Refusing to write log through symlink").is_err() {
        return None;
    }
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_file() {
            return None;
        }
        if meta.len() >= MAX_LOG_FILE_BYTES {
            let mut trunc_opts = OpenOptions::new();
            trunc_opts.write(true).truncate(true);
            #[cfg(windows)]
            trunc_opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
            if let Ok(file) = trunc_opts.open(path) {
                return Some(file);
            }
        }
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(windows)]
    opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    opts.open(path).ok()
}

fn write_entry_to_file(entry: &DiagEntry) {
    let Ok(_guard) = file_write_lock().lock() else {
        return;
    };
    let Some(path) = resolve_writable_log_path() else {
        return;
    };
    let Some(mut file) = try_open_log_file(&path) else {
        return;
    };
    let clean_msg: String = entry
        .message
        .chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect();
    let _ = writeln!(
        file,
        "[{}][pid:{}][{}][{}] {}",
        entry.unix_secs,
        entry.pid,
        entry.level.as_str(),
        entry.component,
        clean_msg
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_bounds_to_capacity_without_disk_io() {
        let mut buf = DiagBuffer::new();
        for i in 0..(RING_CAPACITY + 10) {
            buf.push(DiagEntry {
                unix_secs: i as u64,
                pid: 1,
                level: DiagLevel::Error,
                component: "test",
                message: format!("err {i}"),
            });
        }
        assert_eq!(buf.entries.len(), RING_CAPACITY);
        assert_eq!(buf.entries.front().unwrap().unix_secs, 10);
        assert_eq!(
            buf.entries.back().unwrap().unix_secs,
            (RING_CAPACITY + 9) as u64
        );
    }

    #[test]
    fn file_logging_is_off_by_default_and_errors_stay_in_memory() {
        log_error("unit_test", "synthetic diagnostic error");
        let entries = recent_entries();
        assert!(entries
            .iter()
            .any(|e| e.component == "unit_test" && e.message == "synthetic diagnostic error"));
    }
}
