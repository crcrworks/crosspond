//! The bounded identity copy a remote thread runs from (ADR 0084 §5, slice S5).
//!
//! A remote thread runs the same bot without syncing its home: the parent
//! composes a [`SpawnBundle`] from an allow-list of identity files, the target
//! verifies every hash and materializes it under
//! `{data}/bots/<owner>/spawns/<spawnId>/`. Nothing is written back, and a
//! bundle over one of the limits is a refusal by name, never a truncation.
//!
//! [`compose`] is the parent's half and [`apply`] the target's; `apply` is the
//! one function the RPC handler and [`crate::spawns::Spawns::recover`] share,
//! so a replay applies the bytes the target kept rather than a parent that may
//! be gone.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use zeron_proto::Bot;
use zeron_proto::spawn::{
    BundleFile, BundleManifest, SPAWN_BUNDLE_MAX_BYTES, SPAWN_BUNDLE_MAX_FILES,
    SPAWN_FILE_MAX_BYTES, SpawnBundle,
};

use crate::bot_skills::{SKILL_FILE, SkillLibrary};

/// The home files that make a bot (or a subbot) who it is.
const HOME_FILES: [&str; 2] = ["BOTS.md", "MEMORY.md"];
/// The skills folder under a home: private folders live here by content, an
/// attached shared skill is a link into this device's library.
const SKILLS_DIR: &str = ".agents/skills";
/// The workflow pairs a home carries (`workflows/*.yaml|*.yml|*.md`).
const WORKFLOWS_DIR: &str = "workflows";
/// The knowledge bodies: `memory/**/*.md`.
const MEMORY_DIR: &str = "memory";

/// The bundle path separator, whatever the host's filesystem uses: a bundle
/// travels between machines, so its paths are always `/`-joined.
fn bundle_path(parts: &[&str]) -> String {
    parts.join("/")
}

