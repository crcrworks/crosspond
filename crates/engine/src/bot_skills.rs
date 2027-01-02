//! The shared skill library, and a bot's attachment to it (ADR 0023).
//!
//! A skill is a folder with a `SKILL.md` — the cross-agent convention every
//! harness already reads. A bot's **private** skills live in its own home
//! (`<home>/.agents/skills/<name>`), which is the folder its turns run in, and
//! nothing here touches them.
//!
//! Sharing is definition and activation kept apart:
//!
//! - **Definition**: one copy in this device's library, `{data}/skills/<id>/`.
//!   It is a plain folder of files, like a bot's home — a person or a bot adds
//!   one with ordinary file tools, and the engine only reads it.
//! - **Activation**: the bot row's `skills` list ([`Bot::skills`]), by library
//!   id. [`sync`] makes the attached ones visible where the bot's turns look:
//!   one link per id, `<home>/.agents/skills/<id>` → the library folder. A
//!   skill the bot has privately under the same name is left alone (the
//!   private one is more specific, and it is the person's file).
//!
//! A link is removed only when it is ours — a symlink (or, on Windows, an NTFS
//! junction fallback) that resolves inside the library — so a folder someone
//! put there by hand is never deleted by a later run. Syncing is idempotent
//! and cheap (a directory read and a stat per entry), so run assembly does it
//! before every bot turn: attaching a skill takes effect on the next turn, with
//! no restart and no second store.

use std::path::{Path, PathBuf};

use zeron_proto::{SharedSkill, valid_shared_skill_id};

use crate::EngineError;
use crate::bots::BotStore;

/// The cross-agent skills folder under a bot's home ([`crate::settings_bot`]'s,
/// which is the same convention).
pub const SKILLS_DIR: &str = ".agents/skills";
/// The file a skill folder must hold.
pub const SKILL_FILE: &str = "SKILL.md";

/// This device's shared skill library: `{data}/skills`.
#[derive(Clone, Debug)]
pub struct SkillLibrary {
    root: PathBuf,
}

impl SkillLibrary {
    /// The library of the profile at `data_dir` (device-local, like the bot
    /// homes: a skill is a folder on the machine that reads it).
    pub fn new(data_dir: &Path) -> Self {
        Self {
            root: data_dir.join("skills"),
        }
    }

