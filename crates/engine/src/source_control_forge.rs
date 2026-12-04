//! The real forge a workflow's declared steps are published to (issue #292).
//!
//! One forge, one path: `gh` for the API and `git` for the branch, both through
//! the [`ProcessRunner`](super::ProcessRunner) seam this module's parent
//! already owns, so the engine's tests script a call rather than reach GitHub.
//!
//! The two steps keep the same three promises the rest of source control keeps:
//!
//! - **A write happens once.** A step is found again in the ledger before it is
//!   run (`WorkflowRun::publication`), and an existing pull request for the
//!   branch is adopted rather than opened twice.
//! - **A failure is a refusal, never a retry.** An ambiguous failure is
//!   reported with what was known, as `GitHubCli::post_comment` does.
//! - **Nothing is inferred from a checkout's spelling.** The repository, the
//!   branch and the default branch come from Git and `gh`, and a detached or
//!   repository-less checkout is refused by name.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use zeron_proto::workflow::PublishStep;

use super::{
    ChangeRequestError, ChangeRequestProvider, ChangeRequestResolver, GitHubCli,
    GitCheckoutInspector, ProcessRequest, ProcessRunner, classify_github_failure,
    classify_run_error, github_request, validated_pull_request_url,
};
use crate::workflow_publish::{ForgePublisher, PublishReceipt, PublishRequest};

/// A forge write through the `gh` CLI and the checkout's own Git.
pub struct GitHubForge {
    resolver: ChangeRequestResolver,
}

impl GitHubForge {
    /// The engine's own forge: `gh` off the login shell's PATH, like every
    /// other source-control call it makes.
    pub fn new() -> Self {
        Self {
            resolver: ChangeRequestResolver::new(),
        }
    }

    /// The same calls with a scripted process runner (tests).
    pub(super) fn with_runner(runner: Arc<dyn ProcessRunner>) -> Self {
        Self {
            resolver: ChangeRequestResolver {
                inspector: GitCheckoutInspector::new(runner.clone()),
                github: GitHubCli::with_runner(runner),
            },
        }
    }

