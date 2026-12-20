//! Localhost IPC bearer — who may drive the engine over `ws://127.0.0.1:{port}`.
//!
//! The Origin check in [`crate::serve_ws_listener`] keeps browser pages out, but
//! any local process can open a TCP socket to the port. Every engine start that
//! binds the port therefore mints a fresh 32-byte token, writes it to
//! `{data_dir}/ipc-token` (owner-only, atomic replace), and the server refuses a
//! WebSocket handshake without `Authorization: Bearer <token>`. Clients read the
//! file at dial time, so they keep working across engine restarts.
//!
//! Client resolution order ([`client_tokens`]): the file named by
//! `$ZERON_IPC_TOKEN_FILE` alone when set (what the engine hands the `zeron
//! mcp` servers it injects into agents), else `$ZERON_IPC_TOKEN` (explicit
//! value), then `{data_dir}/ipc-token`.
//! In-process (in-memory) transports never see any of this.
//!
//! Two kinds of bearer, three authorities ([`crate::Caller`]): the full token
//! (`ipc-token`) is the app's and the CLI's; the agent-scoped token
//! (`ipc-token-agent`) is what the engine hands the `zeron mcp` servers it
//! injects into agents' runs, and the server answers it only the methods
//! [`crate::agent_allowed`] lists. A client given `$ZERON_IPC_TOKEN_FILE`
//! uses that file alone: it never falls back to the full token.
//!
//! The agent-scoped token alone names no chat: it is shared by every run, so
//! `x-zeron-chat` is a claim and nothing more (see [`CHAT_HEADER`]). A run's
//! identity comes from a **run token** ([`RunTokens`]), minted by the engine
//! for one run and one chat; the server looks it up and pins the connection to
//! that chat. Without a run token an agent has no chat at all, and every
//! method that needs one refuses it rather than falling back to the request.

use std::collections::HashMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// File name of the token inside the engine's data dir.
pub const TOKEN_FILE_NAME: &str = "ipc-token";
/// Explicit token value for a client (wins over every file).
pub const TOKEN_ENV: &str = "ZERON_IPC_TOKEN";
/// Path of a token file for a client (the engine injects this into `zeron mcp`).
pub const TOKEN_FILE_ENV: &str = "ZERON_IPC_TOKEN_FILE";
/// File name of the agent-scoped token inside the engine's data dir.
pub const AGENT_TOKEN_FILE_NAME: &str = "ipc-token-agent";
/// Handshake header naming the chat an agent's MCP server serves: **a claim,
/// for the record only**. A shared agent token names no chat, and a run token
/// names its own; the header is never what makes a chat the caller's
/// ([`RunTokens`]).
pub const CHAT_HEADER: &str = "x-zeron-chat";

/// What one live run token speaks for (issue #917): its chat and, in a room,
/// the bot whose actor turn it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RunIdentity {
    pub(crate) chat: String,
    pub(crate) actor: Option<String>,
}

/// The run tokens one engine has minted: each names exactly one chat (and an
/// actor bot when it belongs to a room's actor run), and stops working when its
/// [`RunToken`] drops.
#[derive(Default)]
pub struct RunTokens {
    inner: Mutex<HashMap<String, RunIdentity>>,
}

impl RunTokens {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// A fresh token naming `chat`, valid until the returned [`RunToken`]
    /// drops.
    pub fn mint(self: &Arc<Self>, chat: &str) -> io::Result<RunToken> {
        self.mint_actor(chat, None)
    }

    /// A fresh token naming `chat` and, when the run is a room actor, the bot
    /// whose turn it is.
    pub fn mint_actor(self: &Arc<Self>, chat: &str, actor: Option<&str>) -> io::Result<RunToken> {
        let actor = actor.map(str::trim).filter(|bot| !bot.is_empty()).map(str::to_owned);
        let token = generate_token()?;
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                token.clone(),
                RunIdentity {
                    chat: chat.to_owned(),
                    actor: actor.clone(),
                },
            );
        Ok(RunToken {
            token,
            chat: chat.to_owned(),
            actor,
            runs: self.clone(),
        })
    }

    /// The chat and actor `presented` names, when it is one of the live run
    /// tokens. Every token is compared, in constant time, so a match's
    /// position leaks nothing either.
    pub(crate) fn identity_of(&self, presented: Option<&[u8]>) -> Option<RunIdentity> {
        let presented = presented.and_then(strip_bearer)?;
        let runs = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut found = None;
        for (token, identity) in runs.iter() {
            let matched = constant_time_eq(presented, token.as_bytes());
            if matched && found.is_none() {
                found = Some(identity.clone());
            }
        }
        found
    }

    /// The chat `presented` names, when it is one of the live run tokens.
    pub(crate) fn chat_of(&self, presented: Option<&[u8]>) -> Option<String> {
        self.identity_of(presented).map(|identity| identity.chat)
    }

    fn revoke(&self, token: &str) {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(token);
    }

    /// How many run tokens are live (tests, diagnostics).
    pub fn live(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }
}

