//! Registering a project from a GitHub repository URL, in one move: clone (or
//! reuse an existing clone/project for the same repository), register the
//! project on this device, and link it to the target bot when one is named.
//!
//! The URL parser and clone placement live in [`crate::repos`]; this module
//! owns the engine-side flow shared by the UI's `RegisterProject` call, the
//! agent `add_project` tool, and Settings' `NewBot` projects list.

use std::path::PathBuf;

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::{RpcError, RpcReply};

use super::EngineRpc;
use crate::repos::parse_github_repo_url;

fn failed(error: crate::EngineError) -> RpcError {
    RpcError::Failed(error.to_string())
}

impl EngineRpc {
    /// `RegisterProject {url, bot?}` → `{project, alreadyRegistered, cloned,
    /// linkedBotId?}`.
    ///
    /// `url` is a GitHub repository URL (`https://github.com/owner/repo`) or
    /// the short `owner/repo` form; anything else is refused before a clone
    /// or project is made. An existing local project whose checkout already
    /// points at the same repository is reused instead of cloned again, so
    /// linking the same repo to another bot does not duplicate its clone.
    pub(super) async fn register_project(
        &self,
        params: Value,
    ) -> Result<RpcReply, RpcError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Params {
            #[serde(alias = "repositoryUrl", alias = "repository", alias = "repo")]
            url: String,
            #[serde(default, alias = "botId")]
            bot: Option<String>,
            #[serde(default)]
            created_by_chat_id: Option<String>,
        }
        let p: Params = super::parse_params(params)?;
        let url = p.url.trim();
        let created_by = p.created_by_chat_id.as_deref();
        let target_bot = match p.bot.as_deref().map(str::trim).filter(|bot| !bot.is_empty()) {
            Some(key) => {
                let bot = self.resolve_bot(Some(key), None, None)?;
                if bot.is_archived() {
                    return Err(RpcError::Failed(format!(
                        "bot {} is archived: its projects do not change",
                        bot.id
                    )));
                }
                if let Some(chat) = created_by {
                    let caller_bot = self
                        .workspace
                        .chat(chat)
                        .map_err(failed)?
                        .and_then(|chat| chat.bot_id);
                    if caller_bot.as_deref() != Some(bot.id.as_str()) {
                        // Naming another bot is the settings surface's judgement
                        // (the same gate LinkBotProject uses).
                        self.settings_caller()?;
                    }
                }
                Some(bot)
            }
            None => None,
        };
        // The clone lives under the target bot's home/repos (the intake
        // convention), or the calling bot's when no target was named; a plain
        // chat or the person's own add uses the device's shared repos folder.
        let caller_bot = match created_by {
            Some(chat) => {
                let chat_row = self.workspace.chat(chat).map_err(failed)?;
                match chat_row.as_ref().and_then(|row| row.bot_id.clone()) {
                    Some(bot_id) => self
                        .workspace
                        .bot(&bot_id)
                        .map_err(failed)?
                        .filter(|bot| {
                            !bot.is_archived()
                                && chat_row.as_ref().is_some_and(|row| {
                                    row.is_bot_user_chat(bot.conversation_chat_id.as_deref())
                                })
                        }),
                    None => None,
                }
            }
            None => None,
        };
        let clone_bot = target_bot.as_ref().or(caller_bot.as_ref());
        let clone_home = clone_bot
            .map(|bot| {
                crate::bots::BotStore::new(self.repos.data_dir())
                    .ensure_home(&bot.id)
            })
            .transpose()
            .map_err(failed)?;
        let (space, already_registered, repo) = self
            .project_from_repo_url(url, clone_home, created_by)
            .await?;
        let mut linked_bot_id = None;
        if let Some(bot) = target_bot.as_ref() {
            self.link_bot_to_space(&bot.id, &space.id)?;
            linked_bot_id = Some(bot.id.clone());
        } else if let Some(chat) = created_by {
            self.link_registered_project(chat, &space.id)?;
            if let Some(bot_id) = self
                .workspace
                .chat(chat)
                .map_err(failed)?
                .and_then(|chat| chat.bot_id)
                && self
                    .workspace
                    .bot(&bot_id)
                    .map_err(failed)?
                    .is_some_and(|bot| bot.project_link(&space.id).is_some())
            {
                linked_bot_id = Some(bot_id);
            }
        }
        RpcReply::value(&json!({
            "project": {
                "id": space.id,
                "name": space.display_name(),
                "path": space.path,
                "deviceId": space.device_id,
                "githubRepo": repo.full_name(),
                "createdByChatId": space.created_by_chat_id,
            },
            "alreadyRegistered": already_registered,
            "cloned": !already_registered,
            "linkedBotId": linked_bot_id,
        }))
    }

    /// Resolve a GitHub repository URL to this device's project for it: an
    /// existing project whose checkout has the same origin is reused; else the
    /// repository is cloned under `clone_home/repos` (the target bot's home),
    /// or `{data_dir}/repos` when no bot is named, and registered here.
    pub(super) async fn project_from_repo_url(
        &self,
        url: &str,
        clone_home: Option<PathBuf>,
        created_by: Option<&str>,
    ) -> Result<(zeron_proto::Space, bool, crate::repos::GithubRepoUrl), RpcError> {
        let repo = parse_github_repo_url(url).ok_or_else(|| {
            RpcError::BadParams(format!(
                "not a GitHub repository URL: {url} (use https://github.com/owner/repo or owner/repo)"
            ))
        })?;
        let full = repo.full_name();
        let device = self.workspace.device_id().to_owned();
        let spaces = self.workspace.read_spaces().map_err(failed)?;
        for space in spaces.iter().filter(|space| space.device_id == device) {
            if space
                .github_repo
                .as_deref()
                .is_some_and(|remote| remote.eq_ignore_ascii_case(&full))
            {
                return Ok((space.clone(), true, repo));
            }
            let path = std::path::Path::new(&space.path);
            if path.join(".git").exists()
                && crate::repos::Repos::path_exists(path).await
                && let Ok(Some(remote)) = self.repos.github_repo_checked(path).await
                && remote.eq_ignore_ascii_case(&full)
            {
                return Ok((space.clone(), true, repo));
            }
        }
        let clone_root = match clone_home {
            Some(home) => home.join("repos"),
            None => self.repos.data_dir().join("repos"),
        };
        let cloned = self
            .repos
            .clone_repo_for_intake(&repo.clone_url(), &clone_root)
            .await
            .map_err(failed)?;
        let key = |folder: &str| {
            let trimmed = folder.trim_end_matches(['/', '\\']);
            if trimmed.is_empty() || trimmed.ends_with(':') {
                folder.to_owned()
            } else {
                trimmed.to_owned()
            }
        };
        // The clone may already have a project row (a concurrent registration,
        // or a row created without an origin before the clone): reuse it.
        let spaces = self.workspace.read_spaces().map_err(failed)?;
        if let Some(existing) = spaces.iter().find(|space| {
            space.device_id == device && key(&space.path) == key(&cloned.path)
        }) {
            return Ok((existing.clone(), true, repo));
        }
        let id = crate::new_id();
        self.workspace
            .create_space_with(&id, &device, &cloned.path, None, true, created_by)
            .map_err(failed)?;
        let space = self
            .workspace
            .space(&id)
            .map_err(failed)?
            .or_else(|| {
                self.workspace
                    .read_spaces()
                    .ok()?
                    .into_iter()
                    .find(|space| space.device_id == device && key(&space.path) == key(&cloned.path))
            })
            .ok_or_else(|| {
                RpcError::Failed(format!(
                    "the project at {} vanished while it was registered",
                    cloned.path
                ))
            })?;
        Ok((space, false, repo))
    }

    /// Add `space_id` to the bot's project links, idempotently (the same row
    /// write LinkBotProject makes).
    pub(super) fn link_bot_to_space(&self, bot_id: &str, space_id: &str) -> Result<(), RpcError> {
        let bot = self
            .workspace
            .bot(bot_id)
            .map_err(failed)?
            .ok_or_else(|| RpcError::Failed(format!("no such bot: {bot_id}")))?;
        if bot.is_archived() {
            return Err(RpcError::Failed(format!(
                "bot {} is archived: its projects do not change",
                bot.id
            )));
        }
        if bot.project_link(space_id).is_some() {
            return Ok(());
        }
        let mut projects = bot.projects.clone();
        projects.push(zeron_proto::BotProject {
            space_id: space_id.to_string(),
            role: None,
            linked_at: chrono::Utc::now(),
        });
        self.workspace
            .set_bot_projects(&bot.id, &projects)
            .map_err(failed)?;
        Ok(())
    }
}
