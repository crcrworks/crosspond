//! Mise-managed agent CLIs.
//!
//! Mise installs tools under its data root and selects the active version
//! through a `latest` (or requested) symlink. A globally configured floating
//! tool can be updated in place with `mise upgrade <tool> --no-prune`; exact
//! pins and project-local configs belong to the person (or project) that set
//! them, so those stay manual.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::ownership;

const MISE_ENV: &[(&str, &str)] = &[
    ("MISE_YES", "1"),
    ("MISE_QUIET", "1"),
    ("MISE_NO_ENV_HINTS", "1"),
    ("MISE_COLOR", "0"),
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MisePlan {
    pub program: PathBuf,
    pub root: PathBuf,
    pub tool: String,
    pub launcher: PathBuf,
    pub install_path: PathBuf,
    pub source: PathBuf,
    pub requested: String,
}

impl MisePlan {
    /// The owner key serializes updates that share a mise data root. Two tools
    /// installed in the same root share mise's version store (and shims), so
    /// they must not upgrade concurrently.
    pub(super) fn owner_key(&self) -> String {
        format!("mise:{}", root_key(&self.root))
    }

    pub(super) fn root_key(&self) -> String {
        root_key(&self.root)
    }

    /// Never `--bump`: a floating/range request moves within its request via
    /// a plain upgrade. Changing a pin is a manual config edit.
    pub(super) fn upgrade_args(&self) -> Vec<String> {
        vec![
            "upgrade".to_string(),
            self.tool.clone(),
            "--no-prune".to_string(),
        ]
    }

    pub(super) fn command_env(&self) -> Vec<(String, String)> {
        mise_env(&self.root)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MiseTool {
    key: String,
    version: String,
    requested_version: Option<String>,
    install_path: PathBuf,
    source_path: Option<PathBuf>,
    installed: bool,
    active: bool,
}

/// Resolve a mise-managed executable to the mise plan that can upgrade it.
/// Every reason this returns is a user-facing manual instruction: the caller
/// keeps the install manual and shows the reason instead of trying an update.
pub(super) async fn plan(executable: &Path) -> Result<MisePlan, String> {
    let canonical = std::fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    let root_hint = data_root_from_path(executable)
        .or_else(|| data_root_from_path(&canonical))
        .or_else(|| env_path("MISE_DATA_DIR"));
    let program = resolve_program(executable, root_hint.as_deref()).ok_or_else(|| {
        format!(
            "mise manages {}, but its `mise` executable was not found in PATH, the login-shell PATH or mise's common install locations; update it manually with `mise upgrade`",
            executable.display()
        )
    })?;

    let lookup_root = root_hint.clone().unwrap_or_else(default_data_root);
    let output = run_mise(&program, &lookup_root, &["ls", "--json"])
        .await
        .map_err(|error| {
            format!(
                "mise manages {}, but `mise ls --json` failed: {error}; update it manually with `mise upgrade`",
                executable.display()
            )
        })?;
    let tools = parse_mise_list(&output).map_err(|error| {
        format!(
            "mise manages {}, but its `mise ls --json` output could not be read: {error}; update it manually with `mise upgrade`",
            executable.display()
        )
    })?;
    let tool = select_tool(&tools, executable, &canonical).ok_or_else(|| {
        format!(
            "mise manages {}, but `mise ls --json` did not identify a configured tool for it; update it manually with `mise upgrade`",
            executable.display()
        )
    })?;

    let source = tool.source_path.as_deref().ok_or_else(|| {
        format!(
            "mise tool {} does not name its configuration source, so zeron cannot tell whether it is global; update it manually with `mise upgrade {} --no-prune`",
            tool.key, tool.key
        )
    })?;
    if !source_is_global(source) {
        let kind = if is_project_config(source) {
            "project-local"
        } else {
            "non-global"
        };
        return Err(format!(
            "mise tool {} is configured by {kind} config {} instead of mise's global config; update it in that config's scope with `mise upgrade {} --no-prune`",
            tool.key,
            source.display(),
            tool.key
        ));
    }

    let requested = tool
        .requested_version
        .clone()
        .unwrap_or_else(|| tool.version.clone());
    if !request_is_floating(&requested) {
        return Err(format!(
            "mise pins {} to exact version {requested} in {}; change the pin in mise's config, then update with `mise upgrade {} --no-prune`",
            tool.key,
            source.display(),
            tool.key
        ));
    }

    let root = data_root_from_path(&tool.install_path)
        .or(root_hint)
        .or_else(|| env_path("MISE_DATA_DIR"))
        .unwrap_or_else(default_data_root);
    let root = std::fs::canonicalize(&root).unwrap_or(root);
    Ok(MisePlan {
        program,
        root,
        tool: tool.key.clone(),
        launcher: executable.to_path_buf(),
        install_path: tool.install_path.clone(),
        source: source.to_path_buf(),
        requested,
    })
}

/// Ask mise for the latest release of this tool. `mise outdated --json <tool>`
/// omits an up-to-date tool (or returns an empty object), which means the
/// installed version is already current.
pub(super) async fn latest(plan: &MisePlan, installed: &str) -> Result<String, String> {
    let output = run_mise(
        &plan.program,
        &plan.root,
        &["outdated", "--json", plan.tool.as_str()],
    )
    .await
    .map_err(|error| {
        format!(
            "mise couldn't check the latest version of {}: {error}",
            plan.tool
        )
    })?;
    let latest = parse_mise_outdated(&output, &plan.tool).map_err(|error| {
        format!(
            "mise's `outdated --json {}` output could not be read: {error}",
            plan.tool
        )
    })?;
    Ok(latest.unwrap_or_else(|| installed.to_string()))
}

async fn run_mise(program: &Path, root: &Path, args: &[&str]) -> Result<String, String> {
    let env = mise_env(root);
    let env_refs: Vec<(&str, &str)> = env
        .iter()
        .map(|(key, value)| (key.as_str(), value.as_str()))
        .collect();
    super::run_command_output_env(program, args, super::COMMAND_TIMEOUT, &env_refs).await
}

fn mise_env(root: &Path) -> Vec<(String, String)> {
    let mut env: Vec<(String, String)> = MISE_ENV
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    env.push((
        "MISE_DATA_DIR".to_string(),
        root.to_string_lossy().into_owned(),
    ));
    env
}

fn resolve_program(executable: &Path, root_hint: Option<&Path>) -> Option<PathBuf> {
    let home = crate::repos::home_dir();
    let mut near = Vec::new();
    if let Some(root) = root_hint {
        near.push(root.join("bin"));
    }
    if let Some(parent) = executable.parent() {
        near.push(parent.to_path_buf());
    }
    near.push(home.join(".local").join("bin"));
    near.push(home.join(".local").join("share").join("mise").join("bin"));
    #[cfg(target_os = "macos")]
    {
        near.push(PathBuf::from("/opt/homebrew/bin"));
        near.push(PathBuf::from("/usr/local/bin"));
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        near.push(PathBuf::from("/usr/local/bin"));
        near.push(PathBuf::from("/home/linuxbrew/.linuxbrew/bin"));
        near.push(PathBuf::from("/run/current-system/sw/bin"));
    }
    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            near.push(
                PathBuf::from(local)
                    .join("Programs")
                    .join("mise")
                    .join("bin"),
            );
        }
        if let Some(profile) = std::env::var_os("USERPROFILE") {
            near.push(PathBuf::from(profile).join(".local").join("bin"));
        }
    }
    ownership::find_program("mise", &near)
}

fn default_data_root() -> PathBuf {
    crate::repos::home_dir()
        .join(".local")
        .join("share")
        .join("mise")
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

/// `<root>/installs/<tool>/<version>` and `<root>/shims/<tool>` both name the
/// mise data root as their prefix before `installs`/`shims`.
fn data_root_from_path(path: &Path) -> Option<PathBuf> {
    let components: Vec<_> = path.components().collect();
    for (index, component) in components.iter().enumerate() {
        if matches!(component.as_os_str().to_str(), Some("installs" | "shims")) && index > 0 {
            let prefix: PathBuf = components[..index]
                .iter()
                .map(|component| component.as_os_str())
                .collect();
            if !prefix.as_os_str().is_empty() {
                return Some(prefix);
            }
        }
    }
    None
}

fn root_key(root: &Path) -> String {
    root.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase()
}

fn select_tool<'a>(
    tools: &'a [MiseTool],
    executable: &Path,
    canonical: &Path,
) -> Option<&'a MiseTool> {
    let matching: Vec<&MiseTool> = tools
        .iter()
        .filter(|tool| path_matches(&tool.install_path, executable, canonical))
        .collect();
    matching
        .iter()
        .copied()
        .find(|tool| tool.active)
        .or_else(|| matching.iter().copied().find(|tool| tool.installed))
        .or_else(|| matching.first().copied())
}

