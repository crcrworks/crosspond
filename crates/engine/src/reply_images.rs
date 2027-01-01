//! Reply images when a child chat's final words are delivered to a parent chat.
//!
//! A reply image is read only from strictly inside the displaying chat's
//! folder (`chat_image_root` / `read_chat_image_chunk`). A child thread or
//! delegated chat may work in another folder (its own worktree, subbot home,
//! or another checkout), so a Markdown image reference in its final reply
//! points outside the parent's jail and cannot be shown there. At the delivery
//! seam — where the child's words become the parent's result — this module
//! copies each valid child-folder raster into the parent's own folder and
//! rewrites its destination; anything outside, missing, linked, or unsupported
//! is left untouched. The read jails themselves are never widened.

use std::ops::Range;
use std::path::{Path, PathBuf};

use zeron_markdown::parser::{InlineImage, InlineRun};
use zeron_markdown::{Block, parse_full};

use crate::doc_host::DocHost;
use crate::workspace_host::WorkspaceHost;

/// Rewrite Markdown image destinations in `text` when a result from
/// `child_chat_id` is delivered to `parent_chat_id`.
///
/// Only locally hosted chats with a valid folder of their own are handled:
/// remote children, invalid/homeless folders, missing chat rows, and a shared
/// parent/child folder all leave `text` unchanged (fail closed). Each eligible
/// image is copied with [`crate::uploads::copy_chat_image`] and its reference
/// is rewritten to the copy inside the parent's folder; failed copies leave
/// the original reference alone.
pub(crate) fn rewrite_result_images(
    doc_host: &DocHost,
    workspace: &WorkspaceHost,
    child_chat_id: &str,
    parent_chat_id: &str,
    text: &str,
) -> String {
    let Ok(Some(child)) = workspace.chat(child_chat_id) else {
        return text.to_owned();
    };
    let Ok(Some(parent)) = workspace.chat(parent_chat_id) else {
        return text.to_owned();
    };
    if child.device_id != doc_host.device_id() || parent.device_id != doc_host.device_id() {
        return text.to_owned();
    }
    let Some(child_root) = chat_image_root(doc_host, &child) else {
        return text.to_owned();
    };
    let Some(parent_root) = chat_image_root(doc_host, &parent) else {
        return text.to_owned();
    };
    let (Ok(child_real), Ok(parent_real)) = (
        std::fs::canonicalize(&child_root),
        std::fs::canonicalize(&parent_root),
    ) else {
        return text.to_owned();
    };
    if child_real == parent_real {
        return text.to_owned();
    }
    rewrite_markdown_images(text, |source| {
        let source = child_image_path(source, &child_root)?;
        let copied =
            crate::uploads::copy_chat_image(&source.to_string_lossy(), &child_root, &parent_root)
                .ok()?;
        Some(copied.to_string_lossy().into_owned())
    })
}

/// A chat's reply-image root, resolved with the same fail-closed rules as the
/// RPC's `chat_image_root` (`crate::rpc::chat_image_folder`).
fn chat_image_root(doc_host: &DocHost, chat: &zeron_proto::Chat) -> Option<PathBuf> {
    let repos = doc_host.repos()?;
    let uploads = doc_host.uploads_store()?;
    let home = crate::repos::session_home_dir().ok()?;
    let scratch_root = repos.scratch_root();
    let data = [
        repos.data_dir().to_path_buf(),
        uploads.dir().to_path_buf(),
        scratch_root.clone(),
    ];
    crate::rpc::chat_image_folder(
        chat.cwd.as_deref(),
        &scratch_root,
        &home,
        &data,
        &crate::repos::bots_root(&scratch_root),
    )
    .ok()
}

/// The source path a reply image reference names, mirroring the UI's reply
/// image policy: a whole path on the chat's device or a relative path in the
/// chat's folder, of a raster extension; URLs, schemes, home (`~`) and network
/// or device paths are refused. The child folder jail does the rest.
fn child_image_path(src: &str, root: &Path) -> Option<PathBuf> {
    let src = src.trim();
    if src.is_empty() || src.starts_with('~') {
        return None;
    }
    if let Some((scheme, _)) = src.split_once(':') {
        let mut chars = scheme.chars();
        if scheme.len() > 1
            && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        {
            return None;
        }
    }
    if src.starts_with("//") || src.starts_with("\\\\") {
        return None;
    }
    let bytes = src.as_bytes();
    if bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && !matches!(bytes.get(2), Some(b'/') | Some(b'\\'))
    {
        return None;
    }
    let ext = Path::new(src)
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)?;
    if !matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif") {
        return None;
    }
    if Path::new(src).is_absolute() {
        Some(PathBuf::from(src))
    } else {
        let rel = src
            .strip_prefix("./")
            .or_else(|| src.strip_prefix(".\\"))
            .unwrap_or(src);
        (!rel.is_empty()).then(|| root.join(rel))
    }
}

