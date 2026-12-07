use std::fs::OpenOptions;
use std::io::Write;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static LOG_LOCK: Mutex<()> = Mutex::new(());
static START: OnceLock<Instant> = OnceLock::new();

pub fn log_path() -> std::path::PathBuf {
    std::env::temp_dir().join("claunch2.log")
}

pub fn init() {
    let _guard = LOG_LOCK.lock();
    let _ = std::fs::remove_file(log_path());
    let _ = START.set(Instant::now());
    write_unlocked("claunch2 log");
}

pub fn write(msg: &str) {
    let _guard = LOG_LOCK.lock();
    write_unlocked(msg);
}

fn write_unlocked(msg: &str) {
    let path = log_path();
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) {
        let elapsed = START
            .get()
            .map(|start| start.elapsed().as_millis())
            .unwrap_or(0);
        let _ = writeln!(file, "[+{elapsed:>6}ms] {msg}");
    }
}