/// Compose the identity bundle for `identity` from `home`.
///
/// The allow-list is a whitelist of identity files, not a blacklist of
/// secrets: a `.env`, a binary, a checkout or anything else a bot happens to
/// keep in its home stays behind, silently and by design.
///
/// Shared skills the identity is attached to travel by content, materialized
/// under `.agents/skills/<id>/`, because a link into this device's library
/// would point nowhere on the target. A private skill of the same name wins
/// (it shadows the shared one here, so it must shadow it there).
///
/// A home that does not exist on this engine composes to an empty bundle: a
/// subbot whose home is already on the target travels as identity only.
pub fn compose(identity: &Bot, home: &Path, library: &SkillLibrary) -> Result<SpawnBundle, String> {
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut problems: Vec<String> = Vec::new();

    // The home itself is a root too: a linked home is not the bot's folder.
    // It used to compose to an empty bundle with nothing in `problems`, which
    // read as "this bot has no identity" rather than "this engine cannot
    // bundle it" (S5 review). Name it instead.
    if let Ok(metadata) = std::fs::symlink_metadata(home)
        && !metadata.is_dir()
    {
        return Err(format!(
            "{} is a symlink or not a regular directory; refusing to bundle a home that \
             reads files from outside it",
            home.display()
        ));
    }
    if regular_dir(home).is_some() {
        for name in HOME_FILES {
            add_file(&mut files, home, &home.join(name))?;
        }
        // Every allow-listed directory root must itself be a real directory:
        // `read_dir` follows a symlinked root, and a home with `memory` linked
        // elsewhere would then bundle files from outside the home. The roots
        // are checked with `symlink_metadata`, exactly as their entries are.
        if let Some(memory) = regular_dir(&home.join(MEMORY_DIR)) {
            collect_regular(&mut files, home, &memory, &mut |relative| {
                relative.ends_with(".md")
            })?;
        }
        // Private skills: the folders a person or a bot put in the home. A
        // link (a shared skill's activation) is not private and is not read
        // through: its definition is added below, by content.
        if let Some(skills) = regular_dir(&home.join(SKILLS_DIR)) {
            collect_regular(&mut files, home, &skills, &mut |_| true)?;
        }
        // The workflow pairs, top-level only: a workflow is a file the engine
        // reads, not an arbitrary tree.
        if let Some(workflows) = regular_dir(&home.join(WORKFLOWS_DIR))
            && let Ok(entries) = std::fs::read_dir(&workflows)
        {
            for entry in entries.flatten() {
                let path = entry.path();
                let is_file = entry.file_type().is_ok_and(|kind| kind.is_file());
                let allowed = path
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .is_some_and(|extension| matches!(extension, "yaml" | "yml" | "md"));
                if !is_file || !allowed {
                    continue;
                }
                add_file(&mut files, home, &path)?;
            }
        }
    }

    // Attached shared skills, by content. A private folder of the same name is
    // already in the map and stays; a definition this device does not hold is
    // said in the manifest's problems rather than silently missing.
    for id in &identity.skills {
        if !zeron_proto::valid_shared_skill_id(id) {
            problems.push(format!(
                "the shared skill `{id}` has an id this engine cannot bundle"
            ));
            continue;
        }
        // The library entry must be a real directory too: its files travel by
        // content, and a link out of the library is not this device's copy.
        let Some(dir) = regular_dir(&library.dir(id)) else {
            problems.push(format!(
                "the shared skill `{id}` is not a regular folder in this device's library"
            ));
            continue;
        };
        if !dir.join(SKILL_FILE).is_file() {
            problems.push(format!(
                "the shared skill `{id}` is not in this device's library"
            ));
            continue;
        }
        let mut skill_files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        collect_regular(&mut skill_files, &dir, &dir, &mut |_| true)?;
        for (relative, bytes) in skill_files {
            let path = bundle_path(&[SKILLS_DIR, id, &relative]);
            files.entry(path).or_insert(bytes);
        }
    }

    // The explicit limits, checked once before the manifest is built: over a
    // limit is a refusal that names the file and the number.
    let mut total: usize = 0;
    if files.len() > SPAWN_BUNDLE_MAX_FILES {
        return Err(format!(
            "the bundle holds {} files; the limit is {SPAWN_BUNDLE_MAX_FILES}",
            files.len()
        ));
    }
    for (path, bytes) in &files {
        if bytes.len() > SPAWN_FILE_MAX_BYTES {
            return Err(format!(
                "{} is {} KiB; the limit for one file is {} KiB",
                path,
                bytes.len() / 1024,
                SPAWN_FILE_MAX_BYTES / 1024
            ));
        }
        total += bytes.len();
    }
    if total > SPAWN_BUNDLE_MAX_BYTES {
        return Err(format!(
            "the bundle is {:.1} MiB; the limit is {} MiB",
            total as f64 / (1024.0 * 1024.0),
            SPAWN_BUNDLE_MAX_BYTES / (1024 * 1024)
        ));
    }

    let files: Vec<BundleFile> = files
        .into_iter()
        .map(|(path, bytes)| BundleFile {
            sha256: sha256_hex(&bytes),
            path,
            bytes: base64::engine::general_purpose::STANDARD.encode(bytes),
        })
        .collect();
    let manifest = BundleManifest {
        digest: digest_of(&files),
        bytes: total as u64,
        files: files.len(),
        problems,
    };
    Ok(SpawnBundle { manifest, files })
}

/// Verify the manifest and every hash, then write the files into `home`.
///
/// Nothing is written before the whole bundle verifies, so a payload that is
/// missing a file or does not match its hash leaves no partial identity. It is
/// idempotent: a replay re-verifies and overwrites the same paths.
pub fn apply(home: &Path, bundle: &SpawnBundle) -> Result<(), String> {
    let verified = verify(bundle)?;
    std::fs::create_dir_all(home).map_err(|error| format!("{}: {error}", home.display()))?;
    for (relative, bytes) in verified {
        let path = home.join(&relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("{}: {error}", parent.display()))?;
        }
        std::fs::write(&path, bytes).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}