fn path_matches(install_path: &Path, executable: &Path, canonical: &Path) -> bool {
    let install_canonical =
        std::fs::canonicalize(install_path).unwrap_or_else(|_| install_path.to_path_buf());
    [
        (canonical, install_path),
        (canonical, install_canonical.as_path()),
        (executable, install_path),
        (executable, install_canonical.as_path()),
    ]
    .into_iter()
    .any(|(path, prefix)| path_starts_with(path, prefix))
}

fn path_starts_with(path: &Path, prefix: &Path) -> bool {
    if path.starts_with(prefix) {
        return true;
    }
    // Windows paths compare case-insensitively, and tests or configs may use
    // either slash direction.
    let path = path
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    let prefix = prefix
        .to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_ascii_lowercase();
    !prefix.is_empty() && (path == prefix || path.starts_with(&format!("{prefix}/")))
}

fn parse_mise_list(output: &str) -> Result<Vec<MiseTool>, String> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return Err("mise printed no JSON".to_string());
    }
    let value: Value =
        serde_json::from_str(trimmed).map_err(|error| format!("invalid JSON: {error}"))?;
    let mut tools = Vec::new();
    match value {
        Value::Object(map) => {
            for (key, value) in map {
                let entries: Vec<&Value> = match &value {
                    Value::Array(items) => items.iter().collect(),
                    Value::Null => Vec::new(),
                    other => vec![other],
                };
                for entry in entries {
                    if let Some(tool) = parse_list_entry(&key, entry) {
                        tools.push(tool);
                    }
                }
            }
        }
        Value::Array(items) => {
            for entry in &items {
                let key = entry
                    .get("name")
                    .or_else(|| entry.get("tool"))
                    .or_else(|| entry.get("key"))
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if let Some(tool) = parse_list_entry(key, entry) {
                    tools.push(tool);
                }
            }
        }
        Value::Null => {}
        _ => return Err("expected an object keyed by mise tool".to_string()),
    }
    Ok(tools)
}