/// One run's authority: a token naming the chat that run serves. Dropping it
/// revokes the token.
pub struct RunToken {
    token: String,
    chat: String,
    actor: Option<String>,
    runs: Arc<RunTokens>,
}

impl RunToken {
    /// The bearer (`Authorization: Bearer …`).
    pub fn token(&self) -> &str {
        &self.token
    }

    /// The chat this token speaks for — the engine's own answer, never the
    /// caller's claim.
    pub fn chat(&self) -> &str {
        &self.chat
    }

    /// The room actor bot this token speaks for, when it is one.
    pub fn actor(&self) -> Option<&str> {
        self.actor.as_deref()
    }
}

impl Drop for RunToken {
    fn drop(&mut self) {
        self.runs.revoke(&self.token);
    }
}

/// A run token written where a `zeron mcp` process can read it as
/// `$ZERON_IPC_TOKEN_FILE` (the engine's stdio fallback has no HTTP endpoint
/// to hand a token to). Dropping it revokes the token and removes the file.
pub struct RunTokenFile {
    run: RunToken,
    path: PathBuf,
}

impl RunTokenFile {
    /// Write `run`'s token owner-only at `path`.
    pub fn publish(run: RunToken, path: PathBuf) -> io::Result<Self> {
        write_token(&path, run.token())?;
        Ok(Self { run, path })
    }

    pub fn token(&self) -> &str {
        self.run.token()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RunTokenFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// `{data_dir}/ipc-token-run-<id>`: one run's token file, beside the engine's
/// own tokens.
pub fn run_token_path(data_dir: &Path, id: &str) -> PathBuf {
    let id: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(16)
        .collect();
    data_dir.join(format!("ipc-token-run-{id}"))
}

/// `{data_dir}/ipc-token`.
pub fn token_path(data_dir: &Path) -> PathBuf {
    data_dir.join(TOKEN_FILE_NAME)
}

/// `{data_dir}/ipc-token-agent`.
pub fn agent_token_path(data_dir: &Path) -> PathBuf {
    data_dir.join(AGENT_TOKEN_FILE_NAME)
}

/// The tokens one engine start serves: the full one, the agent-scoped one,
/// and the run tokens an agent's own connection presents.
#[derive(Clone)]
pub struct IpcTokens {
    pub full: String,
    pub agent: String,
    /// The per-run tokens, each naming one chat ([`RunTokens`]). Shared with
    /// the engine that mints them (its stdio fallback), so a run token works
    /// on both paths.
    pub runs: Arc<RunTokens>,
}

impl IpcTokens {
    /// Fresh tokens, not written anywhere (tests, in-process servers).
    pub fn generate() -> io::Result<Self> {
        Ok(Self {
            full: generate_token()?,
            agent: generate_token()?,
            runs: RunTokens::new(),
        })
    }

    /// The same tokens, sharing `runs` (the engine's registry).
    pub fn with_runs(self, runs: Arc<RunTokens>) -> Self {
        Self { runs, ..self }
    }
}

/// Mint both tokens and publish them at `{data_dir}/ipc-token` and
/// `{data_dir}/ipc-token-agent`.
pub fn issue_tokens(data_dir: &Path) -> io::Result<IpcTokens> {
    let agent = generate_token()?;
    write_token(&agent_token_path(data_dir), &agent)?;
    let full = issue_token(data_dir)?;
    Ok(IpcTokens {
        full,
        agent,
        runs: RunTokens::new(),
    })
}

/// 32 bytes from the OS CSPRNG, lowercase hex (64 chars).
pub fn generate_token() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes)
        .map_err(|e| io::Error::other(format!("no OS randomness for the IPC token: {e}")))?;
    Ok(hex(&bytes))
}

/// Mint a fresh token and publish it at `{data_dir}/ipc-token`. Called by the
/// engine on every start that serves the IPC port; the previous token (and
/// every client still holding it) stops working.
pub fn issue_token(data_dir: &Path) -> io::Result<String> {
    let token = generate_token()?;
    write_token(&token_path(data_dir), &token)?;
    Ok(token)
}

