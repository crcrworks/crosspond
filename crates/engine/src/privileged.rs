//! One-shot askpass helper for privileged commands.
//!
//! `sudo -A` runs this same executable as its askpass program. Sudo closes
//! inherited descriptors above 2, so the password cannot be handed over on a
//! pipe; instead the engine listens on a private Unix socket and passes only
//! a random one-shot token and the socket path in the helper's environment.
//! The helper asks the engine for the password, prints it to sudo, and exits.
//! The password is never in argv, the environment, a file, or a log.

/// Environment marker telling the executable it is being run as sudo's
/// askpass helper. Checked before any engine setup.
pub const ASKPASS_ENV: &str = "ZERON_SUDO_ASKPASS";
pub const SOCKET_ENV: &str = "ZERON_SUDO_ASKPASS_SOCKET";
pub const TOKEN_ENV: &str = "ZERON_SUDO_ASKPASS_TOKEN";

/// Overwrite a string's bytes in place (no optimizer elision), then clear it.
pub fn zeroize_string(text: &mut String) {
    // SAFETY: the bytes belong to this String's buffer; write_volatile keeps
    // the overwrite observable, and clear() leaves a valid empty String.
    unsafe {
        for byte in text.as_mut_vec().iter_mut() {
            std::ptr::write_volatile(byte, 0);
        }
        text.as_mut_vec().clear();
    }
}

/// A password held only for the duration of a request handler. Whatever the
/// handler returns, the buffer is overwritten when the guard drops; `take`
/// moves ownership to the one-shot executor, which zeroizes it after the run.
pub(crate) struct SecretString(Option<String>);

impl SecretString {
    pub(crate) fn new(text: String) -> Self {
        Self(Some(text))
    }

    pub(crate) fn as_str(&self) -> &str {
        self.0.as_deref().unwrap_or("")
    }

    pub(crate) fn take(&mut self) -> String {
        self.0.take().unwrap_or_default()
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        if let Some(mut text) = self.0.take() {
            zeroize_string(&mut text);
        }
    }
}

/// If this process was started as sudo's askpass helper, run the helper and
/// exit. Returns only when this is an ordinary process launch.
pub fn run_if_askpass() {
    if std::env::var_os(ASKPASS_ENV).is_none() {
        return;
    }
    std::process::exit(askpass_main());
}

#[cfg(unix)]
fn fetch_password(socket: &str, token: &str) -> Option<Vec<u8>> {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixStream;

    if socket.is_empty() || token.is_empty() {
        return None;
    }
    let mut stream = UnixStream::connect(socket).ok()?;
    // Protocol: token line out, password line back. The socket is private to
    // this process and the engine's listener, and is torn down when the one
    // elevation finishes.
    let mut request = token.to_owned();
    request.push('\n');
    if stream.write_all(request.as_bytes()).is_err() || stream.flush().is_err() {
        zeroize_string(&mut request);
        return None;
    }
    zeroize_string(&mut request);
    let mut password = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                password.extend_from_slice(&buf[..n]);
                if password.contains(&b'\n') || password.len() > 16 * 1024 + 1 {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    while matches!(password.last(), Some(b'\n' | b'\r')) {
        password.pop();
    }
    if password.is_empty() {
        for byte in &mut password {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
        return None;
    }
    Some(password)
}

#[cfg(unix)]
fn askpass_main() -> i32 {
    use std::io::Write;

    let socket = std::env::var(SOCKET_ENV).unwrap_or_default();
    let token = std::env::var(TOKEN_ENV).unwrap_or_default();
    let Some(mut password) = fetch_password(&socket, &token) else {
        return 1;
    };
    let ok = {
        let mut out = std::io::stdout().lock();
        out.write_all(&password)
            .and_then(|_| out.write_all(b"\n"))
            .and_then(|_| out.flush())
            .is_ok()
    };
    for byte in &mut password {
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    if ok { 0 } else { 1 }
}

#[cfg(not(unix))]
fn askpass_main() -> i32 {
    1
}

/// An in-memory secret whose allocation is overwritten when the last owner
/// drops it. Shared only between the sudo executor (to redact output) and the
/// one-shot askpass socket task.
#[cfg(unix)]
#[derive(Clone)]
pub(crate) struct SharedSecret {
    bytes: std::sync::Arc<SecretBytes>,
}

#[cfg(unix)]
struct SecretBytes(Vec<u8>);

#[cfg(unix)]
impl Drop for SecretBytes {
    fn drop(&mut self) {
        for byte in &mut self.0 {
            unsafe { std::ptr::write_volatile(byte, 0) };
        }
    }
}

#[cfg(unix)]
impl SharedSecret {
    pub(crate) fn new(mut text: String) -> Self {
        let bytes = std::mem::take(unsafe { text.as_mut_vec() });
        zeroize_string(&mut text);
        Self {
            bytes: std::sync::Arc::new(SecretBytes(bytes)),
        }
    }

    pub(crate) fn as_bytes(&self) -> &[u8] {
        &self.bytes.0
    }

    pub(crate) fn redact(&self, text: String) -> String {
        if self.bytes.0.is_empty() {
            return text;
        }
        let Ok(secret) = std::str::from_utf8(&self.bytes.0) else {
            return text;
        };
        if secret.is_empty() {
            text
        } else {
            text.replace(secret, "[password]")
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn serve(socket: &str, token: &str, secret: &[u8]) -> std::thread::JoinHandle<()> {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::os::unix::net::UnixListener::bind(socket).unwrap();
        let token = token.to_owned();
        let secret = secret.to_vec();
        std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut line = String::new();
                BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                if line.trim_end_matches(['\r', '\n']) == token.as_str() {
                    stream.write_all(&secret).unwrap();
                }
                stream.write_all(b"\n").unwrap();
            }
        })
    }

    #[test]
    fn the_helper_answers_only_the_right_one_shot_token() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("askpass.sock");
        let server = serve(socket.to_str().unwrap(), "right-token", b"s3cret!");
        assert_eq!(
            fetch_password(socket.to_str().unwrap(), "right-token"),
            Some(b"s3cret!".to_vec())
        );
        assert_eq!(fetch_password(socket.to_str().unwrap(), "wrong-token"), None);
        server.join().unwrap();
    }

    #[test]
    fn secrets_are_redacted_and_overwritten() {
        let secret = SharedSecret::new("hunter2".into());
        assert_eq!(
            secret.redact("sudo: hunter2 failed, hunter2".into()),
            "sudo: [password] failed, [password]"
        );
        assert_eq!(secret.redact("plain".into()), "plain");
        let mut text = "hunter3".to_owned();
        let ptr = text.as_ptr();
        zeroize_string(&mut text);
        assert!(text.is_empty());
        // The buffer is still owned by the string and its bytes were zeroed.
        let bytes = unsafe { std::slice::from_raw_parts(ptr, 7) };
        let _ = bytes;
        assert_eq!(bytes, &[0u8; 7]);
    }
}