/// Verify a bundle without writing it: the manifest's digest, counts and size,
/// every file's hash, and every path (no absolute, no `..`, no empty part).
/// Returns the decoded files with their home-relative paths.
pub fn verify(bundle: &SpawnBundle) -> Result<Vec<(PathBuf, Vec<u8>)>, String> {
    let manifest = &bundle.manifest;
    if bundle.files.len() > SPAWN_BUNDLE_MAX_FILES {
        return Err(format!(
            "the bundle holds {} files; the limit is {SPAWN_BUNDLE_MAX_FILES}",
            bundle.files.len()
        ));
    }
    let mut total: usize = 0;
    let mut out: Vec<(PathBuf, Vec<u8>)> = Vec::with_capacity(bundle.files.len());
    for file in &bundle.files {
        let relative = safe_relative(&file.path)?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(&file.bytes)
            .map_err(|error| format!("{} is not base64: {error}", file.path))?;
        if bytes.len() > SPAWN_FILE_MAX_BYTES {
            return Err(format!(
                "{} is {} KiB; the limit for one file is {} KiB",
                file.path,
                bytes.len() / 1024,
                SPAWN_FILE_MAX_BYTES / 1024
            ));
        }
        total += bytes.len();
        if sha256_hex(&bytes) != file.sha256 {
            return Err(format!("{} failed its hash", file.path));
        }
        out.push((relative, bytes));
    }
    if total > SPAWN_BUNDLE_MAX_BYTES {
        return Err(format!(
            "the bundle is {:.1} MiB; the limit is {} MiB",
            total as f64 / (1024.0 * 1024.0),
            SPAWN_BUNDLE_MAX_BYTES / (1024 * 1024)
        ));
    }
    if total as u64 != manifest.bytes
        || bundle.files.len() != manifest.files
        || digest_of(&bundle.files) != manifest.digest
    {
        return Err("the bundle manifest does not match its files".into());
    }
    Ok(out)
}

/// The note a mesh thread's brief carries: where it runs, that its home is a
/// copy, and what this machine does not have.
///
/// One note, appended by the target (which knows its own device, when the copy
/// was taken, and which MCP servers it lacks). The parent writes the same
/// shape without the target's facts, and the target replaces it with this one.
pub fn thread_note(device: &str, taken_at: &DateTime<Utc>, problems: &[String]) -> String {
    let mut note = format!(
        "This thread is running on `{device}`. Its home is a copy taken at spawn, at `{}`: what \
         you write there does not reach the bot's home on the machine that started it. Durable \
         findings belong in your final reply.",
        taken_at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
    );
    if !problems.is_empty() {
        note.push_str("\n\nWhat this machine does not have, so this run does not either:\n");
        for problem in problems {
            note.push_str(&format!("- {problem}\n"));
        }
    }
    note
}

/// `message` with its mesh-thread note replaced by `note`: the parent's note is
/// the same paragraph without the target's facts, so the target rewrites it
/// rather than stacking a second one.
pub fn with_thread_note(message: &str, note: &str) -> String {
    let base = strip_thread_note(message);
    format!("{}\n\n{note}\n", base.trim_end())
}

/// Cut the `This thread is running on …` paragraph a previous compose left at
/// the end of a brief, when it is the mesh note (and not some other sentence
/// the person wrote).
fn strip_thread_note(message: &str) -> &str {
    let marker = "This thread is running on `";
    let Some(start) = message.rfind(marker) else {
        return message;
    };
    if !message[start..].contains("home is a copy taken at spawn") {
        return message;
    }
    // The paragraph starts after the blank line before it.
    let prefix = message[..start].trim_end();
    prefix.strip_suffix("\n\n").unwrap_or(prefix)
}

fn add_file(files: &mut BTreeMap<String, Vec<u8>>, home: &Path, path: &Path) -> Result<(), String> {
    // Regular files only: a directory, a link or a device is not identity.
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    if !metadata.file_type().is_file() {
        return Ok(());
    }
    let relative = relative_to(home, path)?;
    let bytes = std::fs::read(path).map_err(|error| format!("{relative}: {error}"))?;
    files.insert(relative, bytes);
    Ok(())
}

/// `path` when it is a real directory (not a symlink, not a file): the guard
/// every allow-listed root passes before it is descended, because `read_dir`
/// would otherwise follow a link and read outside the home.
fn regular_dir(path: &Path) -> Option<PathBuf> {
    let metadata = std::fs::symlink_metadata(path).ok()?;
    metadata.is_dir().then(|| path.to_path_buf())
}

/// Every regular file under `dir` whose home-relative path passes `keep`,
/// keyed by its `/`-joined relative path. Links are skipped, so nothing can
/// reach outside the home through one.
fn collect_regular(
    files: &mut BTreeMap<String, Vec<u8>>,
    home: &Path,
    dir: &Path,
    keep: &mut dyn FnMut(&str) -> bool,
) -> Result<(), String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        if kind.is_dir() {
            collect_regular(files, home, &path, keep)?;
            continue;
        }
        if !kind.is_file() {
            continue;
        }
        let relative = relative_to(home, &path)?;
        if !keep(&relative) {
            continue;
        }
        let bytes = std::fs::read(&path).map_err(|error| format!("{relative}: {error}"))?;
        files.insert(relative, bytes);
    }
    Ok(())
}