/// Atomically replace `path` with `token`: a uniquely named sibling created
/// exclusively (never follows a planted symlink) with mode 0600, fsynced, then
/// renamed over the target. A reader sees the old token or the new one, never
/// a torn write.
///
/// Windows has no mode bits: the file inherits the ACL of the data dir
/// (`%LOCALAPPDATA%\Crosspond` — owner, SYSTEM and Administrators only by
/// default), the same protection `session.json` relies on there.
pub fn write_token(path: &Path, token: &str) -> io::Result<()> {
    let dir = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let suffix = generate_token()?;
    let tmp = dir.join(format!(".{TOKEN_FILE_NAME}.{}.tmp", &suffix[..16]));
    let written = write_exclusive(&tmp, token).and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}

/// Create `path` (which must not exist) owner-only and durably write `token`.
fn write_exclusive(path: &Path, token: &str) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    #[cfg(unix)]
    {
        // umask can only clear bits, but be explicit about the contract.
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    file.write_all(token.as_bytes())?;
    file.write_all(b"\n")?;
    file.sync_all()
}

/// The token stored at `path`; `None` when the file is missing or empty.
pub fn read_token(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(Some(raw.trim().to_owned()).filter(|t| !t.is_empty())),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Every token a client should try, best first, deduplicated: the
/// `$ZERON_IPC_TOKEN_FILE` file alone when it's set (an agent's MCP server),
/// else the `$ZERON_IPC_TOKEN` value, then `{data_dir}/ipc-token`. Read at call time — after an engine restart the
/// file already holds the new token. Empty when nothing is configured (an
/// older engine that predates IPC auth still accepts a bare dial).
pub fn client_tokens(data_dir: Option<&Path>) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut push = |token: Option<String>| {
        if let Some(token) = token.map(|t| t.trim().to_owned())
            && !token.is_empty()
            && !tokens.contains(&token)
        {
            tokens.push(token);
        }
    };
    if let Some(file) = std::env::var_os(TOKEN_FILE_ENV).filter(|f| !f.is_empty()) {
        // The file it was given is its authority (an agent's MCP server:
        // the scoped token). Never reach past it for another token.
        push(read_logged(Path::new(&file)));
        return tokens;
    }
    push(std::env::var(TOKEN_ENV).ok());
    if let Some(dir) = data_dir {
        push(read_logged(&token_path(dir)));
    }
    tokens
}

/// The tokens an agent's MCP server tries: the `$ZERON_IPC_TOKEN_FILE` file
/// when set — the engine's own run token, naming this chat — else
/// `{data_dir}/ipc-token-agent` (a `zeron mcp` someone configured by hand,
/// which names no chat at all). Never the full token.
pub fn agent_client_tokens(data_dir: Option<&Path>) -> Vec<String> {
    let file = std::env::var_os(TOKEN_FILE_ENV)
        .filter(|f| !f.is_empty())
        .map(PathBuf::from)
        .or_else(|| data_dir.map(agent_token_path));
    file.and_then(|file| read_logged(&file))
        .map(|token| token.trim().to_owned())
        .filter(|token| !token.is_empty())
        .into_iter()
        .collect()
}

fn read_logged(path: &Path) -> Option<String> {
    read_token(path).unwrap_or_else(|err| {
        tracing::warn!(path = %path.display(), error = %err, "rpc: cannot read the IPC token");
        None
    })
}

/// Which bearer `tokens` an `Authorization` header carries.
pub(crate) enum Bearer {
    /// The app's or the CLI's full token (and an in-process client's).
    Full,
    /// The shared agent-scoped token: allowed methods only, and no chat.
    Agent,
    /// One run's token: allowed methods only, pinned to the chat (and actor
    /// bot, in a room) it names.
    Run { chat: String, actor: Option<String> },
}

/// Which of `tokens` an `Authorization` header carries, if any. The full one
/// wins over the agent one, which wins over a run token; every comparison is
/// constant time.
pub(crate) fn bearer(tokens: &IpcTokens, header: Option<&[u8]>) -> Option<Bearer> {
    if bearer_matches(&tokens.full, header) {
        return Some(Bearer::Full);
    }
    if bearer_matches(&tokens.agent, header) {
        return Some(Bearer::Agent);
    }
    tokens
        .runs
        .identity_of(header)
        .map(|identity| Bearer::Run {
            chat: identity.chat,
            actor: identity.actor,
        })
}

/// Does an `Authorization` header value carry exactly `expected` as its bearer?
/// Constant-time over the token bytes (the length is not secret: every token
/// is 64 hex chars).
pub(crate) fn bearer_matches(expected: &str, header: Option<&[u8]>) -> bool {
    let Some(header) = header else {
        return false;
    };
    let Some(presented) = strip_bearer(header) else {
        return false;
    };
    constant_time_eq(presented, expected.as_bytes())
}