fn parse_list_entry(key: &str, entry: &Value) -> Option<MiseTool> {
    if key.is_empty() {
        return None;
    }
    let install_path = entry
        .get("install_path")
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())?;
    let version = entry
        .get("version")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let requested_version = entry
        .get("requested_version")
        .or_else(|| entry.get("requested"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let source_path = entry
        .get("source")
        .and_then(|source| source.get("path"))
        .and_then(Value::as_str)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    Some(MiseTool {
        key: key.to_string(),
        version,
        requested_version,
        install_path: PathBuf::from(install_path),
        source_path,
        installed: entry
            .get("installed")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        active: entry
            .get("active")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn parse_mise_outdated(output: &str, tool: &str) -> Result<Option<String>, String> {
    let trimmed = output.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value: Value =
        serde_json::from_str(trimmed).map_err(|error| format!("invalid JSON: {error}"))?;
    let entry = match &value {
        Value::Null => return Ok(None),
        Value::Object(map) => map
            .get(tool)
            .or_else(|| {
                if map.len() == 1 {
                    map.values().next()
                } else {
                    None
                }
            })
            .filter(|entry| !entry.is_null()),
        Value::Array(items) => items.iter().find(|entry| {
            let name = entry
                .get("name")
                .or_else(|| entry.get("tool"))
                .or_else(|| entry.get("key"))
                .and_then(Value::as_str);
            name.is_none_or(|name| name == tool)
        }),
        _ => return Err("expected an object keyed by mise tool".to_string()),
    };
    let Some(entry) = entry else {
        return Ok(None);
    };
    let latest = match entry {
        Value::String(version) => Some(version.clone()),
        Value::Object(map) => map
            .get("latest")
            .and_then(Value::as_str)
            .filter(|version| !version.is_empty())
            .map(str::to_owned),
        _ => None,
    };
    Ok(latest)
}

fn source_is_global(source: &Path) -> bool {
    let source = normalized_source(source);
    if !source.is_absolute() {
        return false;
    }
    global_config_roots()
        .into_iter()
        .any(|root| path_starts_with(&source, &root))
}

fn normalized_source(source: &Path) -> PathBuf {
    let lexical: PathBuf = source
        .components()
        .filter(|component| !matches!(component, std::path::Component::CurDir))
        .collect();
    std::fs::canonicalize(&lexical).unwrap_or(lexical)
}

fn global_config_roots() -> Vec<PathBuf> {
    let home = crate::repos::home_dir();
    let mut roots = vec![home.join(".config").join("mise")];
    if let Some(xdg) = env_path("XDG_CONFIG_HOME") {
        roots.push(xdg.join("mise"));
    }
    if let Some(dir) = env_path("MISE_CONFIG_DIR") {
        roots.push(dir);
    }
    roots
        .into_iter()
        .map(|root| {
            let lexical: PathBuf = root
                .components()
                .filter(|component| !matches!(component, std::path::Component::CurDir))
                .collect();
            std::fs::canonicalize(&lexical).unwrap_or(lexical)
        })
        .collect()
}

fn is_project_config(source: &Path) -> bool {
    let name = source.file_name().and_then(|name| name.to_str());
    matches!(name, Some(".mise.toml" | "mise.toml"))
        || source
            .to_string_lossy()
            .replace('\\', "/")
            .ends_with("/.config/mise.toml")
}

fn request_is_floating(requested: &str) -> bool {
    let requested = requested.trim();
    if requested.is_empty() {
        return false;
    }
    let lower = requested.to_ascii_lowercase();
    if matches!(lower.as_str(), "latest" | "stable" | "current" | "lts") || lower.starts_with("lts")
    {
        return true;
    }
    if requested
        .chars()
        .next()
        .is_some_and(|first| matches!(first, '^' | '~' | '>' | '<' | '='))
        || requested.contains('*')
        || requested.contains(',')
        || requested.contains("||")
    {
        return true;
    }
    // `20`, `20.1`, `1.x`: a prefix/range, not an exact release.
    let core = requested.trim_start_matches('v');
    if core.split('.').any(|part| matches!(part, "x" | "X")) {
        return true;
    }
    if !core.is_empty() && core.chars().all(|c| c.is_ascii_digit() || c == '.') {
        let parts: Vec<&str> = core.split('.').collect();
        if parts.iter().any(|part| part.is_empty()) {
            return false;
        }
        return parts.len() < 3;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn floating_requests_and_exact_pins_are_distinguished() {
        for floating in ["latest", "^1.2", "~1.2", ">=1", "1.2", "1", "1.x", "20"] {
            assert!(request_is_floating(floating), "{floating}");
        }
        for pinned in ["1.2.3", "0.170.0", "v1.2.3", "2026.10.17"] {
            assert!(!request_is_floating(pinned), "{pinned}");
        }
    }

    #[test]
    fn outdated_output_missing_the_tool_means_current() {
        assert_eq!(parse_mise_outdated("{}", "codex").unwrap(), None);
        assert_eq!(parse_mise_outdated("", "codex").unwrap(), None);
        let output = r#"{"codex":{"current":"0.170.0","latest":"0.180.0"}}"#;
        assert_eq!(
            parse_mise_outdated(output, "codex").unwrap(),
            Some("0.180.0".to_string())
        );
    }

    #[test]
    fn list_parses_object_and_matches_install_path() {
        let output = r#"{
            "npm:@earendil-works/pi-coding-agent": [{
                "version": "1.0.0",
                "requested_version": "latest",
                "install_path": "/tmp/root/installs/npm-earendil-works-pi-coding-agent/1.0.0",
                "source": {"type":"mise.toml","path":"/home/u/.config/mise/config.toml"},
                "installed": true,
                "active": true
            }]
        }"#;
        let tools = parse_mise_list(output).unwrap();
        let tool = select_tool(
            &tools,
            Path::new("/tmp/root/installs/npm-earendil-works-pi-coding-agent/1.0.0/bin/pi"),
            Path::new("/tmp/root/installs/npm-earendil-works-pi-coding-agent/1.0.0/bin/pi"),
        )
        .unwrap();
        assert_eq!(tool.key, "npm:@earendil-works/pi-coding-agent");
        assert_eq!(tool.requested_version.as_deref(), Some("latest"));
    }
}