    /// The library beside a bot store: both live in the profile's data dir
    /// (`{data_dir}/bots`, `{data_dir}/skills`).
    pub fn beside(store: &BotStore) -> Self {
        let root = store.root();
        Self {
            root: root.parent().unwrap_or(root).join("skills"),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The folder of one library entry (whether or not it exists).
    pub fn dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    /// One entry, when the library holds it (a folder with a `SKILL.md`).
    pub fn get(&self, id: &str) -> Option<SharedSkill> {
        if !valid_shared_skill_id(id) {
            return None;
        }
        let path = self.dir(id).join(SKILL_FILE);
        let body = std::fs::read_to_string(&path).ok()?;
        Some(entry(id, &path, &body))
    }

    /// Every entry, by id. A folder without a readable `SKILL.md` is not a
    /// skill and is skipped (the engine did not make the library, so it does
    /// not police it).
    pub fn list(&self) -> Vec<SharedSkill> {
        let Ok(children) = std::fs::read_dir(&self.root) else {
            return Vec::new();
        };
        let mut entries: Vec<SharedSkill> = children
            .filter_map(Result::ok)
            .filter(|child| child.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter_map(|child| {
                let id = child.file_name().to_str()?.to_owned();
                self.get(&id)
            })
            .collect();
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        entries
    }
}

/// One library entry from the text of its `SKILL.md`.
fn entry(id: &str, path: &Path, body: &str) -> SharedSkill {
    let (name, description) = frontmatter(body);
    SharedSkill {
        id: id.to_owned(),
        name: name
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| id.to_owned()),
        description,
        path: path.to_string_lossy().into_owned(),
    }
}

/// `name` and `description` from a `SKILL.md` YAML frontmatter block, including
/// folded (`>`) and literal (`|`) multi-line values. An entry with no
/// frontmatter is still a skill folder; its name is its id.
fn frontmatter(text: &str) -> (Option<String>, String) {
    let Some(body) = text.trim_start().strip_prefix("---") else {
        return (None, String::new());
    };
    let Some(end) = body.find("\n---") else {
        return (None, String::new());
    };
    let lines: Vec<&str> = body[..end].lines().collect();
    let field = |key: &str| -> Option<String> {
        let index = lines.iter().position(|line| {
            line.strip_prefix(key)
                .is_some_and(|rest| rest.starts_with(':'))
        })?;
        let value = lines[index][key.len() + 1..].trim();
        let value = if matches!(value, "" | ">" | "|" | ">-" | "|-") {
            lines[index + 1..]
                .iter()
                .take_while(|line| line.starts_with(' ') || line.starts_with('\t'))
                .map(|line| line.trim())
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            value.trim_matches(|c| c == '"' || c == '\'').to_owned()
        };
        Some(value)
    };
    (field("name"), field("description").unwrap_or_default())
}

/// What [`sync`] did, so a caller can say it rather than guess: the attached
/// ids now linked, the ones the library does not hold, and the ones a private
/// skill of the same name shadows.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncOutcome {
    pub linked: Vec<String>,
    pub missing: Vec<String>,
    pub shadowed: Vec<String>,
}

impl SyncOutcome {
    /// Whether every attached skill is in place.
    pub fn is_complete(&self) -> bool {
        self.missing.is_empty() && self.shadowed.is_empty()
    }
}

/// Make a bot's attached shared skills visible where its turns look, and take
/// away the ones it is no longer attached to.
///
/// Only links that resolve inside the library are removed: a skill folder the
/// person (or the bot, or the engine's own seeding) put in the home stays
/// exactly as it is. Nothing here reads or writes a skill's text.
///
/// The home's `BOTS.md` / `MEMORY.md` are not seeded here (issue 80). Syncing
/// runs before every bot turn, and `BotStore::ensure_home` would write a fresh
/// template into a file the person deleted — which `BotStore::read_file`'s
/// contract says means "no extra instructions", not "make one again". This
/// creates only the skills folder it needs; a home with no `BOTS.md` stays one.
pub fn sync(
    store: &BotStore,
    library: &SkillLibrary,
    bot: &zeron_proto::Bot,
) -> Result<SyncOutcome, EngineError> {
    let root = store.home(&bot.id).join(SKILLS_DIR);
    std::fs::create_dir_all(&root)?;
    let library_root = std::fs::canonicalize(library.root()).ok();
    let mut outcome = SyncOutcome::default();

    // Ours and no longer attached (or no longer in the library): taken away.
    for (name, path) in entries(&root) {
        if !is_library_link(&path, library_root.as_deref()) {
            continue;
        }
        let attached = bot.uses_skill(&name);
        let present = valid_shared_skill_id(&name) && library.get(&name).is_some();
        if !attached || !present {
            if unlink(&path).is_ok() {
                tracing::info!(bot = %bot.id, skill = %name, "skill: detached");
            }
        }
    }

    for id in &bot.skills {
        if !valid_shared_skill_id(id) || library.get(id).is_none() {
            outcome.missing.push(id.clone());
            continue;
        }
        let path = root.join(id);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if is_link(&meta) => {
                if is_library_link(&path, library_root.as_deref()) {
                    outcome.linked.push(id.clone());
                } else {
                    // A link someone else made at that name: not ours to move.
                    outcome.shadowed.push(id.clone());
                }
            }
            Ok(_) => outcome.shadowed.push(id.clone()),
            Err(_) => {
                if let Err(error) = link(library.dir(id), &path) {
                    tracing::warn!(bot = %bot.id, skill = %id, %error, "skill: could not link the shared skill");
                    outcome.missing.push(id.clone());
                } else {
                    tracing::info!(bot = %bot.id, skill = %id, "skill: attached");
                    outcome.linked.push(id.clone());
                }
            }
        }
    }
    Ok(outcome)
}

