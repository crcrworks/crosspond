//! Entry cap and local persistence for oversized tool results.
//!
//! Long harness sessions keep every `toolResult` in their transcript, so one
//! large result is paid for again on every later request. A result over
//! [`TOOL_RESULT_CAP_CHARS`] is therefore stored whole under
//! [`TOOL_OUTPUT_DIR_ENV`] (or the configured store root) and the model is
//! given a head/tail preview plus the file path. The preview tells the model
//! how to page the file instead of re-running the tool (or re-reading the
//! original file), which would only add another copy of the same output.
//!
//! The store is a per-chat directory of UUID-named text files. Readers page it
//! through [`read_output`] (or the harness's own offset/limit file read tool);
//! [`ToolOutputChunk`] has the same shape as the engine's command-output read,
//! so a persisted result can be served in bounded chunks too.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::{TOOL_OUTPUT_CHUNK_BYTES, ToolOutputChunk};

/// The environment variable naming the persisted tool-output directory.
pub const TOOL_OUTPUT_DIR_ENV: &str = "ZERON_TOOL_OUTPUT_DIR";
/// Characters in one tool result before it is replaced by a preview + pointer.
/// The 2026-12-25 measurement saw 1,533 results over 20k characters in 48h.
pub const TOOL_RESULT_CAP_CHARS: usize = 20_000;
/// Characters of the beginning kept in the preview.
pub const TOOL_RESULT_PREVIEW_HEAD_CHARS: usize = 4_000;
/// Characters of the end kept in the preview.
pub const TOOL_RESULT_PREVIEW_TAIL_CHARS: usize = 2_000;

/// One full tool output written to the local store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredToolOutput {
    /// The file id, usable with [`read_output`].
    pub id: String,
    /// Absolute or configured path of the stored text file.
    pub path: PathBuf,
    /// Size of the full output in bytes.
    pub bytes: u64,
    /// Size of the full output in Unicode scalar values.
    pub chars: u64,
    /// Lines in the full output.
    pub lines: u64,
}

/// The preview and pointer that replace an oversized tool result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CappedToolResult {
    pub text: String,
    pub stored: StoredToolOutput,
    /// Characters left out of the preview.
    pub omitted_chars: u64,
}

/// The directory component for `chat_id`: [A-Za-z0-9_-] stays, anything else
/// is percent-escaped so a chat id can never leave the store root.
fn chat_dir(chat_id: &str) -> String {
    let mut out = String::with_capacity(chat_id.len());
    for byte in chat_id.bytes() {
        match byte {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' => out.push(byte as char),
            other => {
                use std::fmt::Write as _;
                let _ = write!(out, "%{other:02X}");
            }
        }
    }
    if out.is_empty() {
        out.push_str("_");
    }
    out
}

/// Whether `id` is a safe file id in the tool-output store.
pub fn is_valid_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The file path of output `id` for `chat_id` under `root`.
pub fn output_path(root: &Path, chat_id: &str, id: &str) -> PathBuf {
    root.join(chat_dir(chat_id)).join(format!("{id}.txt"))
}

/// Count Unicode scalar values without allocating a change-sized buffer.
pub fn char_count(text: &str) -> usize {
    text.chars().count()
}

/// Whether `text` is over the entry cap and should be persisted + previewed.
pub fn is_oversized(text: &str) -> bool {
    char_count(text) > TOOL_RESULT_CAP_CHARS
}

/// Store `text` whole under `root/chat/` and return its metadata. The write is
/// atomic (temporary file in the same directory, then rename) so a reader never
/// sees a half-written output.
pub fn store_output(
    root: &Path,
    chat_id: &str,
    _tool_name: &str,
    text: &str,
) -> io::Result<StoredToolOutput> {
    let dir = root.join(chat_dir(chat_id));
    fs::create_dir_all(&dir)?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let path = dir.join(format!("{id}.txt"));
    let temp = dir.join(format!(".{id}.tmp"));
    fs::write(&temp, text.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&temp, fs::Permissions::from_mode(0o600));
    }
    if let Err(err) = fs::rename(&temp, &path) {
        let _ = fs::remove_file(&temp);
        return Err(err);
    }
    Ok(StoredToolOutput {
        id,
        path,
        bytes: text.len() as u64,
        chars: char_count(text) as u64,
        lines: text.lines().count() as u64,
    })
}

/// The head/tail preview and pointer for `text`, or `None` when it fits the
/// entry cap (so normal results keep their exact text).
pub fn cap_text(text: &str, stored: &StoredToolOutput) -> Option<CappedToolResult> {
    let total = char_count(text);
    if total <= TOOL_RESULT_CAP_CHARS {
        return None;
    }
    let head_chars = TOOL_RESULT_PREVIEW_HEAD_CHARS;
    let tail_chars = TOOL_RESULT_PREVIEW_TAIL_CHARS;
    let omitted = total.saturating_sub(head_chars + tail_chars);
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text
        .chars()
        .skip(total.saturating_sub(tail_chars))
        .collect();
    let pointer = stored.path.display();
    let marker = format!(
        "… [{omitted} chars omitted: full output saved at {pointer} ({} bytes, {} lines). \
         Read it in chunks with offset/limit; do not re-run the tool or cat the whole file.]",
        stored.bytes, stored.lines
    );
    let text_out = if tail.is_empty() {
        format!("{head}\n{marker}")
    } else {
        format!("{head}\n{marker}\n{tail}")
    };
    Some(CappedToolResult {
        text: text_out,
        stored: stored.clone(),
        omitted_chars: omitted as u64,
    })
}

