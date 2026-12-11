//! The account hooks' shell for the scripts — and, with no account any more,
//! what is left of them: opening a page in the browser, and the string helper
//! every module here uses.
//!
//! Crosspond has no accounts (ADR 0083, issue #436 phase 4). The WorkOS
//! session, the browser sign-in, the `account.*` script surface, the edge
//! calls it carried (username, card, organization, invitations, photos) and
//! the engine restarts that followed a change of session are gone. What
//! remains is the machinery other modules still ask for: `text`, and
//! `open_sign_in`/`no_browser`, which open an agent's own login page in the
//! browser (Claude's, Codex's, an MCP server's) and honour the rigs' switch
//! that stops one opening.
//!
//! Connections are `@account/direct_hosts`' business now: this machine's own
//! workspace, the hosts it paired with, and the pairing string.

use zgx_desktop::WindowContext;
use zgx_script::{ScriptHost, Value};

/// Whether this window offers anything here: nothing, and kept as the call
/// site other modules make (they used to install the account's actions).
pub fn install(_cx: &mut WindowContext, _host: &ScriptHost) {}

pub fn text(value: &Value) -> String {
    match value {
        Value::Str(s) => s.to_string(),
        _ => String::new(),
    }
}

/// Opens a page the engine handed us in the browser. `ZERON_ZGX_PRIVATE_SIGNIN=1`
/// (development) opens it in a private Chrome window instead, so the
/// browser's own sessions (a Google account it signs into by itself) can't
/// pick the account: every sign-in asks.
pub fn open_sign_in(url: &str) -> std::io::Result<()> {
    if no_browser(url) {
        return Ok(());
    }
    if cfg!(target_os = "macos") && std::env::var_os("ZERON_ZGX_PRIVATE_SIGNIN").is_some() {
        return std::process::Command::new("/usr/bin/open")
            .args(["-na", "Google Chrome", "--args", "--incognito", url])
            .spawn()
            .map(|_| ());
    }
    open::that_detached(url)
}

/// `ZERON_ZGX_NO_BROWSER=1` (development: trying a flow without a browser
/// window opening on this Mac): the page isn't opened, only its host said.
/// Set to a file's path, the page goes in that file (owner-only), for a
/// test rig's own browser to open.
pub fn no_browser(url: &str) -> bool {
    let Some(setting) = crate::dev::smoke_switch("ZERON_ZGX_NO_BROWSER") else {
        return false;
    };
    let host = url.split("://").nth(1).and_then(|rest| rest.split(['/', '?']).next()).unwrap_or("");
    eprintln!("zeron-zgx: (not opened: a page on {host})");
    if setting != "1" {
        #[cfg(unix)]
        {
            use std::{io::Write, os::unix::fs::OpenOptionsExt};
            let written = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&setting)
                .and_then(|mut file| file.write_all(url.as_bytes()));
            if let Err(error) = written {
                eprintln!("zeron-zgx: the page couldn't be written for the rig: {error}");
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_reads_strings_and_nothing_else() {
        assert_eq!(text(&Value::from("a")), "a");
        assert_eq!(text(&Value::Nil), "");
        assert_eq!(text(&Value::Bool(true)), "");
    }
}