/// The skill names a bot has privately in its home: every entry of its skills
/// folder that is not a link into the shared library — the settings bot's
/// bundled skills, and anything the person or the bot wrote there.
pub fn private_skills(store: &BotStore, bot_id: &str, library: &SkillLibrary) -> Vec<String> {
    let root = store.home(bot_id).join(SKILLS_DIR);
    let library_root = std::fs::canonicalize(library.root()).ok();
    let mut names: Vec<String> = entries(&root)
        .into_iter()
        .filter(|(_, path)| !is_library_link(path, library_root.as_deref()))
        .map(|(name, _)| name)
        .collect();
    names.sort();
    names
}

/// What a run of `bot` sees in a home it did not create: the mesh thread's
/// bounded copy (ADR 0084 §5). The bundle already materialized the private
/// skills and the attached shared definitions, so this only reports them — a
/// sync from this device's library would be a second identity.
pub fn outcome_in_home(home: &Path, bot: &zeron_proto::Bot) -> SyncOutcome {
    let root = home.join(SKILLS_DIR);
    let mut outcome = SyncOutcome::default();
    for id in &bot.skills {
        if root.join(id).join(SKILL_FILE).is_file() {
            outcome.linked.push(id.clone());
        } else {
            outcome.missing.push(id.clone());
        }
    }
    outcome
}

