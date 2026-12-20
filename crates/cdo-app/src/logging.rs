//! Process-wide tracing setup.

use tracing_subscriber::filter::LevelFilter;

/// Initialize stderr logging once.
///
/// The level is read from `CDO_LOG` (`error`, `warn`, `info`, `debug` or
/// `trace`); by default debug builds log at `debug` and release builds at
/// `info`. Calling this more than once is harmless.
pub fn init() {
    let default_level = if cfg!(debug_assertions) {
        LevelFilter::DEBUG
    } else {
        LevelFilter::INFO
    };
    let level = std::env::var("CDO_LOG")
        .ok()
        .and_then(|value| value.trim().parse::<LevelFilter>().ok())
        .unwrap_or(default_level);
    let _ = tracing_subscriber::fmt()
        .with_max_level(level)
        .with_writer(std::io::stderr)
        .try_init();
}