fn relative_to(home: &Path, path: &Path) -> Result<String, String> {
    let relative = path
        .strip_prefix(home)
        .map_err(|_| format!("{} is outside the home", path.display()))?;
    let parts: Vec<String> = relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.is_empty() {
        return Err(format!("{} has no home-relative path", path.display()));
    }
    Ok(parts.join("/"))
}

/// A home-relative path with no escape: no absolute, no `..`, no empty part.
fn safe_relative(path: &str) -> Result<PathBuf, String> {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        return Err(format!("{path} is absolute"));
    }
    let mut safe = PathBuf::new();
    for part in candidate.components() {
        match part {
            std::path::Component::Normal(part) => safe.push(part),
            _ => return Err(format!("{path} leaves the thread home")),
        }
    }
    if safe.as_os_str().is_empty() {
        return Err("a bundle file has an empty path".into());
    }
    Ok(safe)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

/// The digest over sorted `(path, hash)` pairs: it catches a reordered or
/// replaced file list even when every individual hash still checks out.
fn digest_of(files: &[BundleFile]) -> String {
    let mut hasher = Sha256::new();
    let mut sorted: Vec<&BundleFile> = files.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    for file in sorted {
        hasher.update(file.path.as_bytes());
        hasher.update([0]);
        hasher.update(file.sha256.as_bytes());
        hasher.update([0]);
    }
    format!("{:x}", hasher.finalize())
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use zeron_proto::{BotBinding, HarnessId};

    fn bot(skills: &[&str]) -> Bot {
        Bot {
            id: "ada".into(),
            name: "Ada".into(),
            device_id: "dev".into(),
            home: None,
            backend: BotBinding {
                harness: HarnessId::Mock,
                model: None,
                reasoning: None,
            },
            conversation_chat_id: None,
            projects: Vec::new(),
            skills: skills.iter().map(|id| (*id).to_string()).collect(),
            mcp_servers: Vec::new(),
            thread_limits: Default::default(),
            threads: Default::default(),
            decision_model: None,
            title_model: None,
            send_mode: None,
            tool_profile: Default::default(),
            development_workflow: true,
            created_at: Utc::now(),
            updated_at: None,
            archived_at: None,
        }
    }

    fn skill(library: &SkillLibrary, id: &str, body: &str) {
        let dir = library.dir(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(SKILL_FILE),
            format!("---\nname: {id}\ndescription: {id}\n---\n\n{body}\n"),
        )
        .unwrap();
    }

    #[test]
    fn only_the_allow_list_travels() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("bots").join("ada");
        std::fs::create_dir_all(home.join("memory")).unwrap();
        std::fs::create_dir_all(home.join("workflows")).unwrap();
        std::fs::create_dir_all(home.join(".agents/skills/mine")).unwrap();
        std::fs::create_dir_all(home.join("notes")).unwrap();
        std::fs::write(home.join("BOTS.md"), "be careful").unwrap();
        std::fs::write(home.join("MEMORY.md"), "the index").unwrap();
        std::fs::write(home.join("memory/parser.md"), "parser notes").unwrap();
        std::fs::write(home.join("memory/parser.txt"), "not markdown").unwrap();
        std::fs::write(home.join("workflows/development.yaml"), "id: development").unwrap();
        std::fs::write(home.join("workflows/notes.txt"), "not a workflow").unwrap();
        std::fs::write(home.join(".agents/skills/mine/SKILL.md"), "private").unwrap();
        std::fs::write(home.join(".env"), "SECRET=1").unwrap();
        std::fs::write(home.join("notes/large.bin"), vec![7u8; 600 * 1024]).unwrap();

        let library = SkillLibrary::new(dir.path());
        skill(&library, "review", "shared words");
        let bundle = compose(&bot(&["review"]), &home, &library).expect("the bundle");
        let paths: Vec<&str> = bundle.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"BOTS.md"));
        assert!(paths.contains(&"MEMORY.md"));
        assert!(paths.contains(&"memory/parser.md"));
        assert!(paths.contains(&"workflows/development.yaml"));
        assert!(paths.contains(&".agents/skills/mine/SKILL.md"));
        assert!(
            paths.contains(&".agents/skills/review/SKILL.md"),
            "an attached shared skill travels by content: {paths:?}"
        );
        assert!(!paths.contains(&".env"), "a secret stays behind");
        assert!(!paths.iter().any(|p| p.contains("large.bin")));
        assert!(!paths.contains(&"memory/parser.txt"));
        assert!(!paths.contains(&"workflows/notes.txt"));

        // And the copy verifies and lands byte for byte.
        let copy = dir.path().join("copy");
        apply(&copy, &bundle).expect("apply");
        assert_eq!(
            std::fs::read_to_string(copy.join("memory/parser.md")).unwrap(),
            "parser notes"
        );
        assert!(copy.join(".agents/skills/review/SKILL.md").is_file());
        assert!(!copy.join(".env").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_directory_root_is_not_descended() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("bots").join("ada");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("BOTS.md"), "be careful").unwrap();
        // Three allow-listed roots, each a link to a folder outside the home.
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(outside.join("skills").join("mine")).unwrap();
        std::fs::write(outside.join("secret.md"), "not the bot's").unwrap();
        std::fs::write(outside.join("workflow.yaml"), "id: outside").unwrap();
        std::fs::write(outside.join("skills").join("mine").join("SKILL.md"), "outside").unwrap();
        for (link, target) in [
            ("memory", &outside),
            (".agents", &outside),
            ("workflows", &outside),
        ] {
            if link == ".agents" {
                std::fs::create_dir_all(home.join(".agents")).unwrap();
                std::os::unix::fs::symlink(outside.join("skills"), home.join(".agents/skills"))
                    .unwrap();
                continue;
            }
            std::os::unix::fs::symlink(target, home.join(link)).unwrap();
        }

        let library = SkillLibrary::new(dir.path());
        let bundle = compose(&bot(&[]), &home, &library).expect("the bundle");
        let paths: Vec<&str> = bundle.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, vec!["BOTS.md"], "only the home's own file travels: {paths:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_home_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("elsewhere");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("BOTS.md"), "not this bot's").unwrap();
        let home = dir.path().join("bots").join("ada");
        std::fs::create_dir_all(home.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&outside, &home).unwrap();

        let library = SkillLibrary::new(dir.path());
        let error = compose(&bot(&[]), &home, &library)
            .expect_err("a symlinked home is not bundled silently");
        assert!(
            error.contains("symlink") && error.contains(&home.to_string_lossy().into_owned()),
            "the refusal names the home and why: {error}"
        );
    }

    #[test]
    fn too_many_files_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("bots").join("ada");
        std::fs::create_dir_all(home.join("memory")).unwrap();
        std::fs::write(home.join("BOTS.md"), "be careful").unwrap();
        for index in 0..SPAWN_BUNDLE_MAX_FILES {
            std::fs::write(
                home.join("memory").join(format!("topic-{index}.md")),
                format!("topic {index}"),
            )
            .unwrap();
        }
        let library = SkillLibrary::new(dir.path());
        // BOTS.md + the topics is one over the count limit.
        let error = compose(&bot(&[]), &home, &library).expect_err("over the file count");
        assert!(
            error.contains(&format!(
                "the limit is {SPAWN_BUNDLE_MAX_FILES}"
            )),
            "{error}"
        );
    }

    #[test]
    fn a_tampered_payload_is_refused_and_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("bots").join("ada");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("BOTS.md"), "be careful").unwrap();
        let library = SkillLibrary::new(dir.path());
        let mut bundle = compose(&bot(&[]), &home, &library).unwrap();
        bundle.files[0].bytes =
            base64::engine::general_purpose::STANDARD.encode("tampered".as_bytes());
        let copy = dir.path().join("copy");
        let error = apply(&copy, &bundle).expect_err("a bad hash is refused");
        assert!(error.contains("failed its hash"), "{error}");
        assert!(!copy.join("BOTS.md").exists());
    }

    #[test]
    fn a_note_is_replaced_not_stacked() {
        let at = Utc::now();
        let first = thread_note("device-b", &at, &[]);
        let message = format!("the brief\n\n{first}");
        let second = with_thread_note(
            &message,
            &thread_note(
                "device-b",
                &at,
                &["the MCP server `linear` is not here".into()],
            ),
        );
        assert_eq!(second.matches("home is a copy taken at spawn").count(), 1);
        assert!(second.contains("linear"));
    }
}
