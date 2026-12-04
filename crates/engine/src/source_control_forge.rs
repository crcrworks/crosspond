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
use crate::workflow_publish::{ForgePublisher, PublishFailure, PublishReceipt, PublishRequest};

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
    ) -> Result<PublishReceipt, PublishFailure> {
        let Some(cwd) = request.cwd.as_deref() else {
            return Err(PublishFailure::Unavailable(
                "this run names no checkout, so there is nowhere to publish from: a task started \
                 with no working folder cannot open a pull request"
                    .into(),
            ));
        };
        // A checkout that is not a Git repository is "nowhere to publish to",
        // not a forge refusal: the run may legitimately be working somewhere
        // that is not a repository at all (ADR 0060).
        let source = self
            .resolver
            .inspect_checkout(cwd)
            .await
            .map_err(|error| {
                PublishFailure::Unavailable(format!("the checkout could not be read: {error}"))
            })?;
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
            return Err(PublishFailure::Unavailable(
                "the checkout's remote does not name a GitHub repository (owner/repository): \
                 there is no forge to publish to"
                    .into(),
            ));
        };
        let Some(repository) = source.branch.repository.clone() else {
            return Err(PublishFailure::Unavailable(
                "the checkout's remote does not name a GitHub repository (owner/repository): \
                 there is no forge to publish to"
                    .into(),
            ));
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
            return Err(PublishFailure::Failed(format!(
                "the work is on `{branch}`, which is the repository's default branch: a pull \
                 request needs a branch of its own"
            )));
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
            return Err(PublishFailure::Failed(format!(
                "`{endpoint}` refused the pull request: {}",
                classify_github_failure(&output.stderr)
            )));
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
    ) -> Result<(), PublishFailure> {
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
    async fn post_review(&self, request: &PublishRequest) -> Result<PublishReceipt, PublishFailure> {
        let Some(url) = request.pull_request.as_deref() else {
            return Err(PublishFailure::Unavailable(
                "this run has no published pull request, so there is nothing to post a review \
                 to: publish one first (`publish-pr` on the stage that opens it)"
                    .into(),
            ));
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
            return Err(PublishFailure::Failed(format!(
                "`{endpoint}` refused the review: {}",
                classify_github_failure(&output.stderr)
            )));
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
    async fn publish(&self, request: PublishRequest) -> Result<PublishReceipt, PublishFailure> {
        match request.step {
            PublishStep::PullRequest => self.publish_pull_request(&request).await,
            PublishStep::Review => self.post_review(&request).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::source_control::{ProcessOutput, ProcessRunError};

    const PR: &str = "https://github.com/acme/zeron/pull/7";
    const HEAD: &str = "1111111111111111111111111111111111111111";

    /// A checkout and a forge scripted by *what a call asks for*, not by the
    /// order the calls happen in: the test names the commands a publish is made
    /// of and the answers they get, and asserts on what was asked afterwards.
    #[derive(Default)]
    struct ScriptedForge {
        requests: Mutex<Vec<ProcessRequest>>,
        /// The pull requests `gh pr list` answers with.
        listed: String,
    }

    fn success(stdout: impl Into<Vec<u8>>) -> Result<ProcessOutput, ProcessRunError> {
        Ok(ProcessOutput {
            success: true,
            stdout: stdout.into(),
            stderr: Vec::new(),
            stdout_truncated: false,
        })
    }

    fn failure() -> Result<ProcessOutput, ProcessRunError> {
        Ok(ProcessOutput {
            success: false,
            stdout: Vec::new(),
            stderr: b"no such key".to_vec(),
            stdout_truncated: false,
        })
    }

    impl ScriptedForge {
        fn requests(&self) -> Vec<ProcessRequest> {
            self.requests.lock().unwrap().clone()
        }

        /// The commands run, as `program` + its arguments, for a readable
        /// assertion.
        fn ran(&self) -> Vec<String> {
            self.requests()
                .into_iter()
                .map(|request| format!("{} {}", request.program, request.args.join(" ")))
                .collect()
        }

        fn answer(&self, request: &ProcessRequest) -> Result<ProcessOutput, ProcessRunError> {
            let args: Vec<&str> = request.args.iter().map(String::as_str).collect();
            match (request.program.as_str(), args.as_slice()) {
                // The checkout: a branch of its own on a GitHub remote, whose
                // default branch is `main`.
                ("git", ["rev-parse", "--show-toplevel"]) => success(b"/work/checkout\n".to_vec()),
                ("git", ["branch", "--show-current"]) => success(b"feature/x\n".to_vec()),
                ("git", ["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{upstream}"]) => {
                    failure()
                }
                ("git", ["config", "--get", "branch.feature/x.remote"]) => success(b"origin\n".to_vec()),
                ("git", ["config", "--get", "remote.pushDefault"]) => failure(),
                ("git", ["remote", "get-url", "--push", "origin"]) => {
                    success(b"git@github.com:acme/zeron.git\n".to_vec())
                }
                ("git", ["symbolic-ref", "--quiet", "--short", "refs/remotes/origin/HEAD"]) => {
                    success(b"origin/main\n".to_vec())
                }
                ("git", ["rev-parse", "HEAD"]) => success(format!("{HEAD}\n")),
                // The remote does not have the branch yet, so the push is the
                // step that makes it visible.
                ("git", ["ls-remote", "--heads", "origin", "feature/x"]) => success(Vec::new()),
                ("git", ["push", "--set-upstream", "origin", "feature/x"]) => success(Vec::new()),
                // The forge: this branch has no pull request, the repository's
                // default branch is `main`, and the write opens one.
                ("gh", ["pr", "list", ..]) => success(self.listed.clone()),
                ("gh", ["repo", "view", ..]) => success(br#"{"defaultBranchRef":{"name":"main"}}"#.to_vec()),
                ("gh", ["pr", "view", ..]) => success(b"{}".to_vec()),
                ("gh", ["config", "get", ..]) => failure(),
                ("gh", ["api", "--method", "POST", endpoint, "--input", "-"])
                    if *endpoint == "repos/acme/zeron/pulls" =>
                {
                    success(format!(r#"{{"number":7,"html_url":"{PR}"}}"#))
                }
                (program, args) => panic!("unscripted call: {program} {args:?}"),
            }
        }
    }

    #[async_trait]
    impl ProcessRunner for ScriptedForge {
        async fn run(&self, request: ProcessRequest) -> Result<ProcessOutput, ProcessRunError> {
            self.requests.lock().unwrap().push(request.clone());
            self.answer(&request)
        }
    }

    fn request(step: PublishStep) -> PublishRequest {
        PublishRequest {
            step,
            cwd: Some(std::path::PathBuf::from("/work/checkout")),
            run_id: "run-1".into(),
            workflow: "development".into(),
            stage: "implement".into(),
            visit: 1,
            title: "Publish the work".into(),
            body: "Closes #292.".into(),
            pull_request: None,
        }
    }

    /// The `publish-pr` path from end to end: the branch is pushed, and the
    /// pull request is opened against the repository's default branch with the
    /// run's own text. The URL the forge answers with is what the ledger keeps.
    #[tokio::test]
    async fn a_publish_pushes_the_branch_and_opens_the_pull_request() {
        let runner = Arc::new(ScriptedForge { listed: "[]".into(), ..Default::default() });
        let forge = GitHubForge::with_runner(runner.clone());

        let receipt = forge
            .publish(request(PublishStep::PullRequest))
            .await
            .expect("the pull request is opened");
        assert_eq!(receipt.url, PR);
        assert!(receipt.detail.contains("opened"), "{}", receipt.detail);
        assert!(receipt.detail.contains("feature/x"), "{}", receipt.detail);

        let ran = runner.ran();
        assert!(
            ran.iter().any(|call| call == "git push --set-upstream origin feature/x"),
            "{ran:?}"
        );
        let posted = runner
            .requests()
            .into_iter()
            .find(|request| request.args.iter().any(|arg| arg == "POST"))
            .expect("the pull request was posted");
        assert_eq!(
            posted.args,
            ["api", "--method", "POST", "repos/acme/zeron/pulls", "--input", "-"]
        );
        let payload: serde_json::Value = serde_json::from_slice(posted.stdin.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload,
            json!({
                "title": "Publish the work",
                "head": "feature/x",
                "base": "main",
                "body": "Closes #292.",
            })
        );
    }

    /// A pull request the branch already has is adopted, not opened again: a
    /// retried gate finishes instead of writing twice (ADR 0060).
    #[tokio::test]
    async fn a_publish_adopts_the_pull_request_the_branch_already_has() {
        let listed = json!([{
            "number": 7,
            "title": "Publish the work",
            "url": PR,
            "state": "OPEN",
            "baseRefName": "main",
            "headRefName": "feature/x",
            "updatedAt": "2026-11-01T12:00:00Z",
            "isCrossRepository": false,
            "headRepositoryOwner": { "login": "acme" },
        }])
        .to_string();
        let runner = Arc::new(ScriptedForge { listed, ..Default::default() });
        let forge = GitHubForge::with_runner(runner.clone());

        let receipt = forge
            .publish(request(PublishStep::PullRequest))
            .await
            .expect("the existing pull request is adopted");
        assert_eq!(receipt.url, PR);
        assert!(receipt.detail.contains("already covered"), "{}", receipt.detail);

        let ran = runner.ran();
        assert!(
            !ran.iter().any(|call| call.starts_with("git push")),
            "nothing is pushed when the branch is already there: {ran:?}"
        );
        assert!(
            !ran.iter().any(|call| call.contains("POST")),
            "nothing is opened when the pull request exists: {ran:?}"
        );
    }
}