enum ImageTarget {
    /// An inline destination span (including `<…>` when bracketed) to replace.
    Destination(Range<usize>),
    /// A reference/collapsed/shortcut image whose whole spelling becomes an
    /// inline image with the rewritten destination.
    Reference { range: Range<usize>, alt: String },
}

/// Rewrite the source of every image in a complete Markdown document for which
/// `replace` returns a replacement. Only actual image syntax is touched:
/// code blocks/spans, links, prose, raw HTML and other markup stay as written.
fn rewrite_markdown_images(text: &str, mut replace: impl FnMut(&str) -> Option<String>) -> String {
    let tree = parse_full(text);
    let mut images = Vec::new();
    for block in &tree.blocks {
        collect_images(&block.block, &mut images);
    }
    let mut edits = Vec::new();
    for image in images {
        let Some(target) = locate_image(text, image) else {
            continue;
        };
        let Some(replacement) = replace(&image.source) else {
            continue;
        };
        let Some(destination) = format_destination(&replacement) else {
            continue;
        };
        match target {
            ImageTarget::Destination(span) => edits.push((span, destination)),
            ImageTarget::Reference { range, alt } => {
                edits.push((range, format!("![{alt}]({destination})")))
            }
        }
    }
    if edits.is_empty() {
        return text.to_owned();
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(text.len() + edits.len() * 32);
    let mut copied = 0usize;
    for (range, replacement) in edits {
        if range.start < copied || range.end > text.len() || range.start >= range.end {
            continue;
        }
        out.push_str(&text[copied..range.start]);
        out.push_str(&replacement);
        copied = range.end;
    }
    out.push_str(&text[copied..]);
    out
}

fn collect_images<'a>(block: &'a Block, images: &mut Vec<&'a InlineImage>) {
    let from_runs = |runs: &'a [InlineRun], images: &mut Vec<&'a InlineImage>| {
        for run in runs {
            if let Some(image) = run.style.image.as_ref() {
                images.push(image);
            }
        }
    };
    match block {
        Block::Paragraph { runs } | Block::Heading { runs, .. } => from_runs(runs, images),
        Block::BlockQuote { children } => {
            for child in children {
                collect_images(child, images);
            }
        }
        Block::List { items, .. } => {
            for item in items {
                for child in item {
                    collect_images(child, images);
                }
            }
        }
        Block::Table { header, rows, .. } => {
            for cell in header {
                from_runs(cell, images);
            }
            for row in rows {
                for cell in row {
                    from_runs(cell, images);
                }
            }
        }
        Block::CodeBlock { .. } | Block::Math { .. } | Block::Rule => {}
    }
}

/// Find the editable span of one parsed image in the original source, or
/// `None` when its raw spelling is not one we can safely rewrite (escaped
/// destination, unusual layout, malformed range).
fn locate_image(text: &str, image: &InlineImage) -> Option<ImageTarget> {
    let range = image.source_range.clone();
    if range.start >= range.end || range.end > text.len() {
        return None;
    }
    let bytes = text.as_bytes();
    if bytes.get(range.start) != Some(&b'!') || bytes.get(range.start + 1) != Some(&b'[') {
        return None;
    }
    let mut depth = 1usize;
    let mut escaped = false;
    let mut i = range.start + 2;
    while i < range.end {
        let byte = bytes[i];
        if escaped {
            escaped = false;
        } else if byte == b'\\' {
            escaped = true;
        } else if byte == b'[' {
            depth += 1;
        } else if byte == b']' {
            depth -= 1;
            if depth == 0 {
                break;
            }
        }
        i += 1;
    }
    if depth != 0 || i >= range.end {
        return None;
    }
    let close_alt = i;
    let after = close_alt + 1;
    if bytes.get(after) != Some(&b'(') {
        let alt = text.get(range.start + 2..close_alt)?.to_owned();
        return Some(ImageTarget::Reference { range, alt });
    }
    let mut start = after + 1;
    while start < range.end && bytes.get(start) == Some(&b' ') {
        start += 1;
    }
    if bytes.get(start) == Some(&b'<') {
        let inner_start = start + 1;
        let mut j = inner_start;
        let mut escaped = false;
        while j < range.end {
            let byte = bytes[j];
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'>' {
                if text.get(inner_start..j)? == image.source {
                    return Some(ImageTarget::Destination(start..j + 1));
                }
                return None;
            }
            j += 1;
        }
        return None;
    }
    // A bare destination ends before its closing `)` (possibly with a title
    // after whitespace); the parsed source must be its prefix verbatim.
    let end = range.end.checked_sub(1)?;
    if bytes.get(end) != Some(&b')') {
        return None;
    }
    let raw = text.get(start..end)?.trim_end_matches(' ');
    let source_len = image.source.len();
    if !raw.starts_with(&image.source)
        || raw
            .get(source_len..)
            .is_some_and(|rest| !rest.is_empty() && !rest.starts_with(char::is_whitespace))
    {
        return None;
    }
    Some(ImageTarget::Destination(start..start + source_len))
}

