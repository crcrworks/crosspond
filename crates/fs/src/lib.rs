//! Atomic-replace rename that waits out brief Windows sharing violations.
//!
//! Antivirus scanners, search indexers, and backup tools open a just-written
//! file without delete sharing for a moment; a rename over it fails with
//! ERROR_ACCESS_DENIED / ERROR_SHARING_VIOLATION / ERROR_LOCK_VIOLATION. On
//! Windows, retry a few times with backoff; everywhere else rename once.

use std::io;
use std::path::Path;
#[cfg(any(windows, test))]
use std::time::Duration;

/// Backoff between retries: about 1s in total before a persistent lock is
/// reported.
#[cfg(any(windows, test))]
const RETRY_DELAYS: [Duration; 7] = [
    Duration::from_millis(10),
    Duration::from_millis(20),
    Duration::from_millis(40),
    Duration::from_millis(80),
    Duration::from_millis(160),
    Duration::from_millis(250),
    Duration::from_millis(500),
];

/// Rename `from` over `to`. On Windows, retry transient sharing/lock errors
/// with bounded backoff; on Unix this is exactly `std::fs::rename`.
pub fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        retry_windows_rename(|| std::fs::rename(from, to), std::thread::sleep)
    }
    #[cfg(not(windows))]
    {
        std::fs::rename(from, to)
    }
}

#[cfg(any(windows, test))]
fn retry_windows_rename(
    mut rename: impl FnMut() -> io::Result<()>,
    mut sleep: impl FnMut(Duration),
) -> io::Result<()> {
    let mut delays = RETRY_DELAYS.into_iter();
    loop {
        match rename() {
            Err(err) if retryable_windows_error(&err) => {
                let Some(delay) = delays.next() else {
                    return Err(err);
                };
                sleep(delay);
            }
            result => return result,
        }
    }
}

/// ERROR_ACCESS_DENIED (5), ERROR_SHARING_VIOLATION (32), ERROR_LOCK_VIOLATION
/// (33): what Windows reports while another process briefly holds the file.
#[cfg(any(windows, test))]
fn retryable_windows_error(err: &io::Error) -> bool {
    matches!(err.raw_os_error(), Some(5 | 32 | 33))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sharing_violation() -> io::Error {
        io::Error::from_raw_os_error(32)
    }

    fn access_denied() -> io::Error {
        io::Error::from_raw_os_error(5)
    }

    #[test]
    fn retries_a_transient_sharing_violation_until_it_succeeds() {
        let failures = [32, 5, 33];
        let mut calls = 0;
        let mut sleeps = Vec::new();
        let result = retry_windows_rename(
            || {
                let call = calls;
                calls += 1;
                if let Some(&code) = failures.get(call) {
                    Err(io::Error::from_raw_os_error(code))
                } else {
                    Ok(())
                }
            },
            |delay| sleeps.push(delay),
        );
        assert!(result.is_ok());
        assert_eq!(calls, 4, "three failed attempts then success");
        assert_eq!(sleeps.as_slice(), &RETRY_DELAYS[..3]);
    }

    #[test]
    fn stops_after_the_retry_cap_and_returns_the_last_error() {
        let mut calls = 0;
        let mut sleeps = Vec::new();
        let err = retry_windows_rename(
            || {
                calls += 1;
                Err(sharing_violation())
            },
            |delay| sleeps.push(delay),
        )
        .unwrap_err();
        assert_eq!(calls, RETRY_DELAYS.len() + 1);
        assert_eq!(sleeps.as_slice(), &RETRY_DELAYS);
        assert_eq!(err.raw_os_error(), Some(32));
    }

    #[test]
    fn does_not_retry_other_errors() {
        let mut calls = 0;
        let mut sleeps = Vec::new();
        let err = retry_windows_rename(
            || {
                calls += 1;
                Err(io::Error::from_raw_os_error(2)) // ERROR_FILE_NOT_FOUND
            },
            |delay| sleeps.push(delay),
        )
        .unwrap_err();
        assert_eq!(calls, 1);
        assert!(sleeps.is_empty());
        assert_eq!(err.raw_os_error(), Some(2));
    }

    #[test]
    fn access_denied_is_retryable() {
        assert!(retryable_windows_error(&access_denied()));
        assert!(retryable_windows_error(&sharing_violation()));
        assert!(retryable_windows_error(&io::Error::from_raw_os_error(33)));
        assert!(!retryable_windows_error(&io::Error::from_raw_os_error(2)));
        assert!(!retryable_windows_error(&io::Error::other("busy")));
    }
}
