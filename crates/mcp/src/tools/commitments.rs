//! A bot's open obligations, from its own conversation: `commitment` (create,
//! update, close) and `commitments` (list).
//!
//! The product rule comes first, and the tools say it: bots do not make bare
//! promises, so future work becomes an automation (`automation`), a thread
//! (`create_thread`), a task or a decision whenever one fits. A commitment is
//! the thin safety net underneath those objects — a durable ledger row for an
//! obligation that has no other shape, so unattended operation can notice it and
//! a person can later ask who is waiting on what (issue #63, ADR 0018).
//!
//! Nothing here is the engine's: the tool asks (`CreateCommitment` and friends),
//! the engine pins the row to the bot whose conversation is calling, writes it
//! to the durable ledger, and its watchdog raises the owner with an `[owed]`
//! turn when a check comes due and nothing else is closing it. Closing needs a
//! resolution the engine keeps as the audit trail: `done`, `cancelled` (it will
//! not happen) or `superseded` (an automation, thread or task now carries it).

use serde::Deserialize;
use serde_json::{Value, json};
use zeron_rpc::methods;

use super::Tools;

pub(super) const COMMITMENT: &str = "commitment";
pub(super) const COMMITMENTS: &str = "commitments";

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct CommitmentArgs {
    /// `create`, `update`, `close`.
    action: String,
    /// The row an action acts on: its id, a unique id prefix, or its exact
    /// title (see `commitments`).
    commitment: Option<String>,
    title: Option<String>,
    description: Option<String>,
    /// When the watchdog should look at it next: RFC 3339
    /// (`2026-12-01T08:00:00Z`). A new row with none gets an hour.
    check_at: Option<String>,
    /// `pending` | `inProgress` | `waitingUser` (update only; closing is
    /// `close`, which needs a resolution).
    status: Option<String>,
    /// For `close`: `done` | `cancelled` | `superseded`.
    resolution: Option<String>,
    /// Why, in the closer's words.
    note: Option<String>,
    /// Typed dependencies: `[{ "kind": "thread", "threadId": … , "chatId": … },
    /// { "kind": "automation", "automationId": … }, { "kind": "task", … },
    /// { "kind": "chat", "chatId": … }, { "kind": "turn", … },
    /// { "kind": "message", … }, { "kind": "external", "reference": … }]`.
    refs: Option<Value>,
    /// The conversation it was raised from, when that is not this one.
    source_chat_id: Option<String>,
    /// The thread it was raised in, when that is not a chat.
    source_thread_id: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct CommitmentListArgs {
    /// `pending` | `inProgress` | `waitingUser` | `done` | `cancelled`.
    status: Option<String>,
    /// Include closed rows (only yours, always).
    include_closed: Option<bool>,
    limit: Option<usize>,
}

impl Tools {
    pub(super) async fn commitment(&self, args: CommitmentArgs) -> anyhow::Result<Value> {
        let action = args.action.trim().to_ascii_lowercase();
        match action.as_str() {
            "create" | "make" | "add" | "open" => self.create_commitment(args).await,
            "update" | "edit" | "change" => self.update_commitment(args).await,
            "close" | "resolve" | "finish" => self.close_commitment(args).await,
            other => anyhow::bail!(
                "unknown action `{other}`: use `create`, `update` or `close`"
            ),
        }
    }

    async fn create_commitment(&self, args: CommitmentArgs) -> anyhow::Result<Value> {
        let title = args.title.as_deref().map(str::trim).filter(|t| !t.is_empty());
        anyhow::ensure!(
            title.is_some(),
            "a commitment needs a `title`: what is owed, in one line (`the vendor's reply on the \
             invoice`)"
        );
        let mut params = json!({
            "title": title,
            "description": args.description,
            "checkAt": args.check_at,
            "refs": args.refs.unwrap_or_else(|| json!([])),
            "sourceChatId": args.source_chat_id,
            "sourceThreadId": args.source_thread_id,
        });
        let row = self
            .zeron
            .call(methods::CREATE_COMMITMENT, std::mem::take(&mut params))
            .await?;
        Ok(json!({
            "commitment": row,
            "note": "Written to the durable ledger. When its check comes due and nothing is closing it, the watchdog wakes you with an `[owed]` turn — so close it (`commitment` action `close`, resolution done/cancelled/superseded) or move its check out. If the work is a future run, a thread or a task instead, use that object and close this one as `superseded`.",
        }))
    }

    async fn update_commitment(&self, args: CommitmentArgs) -> anyhow::Result<Value> {
        let id = self.commitment_id(&args)?;
        let mut params = json!({
            "commitmentId": id,
            "title": args.title,
            "description": args.description,
            "checkAt": args.check_at,
            "status": args.status,
            "refs": args.refs,
            "sourceChatId": args.source_chat_id,
            "sourceThreadId": args.source_thread_id,
        });
        let row = self
            .zeron
            .call(methods::UPDATE_COMMITMENT, std::mem::take(&mut params))
            .await?;
        Ok(json!({
            "commitment": row,
            "note": "Updated. `waitingUser` says you cannot move without the person; a later `checkAt` is the watchdog's next look.",
        }))
    }

    async fn close_commitment(&self, args: CommitmentArgs) -> anyhow::Result<Value> {
        let id = self.commitment_id(&args)?;
        let resolution = args
            .resolution
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "closing needs a `resolution`: `done` (you did it), `cancelled` (it will not \
                     happen) or `superseded` (an automation, thread or task carries it now)"
                )
            })?;
        let row = self
            .zeron
            .call(
                methods::CLOSE_COMMITMENT,
                json!({
                    "commitmentId": id,
                    "resolution": resolution,
                    "note": args.note,
                }),
            )
            .await?;
        Ok(json!({
            "commitment": row,
            "note": "Closed, with the resolution kept as the audit trail. Nothing wakes you about it again.",
        }))
    }

    pub(super) async fn list_commitments(
        &self,
        args: CommitmentListArgs,
    ) -> anyhow::Result<Value> {
        let reply = self
            .zeron
            .call(
                methods::LIST_COMMITMENTS,
                json!({
                    "status": args.status,
                    "includeClosed": args.include_closed.unwrap_or(false),
                    "limit": args.limit.unwrap_or(50).clamp(1, 200),
                }),
            )
            .await?;
        let rows = reply["commitments"].as_array().cloned().unwrap_or_default();
        Ok(json!({
            "commitments": rows,
            "note": if rows.is_empty() {
                "Nothing owed. Use `commitment` with action `create` only for an obligation that has no automation, thread, task or decision to carry it."
            } else {
                "What you owe, soonest check first: `status` (pending, inProgress, waitingUser), `checkAt` (when the watchdog looks), `due`, `refsText` (what it depends on) and how many wakes it has raised. Close or move what no longer holds."
            },
        }))
    }

    /// The row an action names — by id, a unique id prefix, or its title.
    fn commitment_id(&self, args: &CommitmentArgs) -> anyhow::Result<String> {
        let named = args
            .commitment
            .as_deref()
            .or(args.title.as_deref())
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "name the commitment: its id, a unique id prefix, or its title (see the \
                     `commitments` tool)"
                )
            })?;
        Ok(named.to_string())
    }
}