fn strip_bearer(header: &[u8]) -> Option<&[u8]> {
    const SCHEME: &[u8] = b"bearer ";
    if header.len() < SCHEME.len() || !header[..SCHEME.len()].eq_ignore_ascii_case(SCHEME) {
        return None;
    }
    Some(header[SCHEME.len()..].trim_ascii())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[usize::from(byte >> 4)] as char);
        out.push(DIGITS[usize::from(byte & 0x0f)] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_fresh_32_byte_hex() {
        let a = generate_token().unwrap();
        let b = generate_token().unwrap();
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn issue_replaces_the_file_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let first = issue_token(dir.path()).unwrap();
        assert_eq!(
            read_token(&token_path(dir.path())).unwrap(),
            Some(first.clone())
        );
        let second = issue_token(dir.path()).unwrap();
        assert_ne!(first, second, "every engine start rotates the token");
        assert_eq!(read_token(&token_path(dir.path())).unwrap(), Some(second));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(token_path(dir.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "token file must be owner-only");
        }
        // No temp files left behind.
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, vec![TOKEN_FILE_NAME.to_string()]);
    }

    #[cfg(unix)]
    #[test]
    fn issue_replaces_a_planted_symlink_instead_of_writing_through_it() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "untouched").unwrap();
        std::os::unix::fs::symlink(&victim, token_path(dir.path())).unwrap();
        issue_token(dir.path()).unwrap();
        assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        assert!(
            !std::fs::symlink_metadata(token_path(dir.path()))
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }

    #[test]
    fn missing_or_empty_token_reads_as_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_token(&token_path(dir.path())).unwrap(), None);
        std::fs::write(token_path(dir.path()), "\n").unwrap();
        assert_eq!(read_token(&token_path(dir.path())).unwrap(), None);
    }

    /// A run token names one chat and stops working when its holder drops; the
    /// shared agent token names none, whatever header came with it.
    #[test]
    fn a_run_token_names_one_chat_and_is_revoked_with_its_holder() {
        let tokens = IpcTokens::generate().unwrap();
        let run = tokens.runs.mint("chat-a").unwrap();
        let presented = format!("Bearer {}", run.token());
        assert_eq!(
            tokens.runs.chat_of(Some(presented.as_bytes())),
            Some("chat-a".to_owned())
        );
        assert!(matches!(
            bearer(&tokens, Some(presented.as_bytes())),
            Some(Bearer::Run { chat, actor: None }) if chat == "chat-a"
        ));
        // The shared agent token reaches the same server, and names no chat.
        let agent = format!("Bearer {}", tokens.agent);
        assert!(matches!(
            bearer(&tokens, Some(agent.as_bytes())),
            Some(Bearer::Agent)
        ));
        // The app's full token still wins for the app.
        let full = format!("Bearer {}", tokens.full);
        assert!(matches!(
            bearer(&tokens, Some(full.as_bytes())),
            Some(Bearer::Full)
        ));
        drop(run);
        assert_eq!(tokens.runs.chat_of(Some(presented.as_bytes())), None);
        assert_eq!(tokens.runs.live(), 0);
    }

    /// The run token's file is owner-only and gone when its holder drops.
    #[test]
    fn a_run_token_file_is_removed_when_its_run_ends() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = RunTokens::new();
        let path = run_token_path(dir.path(), "run-1!");
        let file = RunTokenFile::publish(tokens.mint("chat-b").unwrap(), path.clone()).unwrap();
        assert_eq!(read_token(&path).unwrap(), Some(file.token().to_owned()));
        assert_eq!(tokens.live(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        drop(file);
        assert!(!path.exists());
        assert_eq!(tokens.live(), 0);
    }

    #[test]
    fn bearer_matching_is_exact() {
        let token = "ab".repeat(32);
        let header = format!("Bearer {token}");
        assert!(bearer_matches(&token, Some(header.as_bytes())));
        assert!(bearer_matches(
            &token,
            Some(format!("bearer  {token} ").as_bytes())
        ));
        assert!(!bearer_matches(&token, None));
        assert!(!bearer_matches(&token, Some(token.as_bytes())));
        assert!(!bearer_matches(&token, Some(b"Bearer ")));
        assert!(!bearer_matches(
            &token,
            Some(format!("Bearer {}", "ab".repeat(31)).as_bytes())
        ));
        assert!(!bearer_matches(
            &token,
            Some(format!("Bearer {}cd", "ab".repeat(31)).as_bytes())
        ));
        assert!(!bearer_matches(
            &token,
            Some(format!("Basic {token}").as_bytes())
        ));
    }
}