    /// Push the branch and open (or adopt) its pull request.
    async fn publish_pull_request(
        &self,
        request: &PublishRequest,
    ) -> Result<PublishReceipt, String> {
        let Some(cwd) = request.cwd.as_deref() else {
            return Err(
                "this run names no checkout, so there is nowhere to publish from: a task started \
                 with no working folder cannot open a pull request"
                    .into(),
            );
        };
        let source = self
            .resolver
            .inspect_checkout(cwd)
            .await
            .map_err(|error| format!("the checkout could not be read: {error}"))?;
        let branch = source.branch.head_branch.clone();
        if branch.is_empty() || branch == "HEAD" {
            return Err(
                "the checkout is on a detached HEAD: publish a branch, not a commit nothing \
                 points at (check the work out on its branch first)"
                    .into(),
            );
        }
        // An open pull request for this branch is what the step would have
        // opened: adopt it rather than refuse, so a resumed gate finishes.
        if let Some(found) = ChangeRequestProvider::find_for_branch(&self.resolver.github, &source)
            .await
            .map_err(|error| format!("the pull request could not be looked up: {error}"))?
        {
            return Ok(PublishReceipt {
                detail: format!("pull request {} already covered `{branch}`", found.url),
                url: found.url,
            });
        }
        let Some(owner) = source.branch.owner.clone() else {
            return Err(
                "the checkout's remote does not name a GitHub repository (owner/repository): \
                 there is no forge to publish to"
                    .into(),
            );
        };
        let Some(repository) = source.branch.repository.clone() else {
            return Err(
                "the checkout's remote does not name a GitHub repository (owner/repository): \
                 there is no forge to publish to"
                    .into(),
            );
        };
        let base = match source.default_branch.clone() {
            Some(base) => base,
            None => self
                .resolver
                .github
                .default_branch(&source)
                .await
                .ok_or_else(|| {
                    format!(
                        "GitHub did not name `{owner}/{repository}`'s default branch: a pull \
                         request needs a base to be opened against"
                    )
                })?,
        };
        if base == branch {
            return Err(format!(
                "the work is on `{branch}`, which is the repository's default branch: a pull \
                 request needs a branch of its own"
            ));
        }
        self.push_branch(cwd, &source, &branch).await?;
        let endpoint = format!("repos/{owner}/{repository}/pulls");
        let payload = serde_json::to_vec(&serde_json::json!({
            "title": request.title,
            "head": branch,
            "base": base,
            "body": request.body,
        }))
        .map_err(|error| format!("the pull request could not be composed: {error}"))?;
        let output = self
            .resolver
            .github
            .runner
            .run(ProcessRequest {
                args: vec![
                    "api".into(),
                    "--method".into(),
                    "POST".into(),
                    endpoint.clone(),
                    "--input".into(),
                    "-".into(),
                ],
                stdin: Some(payload),
                ..github_request()
            })
            .await
            .map_err(|error| format!("`gh` could not be run: {}", classify_run_error(error)))?;
        if !output.success {
            return Err(format!(
                "`{endpoint}` refused the pull request: {}",
                classify_github_failure(&output.stderr)
            ));
        }
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|_| format!("`{endpoint}` answered with something that is not a {} pull request", ChangeRequestError::Decode))?;
        let url = [
            value.get("html_url").and_then(|url| url.as_str()),
            value.get("htmlUrl").and_then(|url| url.as_str()),
        ]
        .into_iter()
        .flatten()
        .next()
        .map(str::to_string)
        .ok_or_else(|| format!("`{endpoint}` opened a pull request with no URL"))?;
        Ok(PublishReceipt {
            detail: format!("opened {url} from `{branch}` into `{base}`"),
            url,
        })
    }

    /// Make the remote carry the branch's current commit: the push a pull
    /// request needs, skipped when the remote already points at it.
    async fn push_branch(
        &self,
        cwd: &Path,
        source: &super::CheckoutSourceContext,
        branch: &str,
    ) -> Result<(), String> {
        let remote = source
            .branch
            .remote_name
            .clone()
            .unwrap_or_else(|| "origin".to_string());
        let head = self
            .resolver
            .inspector
            .git_required(cwd, &["rev-parse", "HEAD"])
            .await
            .map_err(|error| format!("the checkout's commit could not be read: {error}"))?;
        let head = head.trim().to_string();
        let remote_head = self
            .resolver
            .inspector
            .git_optional(cwd, &["ls-remote", "--heads", &remote, branch])
            .await
            .and_then(|listing| {
                listing
                    .split_whitespace()
                    .next()
                    .map(str::to_string)
                    .filter(|sha| !sha.is_empty())
            });
        if remote_head.as_deref() == Some(head.as_str()) {
            return Ok(());
        }
        self.resolver
            .inspector
            .git_required(cwd, &["push", "--set-upstream", &remote, branch])
            .await
            .map_err(|error| format!("`{branch}` could not be pushed to `{remote}`: {error}"))?;
        Ok(())
    }

    /// Post the reviewer's verdict to the run's pull request as a review.
    async fn post_review(&self, request: &PublishRequest) -> Result<PublishReceipt, String> {
        let Some(url) = request.pull_request.as_deref() else {
            return Err(
                "this run has no published pull request, so there is nothing to post a review \
                 to: publish one first (`publish-pr` on the stage that opens it)"
                    .into(),
            );
        };
        let url = validated_pull_request_url(url)
            .map_err(|error| format!("the run's pull request URL is not one `gh` writes to: {error}"))?;
        let parsed =
            reqwest::Url::parse(&url).map_err(|_| "the pull request URL does not parse".to_string())?;
        let parts: Vec<&str> = parsed.path().trim_matches('/').split('/').collect();
        let endpoint = format!(
            "repos/{}/{}/pulls/{}/reviews",
            parts[0], parts[1], parts[3]
        );
        let payload = serde_json::to_vec(&serde_json::json!({
            "body": request.body,
            // A comment review: it never approves or requests changes, because
            // the person's own verdict is what ends a `confirm` workflow
            // (ADR 0058) and a bot must not pre-empt it.
            "event": "COMMENT",
        }))
        .map_err(|error| format!("the review could not be composed: {error}"))?;
        let output = self
            .resolver
            .github
            .runner
            .run(ProcessRequest {
                args: vec![
                    "api".into(),
                    "--method".into(),
                    "POST".into(),
                    endpoint.clone(),
                    "--input".into(),
                    "-".into(),
                ],
                stdin: Some(payload),
                ..github_request()
            })
            .await
            .map_err(|error| format!("`gh` could not be run: {}", classify_run_error(error)))?;
        if !output.success {
            return Err(format!(
                "`{endpoint}` refused the review: {}",
                classify_github_failure(&output.stderr)
            ));
        }
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|_| format!("`{endpoint}` answered with something that is not a review"))?;
        let review = [
            value.get("html_url").and_then(|url| url.as_str()),
            value.get("htmlUrl").and_then(|url| url.as_str()),
        ]
        .into_iter()
        .flatten()
        .next()
        .map(str::to_string)
        .unwrap_or_else(|| url.clone());
        Ok(PublishReceipt {
            detail: format!("posted a `{}` review on {url}", request.stage),
            url: review,
        })
    }
}

#[async_trait]
impl ForgePublisher for GitHubForge {
    async fn publish(&self, request: PublishRequest) -> Result<PublishReceipt, String> {
        match request.step {
            PublishStep::PullRequest => self.publish_pull_request(&request).await,
            PublishStep::Review => self.post_review(&request).await,
        }
    }
}
