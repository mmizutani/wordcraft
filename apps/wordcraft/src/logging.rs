//! Keep sign-in credentials out of verbose dependency logs while using the shared log sinks.
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use craft::platform::logs::{AppLogger, Filter, LogNames};
use log::{Level, Log, Metadata, Record};

pub struct Logger(AppLogger);

fn safe_level(target: &str) -> Level {
    let is = |name: &str| target.strip_prefix(name).is_some_and(|tail| tail.is_empty() || tail.starts_with("::"));
    // HTTP trace logs contain bearer tokens; browser debug logs contain sign-in URL hints.
    if is("ureq") || is("ureq_proto") {
        Level::Debug
    } else if is("webbrowser") {
        Level::Info
    } else {
        Level::Trace
    }
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= safe_level(metadata.target()) && self.0.enabled(metadata)
    }
    fn log(&self, record: &Record<'_>) {
        if self.enabled(record.metadata()) {
            self.0.log(record);
        }
    }
    fn flush(&self) {
        self.0.flush();
    }
}

impl Logger {
    pub fn attach_dir(&self, dir: &Path) -> Result<PathBuf, String> {
        // Protect pending records before the shared sink creates its file.
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| e.to_string())?;
        }
        let path = self.0.attach_dir(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)) {
                self.0.stderr_only();
                return Err(e.to_string());
            }
        }
        Ok(path)
    }
    pub fn stderr_only(&self) {
        self.0.stderr_only();
    }
}

pub fn install() -> Option<&'static Logger> {
    static LOGGER: OnceLock<Logger> = OnceLock::new();
    let names = LogNames::new("wordcraft");
    let spec = std::env::var("RUST_LOG").ok().filter(|s| !s.trim().is_empty());
    let filter = Filter::parse(spec.as_deref().unwrap_or(&names.default_filter()));
    let max = filter.max();
    let logger = LOGGER.get_or_init(|| Logger(AppLogger::new(names, filter, true)));
    log::set_logger(logger).ok()?;
    log::set_max_level(max);
    Some(logger)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn verbose_filters_cannot_log_credentials_or_sign_in_urls() {
        let logger = Logger(AppLogger::new(LogNames::new("wordcraft"), Filter::parse("trace"), false));
        for target in ["ureq", "ureq::request", "ureq_proto::client"] {
            assert!(!logger.enabled(&Metadata::builder().target(target).level(Level::Trace).build()));
            assert!(logger.enabled(&Metadata::builder().target(target).level(Level::Debug).build()));
        }
        assert!(!logger.enabled(&Metadata::builder().target("webbrowser::macos").level(Level::Debug).build()));
        assert!(logger.enabled(&Metadata::builder().target("wordcraft_assist").level(Level::Trace).build()));
    }
    #[cfg(unix)]
    #[test]
    fn logs_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let logger = Logger(AppLogger::new(LogNames::new("wordcraft"), Filter::parse("trace"), false));
        let path = logger.attach_dir(dir.path()).unwrap();
        assert_eq!(std::fs::metadata(dir.path()).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
    }
}