/// Every `(name, path)` in a skills folder, sorted by name.
fn entries(root: &Path) -> Vec<(String, PathBuf)> {
    let Ok(children) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<(String, PathBuf)> = children
        .filter_map(Result::ok)
        .filter_map(|child| {
            let name = child.file_name().to_str()?.to_owned();
            Some((name, child.path()))
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

/// Whether `path` is a link this engine made: a symlink or Windows junction
/// whose target resolves inside the library. A folder (or a link elsewhere)
/// is the person's.
fn is_library_link(path: &Path, library_root: Option<&Path>) -> bool {
    let Some(library_root) = library_root else {
        return false;
    };
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if !is_link(&meta) {
        return false;
    }
    let Ok(target) = std::fs::read_link(path) else {
        return false;
    };
    let target = if target.is_absolute() {
        target
    } else {
        path.parent().map(|dir| dir.join(&target)).unwrap_or(target)
    };
    std::fs::canonicalize(target).is_ok_and(|target| target.starts_with(library_root))
}

/// Whether a directory entry is a link we may manage: a symlink, or on
/// Windows any reparse point (which covers an NTFS junction, whether or not
/// Rust's `FileType::is_symlink` classifies its mount-point tag as one).
fn is_link(meta: &std::fs::Metadata) -> bool {
    if meta.is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(unix)]
fn link(target: PathBuf, path: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, path)
}

#[cfg(windows)]
fn link(target: PathBuf, path: &Path) -> std::io::Result<()> {
    link_with(&target, path, |target, path| {
        std::os::windows::fs::symlink_dir(target, path)
    })
}

/// Link `path` to `target` with `symlink`, falling back to an NTFS junction
/// when symlinking is unavailable (a stock Windows profile without Developer
/// Mode or elevation refuses directory symlinks with `ERROR_PRIVILEGE_NOT_HELD`).
#[cfg(windows)]
fn link_with(
    target: &Path,
    path: &Path,
    symlink: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    match symlink(target, path) {
        Ok(()) => Ok(()),
        Err(symlink_error) => match junction(target, path) {
            Ok(()) => Ok(()),
            Err(junction_error) => {
                if symlink_error.raw_os_error()
                    == Some(windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD as i32)
                {
                    Err(junction_error)
                } else {
                    Err(symlink_error)
                }
            }
        },
    }
}

/// Create an NTFS directory junction at `link` pointing to the directory
/// `target`. A junction is a mount-point reparse point, which the owner of the
/// new directory can set without the symlink privilege; the buffer layout and
/// DeviceIoControl call match Rust std's `junction_point`.
#[cfg(windows)]
fn junction(target: &Path, link: &Path) -> std::io::Result<()> {
    use std::mem::{MaybeUninit, offset_of};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_POSIX_SEMANTICS,
        MAXIMUM_REPARSE_DATA_BUFFER_SIZE,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::SystemServices::IO_REPARSE_TAG_MOUNT_POINT;

    let original: Vec<u16> = target.as_os_str().encode_wide().collect();
    let verbatim_drive = [b'\\', b'\\', b'?', b'\\'].map(u16::from);
    let nt_prefix = [b'\\', b'?', b'?', b'\\'].map(u16::from);
    let nt_path: Vec<u16> =
        if original.starts_with(&verbatim_drive) || original.starts_with(&nt_prefix) {
            // Already verbatim: turn `\\?\` / `\??\` into `\??\`.
            r"\??\"
                .encode_utf16()
                .chain(original[4..].iter().copied())
                .collect()
        } else {
            let absolute = std::path::absolute(target)?;
            let wide: Vec<u16> = absolute.as_os_str().encode_wide().collect();
            if wide.len() >= 3 && wide[1] == b':' as u16 && wide[2] == b'\\' as u16 {
                r"\??\".encode_utf16().chain(wide.iter().copied()).collect()
            } else if wide.starts_with(&[b'\\' as u16, b'\\' as u16, b'.' as u16, b'\\' as u16]) {
                r"\??\"
                    .encode_utf16()
                    .chain(wide[4..].iter().copied())
                    .collect()
            } else if wide.starts_with(&[b'\\' as u16, b'\\' as u16]) {
                r"\??\UNC\"
                    .encode_utf16()
                    .chain(wide[2..].iter().copied())
                    .collect()
            } else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "junction target must be an absolute path",
                ));
            }
        };

    #[repr(C)]
    struct MountPointBuffer {
        reparse_tag: u32,
        reparse_data_length: u16,
        reserved: u16,
        substitute_name_offset: u16,
        substitute_name_length: u16,
        print_name_offset: u16,
        print_name_length: u16,
        // The constant is the buffer size in bytes; this holds u16 units.
        path_buffer: [MaybeUninit<u16>; MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize / 2],
    }

    let mut buffer = MountPointBuffer {
        reparse_tag: IO_REPARSE_TAG_MOUNT_POINT,
        reparse_data_length: 0,
        reserved: 0,
        substitute_name_offset: 0,
        substitute_name_length: (nt_path.len() * 2) as u16,
        print_name_offset: ((nt_path.len() + 1) * 2) as u16,
        print_name_length: 0,
        path_buffer: [MaybeUninit::uninit(); MAXIMUM_REPARSE_DATA_BUFFER_SIZE as usize / 2],
    };
    let Some(path_buffer) = buffer.path_buffer.get_mut(..nt_path.len() + 2) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "junction target path is too long",
        ));
    };
    let (name, terminators) = path_buffer.split_at_mut(nt_path.len());
    for (slot, unit) in name.iter_mut().zip(nt_path.iter().copied()) {
        slot.write(unit);
    }
    for slot in terminators {
        slot.write(0);
    }
    let total_len = offset_of!(MountPointBuffer, path_buffer) + (nt_path.len() + 2) * 2;
    buffer.reparse_data_length =
        (total_len - offset_of!(MountPointBuffer, substitute_name_offset)) as u16;

    let mut options = std::fs::OpenOptions::new();
    options.create_new(true);
    options.write(true);
    options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_POSIX_SEMANTICS);
    options.attributes(FILE_ATTRIBUTE_DIRECTORY);
    let directory = options.open(link)?;
    let mut returned = 0u32;
    let result = unsafe {
        DeviceIoControl(
            directory.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            (&raw const buffer).cast(),
            total_len as u32,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if result == 0 {
        let error = std::io::Error::last_os_error();
        drop(directory);
        // Do not leave the empty directory we made behind as a stray.
        let _ = std::fs::remove_dir(link);
        return Err(error);
    }
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn link(_target: PathBuf, _path: &Path) -> std::io::Result<()> {
    // The activation is a link, not a copy: a copy would drift from the
    // definition the library holds, and the next sync would not be able to
    // tell it from a private skill.
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "shared skills are linked, and linking needs symlinks on this platform",
    ))
}

