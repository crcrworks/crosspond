//! Load a per-run extension that bounds Pi's built-in `bash` tool when the
//! caller omits `timeout`.
//!
//! Pi 1.5.2's `dist/core/tools/bash.js` has no default timeout: an omitted
//! `timeout` leaves `resolveTimeoutMs(undefined)` undefined, so a hung child
//! blocks the call — and the whole turn — indefinitely until abort. The
//! extension's `tool_call` hook fills in a finite default only when the caller
//! named no timeout; explicit caller timeouts pass through unchanged.
use crate::{HarnessError, process::Command, scratch::ScratchDir};

pub(super) fn configure(cmd: &mut Command) -> Result<ScratchDir, HarnessError> {
    let scratch = ScratchDir::new("pi-bash-timeout")?;
    let extension = scratch.path().join("zeron-bash-timeout.mjs");
    std::fs::write(&extension, include_str!("bash_timeout.mjs"))?;
    cmd.arg("--extension").arg(extension);
    Ok(scratch)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn configure_loads_the_default_timeout_extension() {
        let source = include_str!("bash_timeout.mjs");
        let marker = "DEFAULT_BASH_TIMEOUT_SECS = ";
        let start = source.find(marker).expect("extension names its default") + marker.len();
        let end = source[start..].find(';').expect("default is a complete value");
        let default: u64 = source[start..start + end].parse().expect("default is a number");
        assert!(
            (600..=900).contains(&default),
            "the default stays in the agreed 10-15 minute range"
        );
        assert!(
            source.contains("event.toolName !== \"bash\""),
            "only Pi's bash tool gets the guard"
        );
        assert!(
            source.contains("event.input.timeout === undefined"),
            "only an omitted timeout is replaced"
        );

        let mut cmd = Command::new("pi");
        let scratch = configure(&mut cmd).unwrap();
        let args: Vec<String> = cmd
            .as_std()
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let expected = scratch
            .path()
            .join("zeron-bash-timeout.mjs")
            .display()
            .to_string();
        assert_eq!(args, ["--extension".to_owned(), expected]);
        let written = std::fs::read_to_string(scratch.path().join("zeron-bash-timeout.mjs"))
            .expect("extension written");
        assert_eq!(written, source);
    }
}