/// Read one bounded chunk of a stored output from byte `offset`, ending on a
/// character boundary. `trimmed` is false: the whole output is kept; only the
/// preview in the model's transcript is capped.
pub fn read_output(
    root: &Path,
    chat_id: &str,
    id: &str,
    offset: u64,
) -> io::Result<ToolOutputChunk> {
    if !is_valid_id(id) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid output id"));
    }
    let path = output_path(root, chat_id, id);
    let bytes = fs::read(&path)?;
    let text = String::from_utf8(bytes)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let start = usize::try_from(offset)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "offset out of range"))?;
    if start > text.len() || !text.is_char_boundary(start) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "offset is not a character boundary"));
    }
    let mut end = (start + TOOL_OUTPUT_CHUNK_BYTES).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(ToolOutputChunk {
        text: text[start..end].to_owned(),
        next_offset: end as u64,
        done: end == text.len(),
        bytes: text.len() as u64,
        lines: text.lines().count() as u64,
        trimmed: false,
        exit_code: None,
    })
}

/// Read every chunk of a stored output and join it back into the full text.
pub fn read_output_all(
    root: &Path,
    chat_id: &str,
    id: &str,
) -> io::Result<(String, ToolOutputChunk)> {
    let mut text = String::new();
    let mut offset = 0u64;
    loop {
        let chunk = read_output(root, chat_id, id, offset)?;
        text.push_str(&chunk.text);
        if chunk.done {
            return Ok((text, chunk));
        }
        if chunk.next_offset <= offset {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "output read made no progress"));
        }
        offset = chunk.next_offset;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_oversized_output_gets_a_preview_pointer_and_full_file() {
        let dir = tempfile::tempdir().unwrap();
        let output: String = (0..3_000)
            .map(|i| format!("line {i:04} {}\n", "x".repeat(10)))
            .collect();
        assert!(is_oversized(&output));
        let stored = store_output(dir.path(), "chat-1", "bash", &output).unwrap();
        let capped = cap_text(&output, &stored).unwrap();
        assert!(capped.text.contains("line 0000"));
        assert!(capped.text.contains("line 2999"));
        assert!(capped.text.contains("saved at"));
        assert!(capped.text.contains(&stored.path.display().to_string()));
        assert!(capped.text.contains("do not re-run the tool"));
        assert!(char_count(&capped.text) < TOOL_RESULT_CAP_CHARS);
        assert_eq!(capped.omitted_chars, stored.chars - 6_000);
        assert_eq!(fs::read_to_string(&stored.path).unwrap(), output);
        assert_eq!(stored.bytes, output.len() as u64);
        assert_eq!(stored.lines, 3_000);
    }

    #[test]
    fn a_normal_output_is_not_changed_and_a_pointer_round_trips_in_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let small = "all good\n";
        assert!(!is_oversized(small));
        // Even if a metadata record exists, a normal output's text stays exact.
        let stored = store_output(dir.path(), "chat-1", "bash", small).unwrap();
        assert_eq!(cap_text(small, &stored), None);

        // A pointer read returns the full oversized text in bounded chunks.
        let output: String = (0..1_500)
            .map(|i| format!("row {i}: {}\n", "é ".repeat(50)))
            .collect();
        let stored = store_output(dir.path(), "chat-2", "read", &output).unwrap();
        let (text, last) = read_output_all(dir.path(), "chat-2", &stored.id).unwrap();
        assert_eq!(text, output);
        assert!(last.done && !last.trimmed);
        assert_eq!(last.bytes, output.len() as u64);
        assert_eq!(last.lines, 1_500);
        let first = read_output(dir.path(), "chat-2", &stored.id, 0).unwrap();
        assert!(first.text.len() <= TOOL_OUTPUT_CHUNK_BYTES);
        assert!(!first.done);
        let inside_char = output.find('é').unwrap() + 1;
        assert!(read_output(dir.path(), "chat-2", &stored.id, inside_char as u64).is_err());
    }

    #[test]
    fn a_chat_id_cannot_escape_the_store_root() {
        let dir = tempfile::tempdir().unwrap();
        let stored = store_output(dir.path(), "../outside", "t", "x").unwrap();
        assert!(stored.path.starts_with(dir.path()));
        assert!(fs::read_to_string(dir.path().join("%2E%2E%2Foutside").join(format!("{}.txt", stored.id))).is_ok());
        assert!(read_output(dir.path(), "chat-1", "../bad", 0).is_err());
    }
}