/// Take a library link away: a plain unlink on unix; a directory removal on
/// Windows, where a link to a folder is itself a directory entry and
/// `remove_file` refuses it.
#[cfg(unix)]
fn unlink(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

#[cfg(windows)]
fn unlink(path: &Path) -> std::io::Result<()> {
    std::fs::remove_dir(path)
}

#[cfg(not(any(unix, windows)))]
fn unlink(path: &Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;

    fn bot(id: &str, skills: &[&str]) -> zeron_proto::Bot {
        zeron_proto::Bot {
            id: id.to_owned(),
            name: id.to_owned(),
            device_id: "dev".into(),
            home: None,
            backend: zeron_proto::BotBinding {
                harness: zeron_proto::HarnessId::Mock,
                model: None,
                reasoning: None,
            },
            conversation_chat_id: None,
            projects: Vec::new(),
            skills: skills.iter().map(|id| (*id).to_owned()).collect(),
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

    fn write_skill(library: &SkillLibrary, id: &str, description: &str) {
        let dir = library.dir(id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(SKILL_FILE),
            format!("---\nname: {id}\ndescription: {description}\n---\n\nBody.\n"),
        )
        .unwrap();
    }

    #[test]
    fn the_library_reads_what_its_folders_declare() {
        let dir = tempfile::tempdir().unwrap();
        let library = SkillLibrary::new(dir.path());
        write_skill(&library, "review", "Read a diff like a reviewer.");
        // Not skills: a stray file, and a folder with no SKILL.md.
        std::fs::write(library.root().join("README.md"), "notes").unwrap();
        std::fs::create_dir_all(library.root().join("empty")).unwrap();

        let listed = library.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, "review");
        assert_eq!(listed[0].name, "review");
        assert_eq!(listed[0].description, "Read a diff like a reviewer.");
        assert!(Path::new(&listed[0].path).ends_with("review/SKILL.md"));
        assert!(library.get("../escape").is_none(), "an id cannot climb out");
    }

    #[test]
    fn a_bot_sees_only_the_shared_skills_it_is_attached_to() {
        let dir = tempfile::tempdir().unwrap();
        let library = SkillLibrary::new(dir.path());
        let store = BotStore::new(dir.path());
        write_skill(&library, "review", "Review a diff.");
        write_skill(&library, "site-copy", "Write the site's words.");

        let one = bot("one", &["review"]);
        let two = bot("two", &["site-copy"]);
        let outcome = sync(&store, &library, &one).unwrap();
        assert_eq!(outcome.linked, vec!["review".to_string()]);
        sync(&store, &library, &two).unwrap();

        let one_dir = store.home("one").join(SKILLS_DIR);
        let two_dir = store.home("two").join(SKILLS_DIR);
        assert!(one_dir.join("review").join(SKILL_FILE).exists());
        assert!(!one_dir.join("site-copy").exists());
        assert!(two_dir.join("site-copy").join(SKILL_FILE).exists());
        assert!(!two_dir.join("review").exists());

        // Detaching takes the link away; syncing twice changes nothing.
        let detached = bot("one", &[]);
        sync(&store, &library, &detached).unwrap();
        assert!(!one_dir.join("review").exists());
        sync(&store, &library, &detached).unwrap();
        assert!(
            two_dir.join("site-copy").exists(),
            "another bot keeps its own"
        );
    }

    #[test]
    fn a_private_skill_of_the_same_name_is_the_persons() {
        let dir = tempfile::tempdir().unwrap();
        let library = SkillLibrary::new(dir.path());
        let store = BotStore::new(dir.path());
        write_skill(&library, "review", "The shared one.");
        let home_skill = store.home("one").join(SKILLS_DIR).join("review");
        std::fs::create_dir_all(&home_skill).unwrap();
        std::fs::write(home_skill.join(SKILL_FILE), "the bot's own").unwrap();
        // And a folder in the home that is nobody's link, under another name.
        let private = store.home("one").join(SKILLS_DIR).join("mine");
        std::fs::create_dir_all(&private).unwrap();
        std::fs::write(private.join(SKILL_FILE), "private").unwrap();

        let outcome = sync(&store, &library, &bot("one", &["review"])).unwrap();
        assert_eq!(outcome.shadowed, vec!["review".to_string()]);
        assert_eq!(
            std::fs::read_to_string(home_skill.join(SKILL_FILE)).unwrap(),
            "the bot's own"
        );
        assert_eq!(
            private_skills(&store, "one", &library),
            vec!["mine", "review"]
        );

        // Detaching does not delete either of them.
        sync(&store, &library, &bot("one", &[])).unwrap();
        assert!(home_skill.join(SKILL_FILE).exists());
        assert!(private.join(SKILL_FILE).exists());
    }

    #[test]
    fn a_sync_does_not_reseed_a_deleted_instructions_file() {
        let dir = tempfile::tempdir().unwrap();
        let library = SkillLibrary::new(dir.path());
        let store = BotStore::new(dir.path());
        write_skill(&library, "review", "Review a diff.");
        let one = bot("one", &["review"]);
        let home = store.ensure_home(&one.id).unwrap();
        // The person deletes BOTS.md: from then on the bot has no extra
        // instructions, and nothing may write the template back.
        std::fs::remove_file(home.join(crate::bots::INSTRUCTIONS_FILE)).unwrap();

        let outcome = sync(&store, &library, &one).unwrap();
        assert_eq!(outcome.linked, vec!["review".to_string()]);
        assert!(
            !home.join(crate::bots::INSTRUCTIONS_FILE).exists(),
            "sync must not resurrect a deleted BOTS.md"
        );
        let prompt = store.prompt(&one, true).unwrap();
        assert!(!prompt.contains("## Your instructions"));
        assert!(!prompt.contains("Replace this text with what the bot should do."));

        // A bot whose home never existed gets the skills folder and nothing
        // else: no home file is invented by a sync either.
        let two = bot("two", &["review"]);
        sync(&store, &library, &two).unwrap();
        let two_home = store.home(&two.id);
        assert!(two_home.join(SKILLS_DIR).join("review").exists());
        assert!(!two_home.join(crate::bots::INSTRUCTIONS_FILE).exists());
        assert!(!two_home.join(crate::bots::MEMORY_FILE).exists());
        let prompt = store.prompt(&two, true).unwrap();
        assert!(!prompt.contains("## Your instructions"));
        assert!(!prompt.contains("## Your memory"));
    }

    #[test]
    fn an_attached_skill_missing_here_is_reported_not_invented() {
        let dir = tempfile::tempdir().unwrap();
        let library = SkillLibrary::new(dir.path());
        let store = BotStore::new(dir.path());
        let outcome = sync(&store, &library, &bot("one", &["nowhere"])).unwrap();
        assert_eq!(outcome.missing, vec!["nowhere".to_string()]);
        assert!(!outcome.is_complete());
        assert!(!store.home("one").join(SKILLS_DIR).join("nowhere").exists());
    }

    #[test]
    fn a_link_someone_else_made_is_not_moved_by_a_sync() {
        let dir = tempfile::tempdir().unwrap();
        let library = SkillLibrary::new(dir.path());
        let store = BotStore::new(dir.path());
        write_skill(&library, "review", "Shared.");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let path = store.home("one").join(SKILLS_DIR).join("review");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        link(elsewhere, &path).unwrap();

        let outcome = sync(&store, &library, &bot("one", &["review"])).unwrap();
        assert_eq!(outcome.shadowed, vec!["review".to_string()]);
        assert!(is_link(&std::fs::symlink_metadata(&path).unwrap()));
    }

    #[cfg(windows)]
    #[test]
    fn a_windows_link_falls_back_to_a_junction_without_symlink_privilege() {
        let dir = tempfile::tempdir().unwrap();
        let library = SkillLibrary::new(dir.path());
        let store = BotStore::new(dir.path());
        write_skill(&library, "review", "Shared.");
        let path = store.home("one").join(SKILLS_DIR).join("review");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();

        // Stock Windows refuses symlink_dir with ERROR_PRIVILEGE_NOT_HELD;
        // the fallback must still activate the skill as a junction.
        link_with(&library.dir("review"), &path, |_, _| {
            Err(std::io::Error::from_raw_os_error(
                windows_sys::Win32::Foundation::ERROR_PRIVILEGE_NOT_HELD as i32,
            ))
        })
        .unwrap();

        assert!(path.join(SKILL_FILE).is_file());
        let meta = std::fs::symlink_metadata(&path).unwrap();
        assert!(is_link(&meta));
        let library_root = std::fs::canonicalize(library.root()).unwrap();
        assert!(is_library_link(&path, Some(&library_root)));
        assert!(private_skills(&store, "one", &library).is_empty());

        let outcome = sync(&store, &library, &bot("one", &["review"])).unwrap();
        assert_eq!(outcome.linked, vec!["review".to_string()]);
        assert!(outcome.is_complete());
        // A re-sync accepts the junction as ours and leaves it in place.
        let again = sync(&store, &library, &bot("one", &["review"])).unwrap();
        assert_eq!(again.linked, vec!["review".to_string()]);
        assert!(path.join(SKILL_FILE).is_file());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_into_the_library_is_detected_and_removed_without_touching_the_library() {
        let dir = tempfile::tempdir().unwrap();
        let library = SkillLibrary::new(dir.path());
        let store = BotStore::new(dir.path());
        write_skill(&library, "review", "Shared.");
        let path = store.home("one").join(SKILLS_DIR).join("review");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        junction(&library.dir("review"), &path).unwrap();

        assert!(path.join(SKILL_FILE).is_file());
        let library_root = std::fs::canonicalize(library.root()).unwrap();
        assert!(is_library_link(&path, Some(&library_root)));
        assert!(private_skills(&store, "one", &library).is_empty());
        assert_eq!(
            sync(&store, &library, &bot("one", &["review"]))
                .unwrap()
                .linked,
            vec!["review".to_string()]
        );

        // Detaching removes the junction, never the library definition.
        sync(&store, &library, &bot("one", &[])).unwrap();
        assert!(!path.exists());
        assert!(library.dir("review").join(SKILL_FILE).is_file());

        // Re-attaching makes it again, and deleting the library entry takes
        // the link away on the next sync.
        junction(&library.dir("review"), &path).unwrap();
        sync(&store, &library, &bot("one", &["review"])).unwrap();
        std::fs::remove_dir_all(library.dir("review")).unwrap();
        let outcome = sync(&store, &library, &bot("one", &["review"])).unwrap();
        assert_eq!(outcome.missing, vec!["review".to_string()]);
        assert!(!path.exists());
    }

    #[cfg(windows)]
    #[test]
    fn a_foreign_junction_is_not_moved_by_a_sync() {
        let dir = tempfile::tempdir().unwrap();
        let library = SkillLibrary::new(dir.path());
        let store = BotStore::new(dir.path());
        write_skill(&library, "review", "Shared.");
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let path = store.home("one").join(SKILLS_DIR).join("review");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        junction(&elsewhere, &path).unwrap();

        let outcome = sync(&store, &library, &bot("one", &["review"])).unwrap();
        assert_eq!(outcome.shadowed, vec!["review".to_string()]);
        assert!(is_link(&std::fs::symlink_metadata(&path).unwrap()));
        assert_eq!(private_skills(&store, "one", &library), vec!["review"]);
        sync(&store, &library, &bot("one", &[])).unwrap();
        assert!(path.exists(), "a foreign junction is left alone");
    }
}