/// A parent-side path as a Markdown destination: bare when safe, angle-bracketed
/// when it contains spaces or parentheses, and refused when it cannot be spelled.
fn format_destination(path: &str) -> Option<String> {
    if path.is_empty() || path.chars().any(|c| c.is_control()) {
        return None;
    }
    if !path.contains([' ', '(', ')', '<', '>', '\t']) {
        return Some(path.to_owned());
    }
    if !path.contains(['<', '>']) {
        return Some(format!("<{path}>"));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rewrite(text: &str, f: impl FnMut(&str) -> Option<String>) -> String {
        rewrite_markdown_images(text, f)
    }

    #[test]
    fn rewrites_only_image_destinations_and_leaves_code_and_links_alone() {
        let source = "Before ![alt](a.png \"Title\") and [a link](/old/a.png).\n\n\
                      ```\n![code](/old/a.png)\n```\n\n\
                      Inline `![codepan](/old/a.png)` stays.\n\n\
                      Angle: ![spaced](</old/with space.png>) and ref: ![ref][pic].\n\n\
                      [pic]: /old/ref.png\n";
        let out = rewrite(source, |src| {
            if src == "a.png" {
                Some("/new/a.png".to_owned())
            } else {
                src.starts_with("/old/")
                    .then(|| format!("/new/{}", &src[5..]))
            }
        });
        // Inline keeps its title; the link, fenced block and code span are untouched.
        assert!(out.contains("![alt](/new/a.png \"Title\")"), "{out}");
        assert!(out.contains("[a link](/old/a.png)"), "{out}");
        assert!(out.contains("```\n![code](/old/a.png)\n```"), "{out}");
        assert!(out.contains("`![codepan](/old/a.png)`"), "{out}");
        // Angle-bracketed and reference images are rewritten to safe inline forms.
        assert!(out.contains("![spaced](</new/with space.png>)"), "{out}");
        assert!(out.contains("![ref](/new/ref.png)"), "{out}");
        // The reference definition itself is left alone.
        assert!(out.contains("[pic]: /old/ref.png"), "{out}");
        // A destination not accepted by the callback stays exactly as it was.
        let kept = rewrite("![a](missing.png) ![b](/ok.png)", |src| {
            (src == "/ok.png").then(|| "/new/ok.png".to_owned())
        });
        assert_eq!(kept, "![a](missing.png) ![b](/new/ok.png)");
    }

    #[test]
    fn destinations_with_parentheses_or_spaces_are_bracketed() {
        assert_eq!(format_destination("/p/a.png"), Some("/p/a.png".into()));
        assert_eq!(
            format_destination("/p/a b (1).png"),
            Some("</p/a b (1).png>".into())
        );
        assert_eq!(format_destination("/p/a>b.png"), None);
        assert_eq!(format_destination("/p/a\nb.png"), None);
    }

    #[test]
    fn child_image_paths_follow_the_reply_image_policy() {
        let root = Path::new("/child");
        assert_eq!(
            child_image_path("/child/a.png", root),
            Some(PathBuf::from("/child/a.png"))
        );
        assert_eq!(
            child_image_path("./shots/a.JPEG", root),
            Some(root.join("shots/a.JPEG"))
        );
        for bad in [
            "",
            "~/a.png",
            "https://x/a.png",
            "file:///a.png",
            "//host/a.png",
            r"\\host\a.png",
            "C:a.png",
            "a.txt",
            "a.svg",
        ] {
            assert_eq!(child_image_path(bad, root), None, "{bad:?}");
        }
    }
}
