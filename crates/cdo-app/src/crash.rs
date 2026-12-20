//! Crash logging: a panic hook that appends a readable record next to the
//! executable (falling back to stderr when the file cannot be written).

use std::backtrace::Backtrace;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{SystemTime, UNIX_EPOCH};

static INSTALL: Once = Once::new();

/// Install the process-wide panic hook once.
pub fn install_panic_hook() {
    INSTALL.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let record = format_record(info);
            if !append_crash_log(&record) {
                eprintln!("{record}");
            }
            previous(info);
        }));
    });
}

fn format_record(info: &std::panic::PanicHookInfo<'_>) -> String {
    let payload = if let Some(message) = info.payload().downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = info.payload().downcast_ref::<String>() {
        message.clone()
    } else {
        "non-string panic payload".to_owned()
    };
    let location = info
        .location()
        .map(|location| {
            format!(
                "{}:{}:{}",
                location.file(),
                location.line(),
                location.column()
            )
        })
        .unwrap_or_else(|| "unknown location".to_owned());
    let thread = std::thread::current();
    let thread_name = thread.name().unwrap_or("<unnamed>");
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let mut record =
        format!("panic at unix={timestamp} thread={thread_name} location={location}: {payload}\n");
    // Full backtraces are opt-in in release; debug builds always include one.
    let capture_backtrace = cfg!(debug_assertions)
        || std::env::var_os("RUST_BACKTRACE").is_some_and(|value| value != "0");
    if capture_backtrace {
        let backtrace = Backtrace::force_capture();
        record.push_str(&format!("{backtrace}\n"));
    }
    record
}

fn append_crash_log(record: &str) -> bool {
    let Some(path) = crash_log_path() else {
        return false;
    };
    let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path) else {
        return false;
    };
    file.write_all(record.as_bytes()).is_ok() && file.write_all(b"\n").is_ok()
}

fn crash_log_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(crash_log_path_for(exe.parent()?))
}

fn crash_log_path_for(dir: &Path) -> PathBuf {
    dir.join("crash.log")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crash_log_lives_next_to_the_executable() {
        assert_eq!(
            crash_log_path_for(Path::new(r"C:\Apps\CDO")),
            PathBuf::from(r"C:\Apps\CDO").join("crash.log")
        );
    }
}
