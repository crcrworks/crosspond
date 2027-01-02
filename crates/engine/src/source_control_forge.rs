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
//! - **A failure is a refusal here, never a retry.** An ambiguous failure is
//!   reported with what was known, as `GitHubCli::post_comment` does; the
//!   workflow gate decides whether a transient `publish-pr` failure is worth a
//!   bounded retry, and a rate limit is parked on a durable wait (issue #911).
//! - **Nothing is inferred from a checkout's spelling.** The repository, the
//!   branch and the default branch come from Git and `gh`, and a detached or
//!   repository-less checkout is refused by name.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use zeron_proto::workflow::PublishStep;

use super::{
    ChangeRequestError, ChangeRequestResolver, GIT_OUTPUT_LIMIT, GIT_TIMEOUT, GitCheckoutInspector,
    GitHubCli, GitHubRunError, ProcessRequest, ProcessRunner, classify_github_failure,
    classify_run_error_str, github_request, validated_pull_request_url,
};
use crate::workflow_publish::{
    ForgePublisher, LocalIntegrationRequest, PublishFailure, PublishReceipt, PublishRequest,
    markdown_image_references,
};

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

    /// The same forge over a GitHub client shared with the board and badges:
    /// one cache and one rate-limit latch for every path.
    pub fn with_github(github: GitHubCli) -> Self {
        Self {
            resolver: ChangeRequestResolver::with_github(github),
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
    ///
    /// The push comes before the adoption, because both promises the step makes
    /// are about the *same* pull request: it exists (adopt what is already
    /// there) and it holds the run's work (push first, so a fix round's commits
    /// are on it when the next review is posted — ADR 0061 §2).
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
        // that is not a repository at all (ADR 0061).
        let source = self.resolver.inspect_checkout(cwd).await.map_err(|error| {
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
        // Where the forge is, before anything is asked of it (ADR 0061 §5): this
        // engine's `gh` calls are pinned to github.com, so a checkout whose
        // remote is a local path, nothing at all, or another host has *nowhere
        // to publish to* — `Unavailable`, which `skip` forgives — rather than
        // being refused. The classification has to happen here: asking the
        // provider first would turn "not a GitHub remote" into a lookup failure.
        let (owner, repository) = github_repository(&source)?;
        // The work is on the branch the repository already is: refuse before
        // the push, since pushing the default branch is not what a pull
        // request needs. (The provider's own answer is checked again below.)
        if source.default_branch.as_deref() == Some(branch.as_str()) {
            return Err(PublishFailure::Failed(format!(
                "the work is on `{branch}`, which is the repository's default branch: a pull \
                 request needs a branch of its own"
            )));
        }
        // Only the report's safe local images are candidates for `--attach`; a
        // pull request with none keeps the existing `gh api` path unchanged and
        // never asks `gh` for its version.
        let images = report_images(cwd, &request.body);
        if !images.is_empty() {
            self.require_gh_attach().await?;
        }
        // Push before looking the pull request up: the branch carries whatever
        // the run has committed at this gate — a fix round's commits reach the
        // pull request the earlier `publish-pr` opened, because this step is
        // declared on `fix` too (ADR 0061 §2). `push_branch` is a no-op when the
        // remote already points at the branch's commit.
        let head = self.push_branch(cwd, &source, &branch).await?;
        // A pull request for this branch is what the step would have opened:
        // adopt it rather than refuse, so a resumed gate (and a fix round)
        // finishes instead of writing twice. Adoption is covering-only
        // (issue #601): a merged pull request the branch has moved past does
        // not carry these commits and cannot be this run's publication, so
        // it falls through and a new pull request is opened for the head.
        if let Some(found) = self
            .resolver
            .github
            .find_covering_for_branch(&source, &head)
            .await
            .map_err(|error| match error {
                // Defensive: the guard above already answered this, but a
                // provider that cannot address the remote is "nowhere to
                // publish to", never a refusal.
                ChangeRequestError::UnsupportedRepository => PublishFailure::Unavailable(
                    "the checkout's remote does not name a GitHub repository: there is no forge \
                     to publish to"
                        .into(),
                ),
                ChangeRequestError::RateLimited => PublishFailure::RateLimited {
                    reason: format!("the pull request could not be looked up: {error}"),
                    retry_after: None,
                },
                ChangeRequestError::RateLimitedWindow(retry_after) => {
                    PublishFailure::RateLimited {
                        reason: format!(
                            "the pull request could not be looked up: {error} (Retry-After: {}s)",
                            retry_after.as_secs()
                        ),
                        retry_after: Some(retry_after),
                    }
                }
                error => PublishFailure::Failed(format!(
                    "the pull request could not be looked up: {error}"
                )),
            })?
        {
            let url = found.url;
            if images.is_empty() || found.state != zeron_proto::ChangeRequestState::Open {
                return Ok(PublishReceipt {
                    detail: format!("pull request {url} already covered `{branch}`"),
                    url,
                    number: None,
                    head_oid: Some(head),
                });
            }
            self.edit_pull_request_with_images(cwd, &url, &request.body, &images)
                .await?;
            return Ok(PublishReceipt {
                detail: format!(
                    "pull request {url} already covered `{branch}` and was updated with {} \
                     attached image(s)",
                    images.len()
                ),
                url,
                number: None,
                head_oid: Some(head),
            });
        }
        let base = match source.default_branch.clone() {
            Some(base) => base,
            None => self
                .resolver
                .github
                .default_branch(&source)
                .await
                .ok_or_else(|| {
                    PublishFailure::Failed(format!(
                        "GitHub did not name `{owner}/{repository}`'s default branch: a pull \
                         request needs a base to be opened against"
                    ))
                })?,
        };
        if base == branch {
            return Err(PublishFailure::Failed(format!(
                "the work is on `{branch}`, which is the repository's default branch: a pull \
                 request needs a branch of its own"
            )));
        }
        if !images.is_empty() {
            return self
                .create_pull_request_with_images(
                    cwd,
                    &request.title,
                    &request.body,
                    &branch,
                    &base,
                    &owner,
                    &repository,
                    &head,
                    &images,
                )
                .await;
        }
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
            .execute(ProcessRequest {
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
            .map_err(|error| match error {
                GitHubRunError::RateLimited => {
                    format!("`gh` could not be run: {}", ChangeRequestError::RateLimited)
                }
                GitHubRunError::Run(error) => {
                    format!("`gh` could not be run: {}", classify_run_error_str(error))
                }
            })?;
        if !output.success {
            return Err(refusal_failure(
                format!("`{endpoint}` refused the pull request"),
                &output.stderr,
            ));
        }
        let value: serde_json::Value = serde_json::from_slice(&output.stdout).map_err(|_| {
            format!(
                "`{endpoint}` answered with something that is not a {} pull request",
                ChangeRequestError::Decode
            )
        })?;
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
            number: None,
            head_oid: Some(head),
        })
    }

    /// Refuse before creating or editing a pull request when this `gh` cannot
    /// upload report images: silently dropping `--attach` would publish a body
    /// with local paths that mean nothing on the forge.
    async fn require_gh_attach(&self) -> Result<(), PublishFailure> {
        let output = self
            .resolver
            .github
            .execute(ProcessRequest {
                args: vec!["--version".into()],
                ..github_request()
            })
            .await
            .map_err(|error| match error {
                GitHubRunError::RateLimited => {
                    format!("`gh --version` could not be run: {}", ChangeRequestError::RateLimited)
                }
                GitHubRunError::Run(error) => {
                    format!("`gh --version` could not be run: {}", classify_run_error_str(error))
                }
            })?;
        if !output.success {
            return Err(refusal_failure(
                "`gh --version` failed".into(),
                &output.stderr,
            ));
        }
        let text = String::from_utf8_lossy(&output.stdout);
        let Some(version) = parse_gh_version(&text) else {
            return Err(PublishFailure::Failed(format!(
                "`gh --version` did not name a version this engine can read, so `--attach` support \
                 could not be verified: {}",
                text.lines().next().unwrap_or_default().trim()
            )));
        };
        if version < (2, 99, 0) {
            return Err(PublishFailure::Failed(format!(
                "`gh` {}.{}.{} does not support `--attach` (requires gh v2.99.0 or newer): the \
                 report's local images cannot be embedded in the pull request — upgrade `gh` and \
                 advance again",
                version.0, version.1, version.2
            )));
        }
        Ok(())
    }

    /// Open the pull request with `gh pr create --attach`, so the body's local
    /// image references are uploaded and rewritten to the forge's asset URLs.
    #[allow(clippy::too_many_arguments)]
    async fn create_pull_request_with_images(
        &self,
        cwd: &Path,
        title: &str,
        body: &str,
        branch: &str,
        base: &str,
        owner: &str,
        repository: &str,
        head: &str,
        images: &[ReportImage],
    ) -> Result<PublishReceipt, PublishFailure> {
        let mut args = vec![
            "pr".to_string(),
            "create".to_string(),
            "--repo".to_string(),
            format!("{owner}/{repository}"),
            "--base".to_string(),
            base.to_string(),
            "--head".to_string(),
            branch.to_string(),
            "--title".to_string(),
            title.to_string(),
            "--body".to_string(),
            body.to_string(),
        ];
        for image in images {
            args.push("--attach".to_string());
            args.push(image.reference.clone());
        }
        let output = self
            .resolver
            .github
            .execute(ProcessRequest {
                args,
                cwd: Some(cwd.to_path_buf()),
                ..github_request()
            })
            .await
            .map_err(|error| match error {
                GitHubRunError::RateLimited => {
                    format!("`gh pr create` could not be run: {}", ChangeRequestError::RateLimited)
                }
                GitHubRunError::Run(error) => {
                    format!("`gh pr create` could not be run: {}", classify_run_error_str(error))
                }
            })?;
        if !output.success {
            let mut failure = refusal_failure(
                "`gh pr create` refused the pull request while attaching the report's local images"
                    .into(),
                &output.stderr,
            );
            if let Some(url) = created_pull_request_url(&output.stdout)
                && let PublishFailure::Failed(reason) = &mut failure
            {
                reason.push_str(&format!(" (gh reported {url}; a retry adopts it)"));
            }
            return Err(failure);
        }
        let url = created_pull_request_url(&output.stdout).ok_or_else(|| {
            "`gh pr create` did not print the pull request URL it opened".to_string()
        })?;
        Ok(PublishReceipt {
            detail: format!(
                "opened {url} from `{branch}` into `{base}` with {} attached image(s)",
                images.len()
            ),
            url,
            number: None,
            head_oid: Some(head.to_string()),
        })
    }

    /// Update an existing pull request's body and embed the report's local
    /// images with `gh pr edit --attach`, rather than re-opening it.
    async fn edit_pull_request_with_images(
        &self,
        cwd: &Path,
        url: &str,
        body: &str,
        images: &[ReportImage],
    ) -> Result<(), PublishFailure> {
        let mut args = vec![
            "pr".to_string(),
            "edit".to_string(),
            url.to_string(),
            "--body".to_string(),
            body.to_string(),
        ];
        for image in images {
            args.push("--attach".to_string());
            args.push(image.reference.clone());
        }
        let output = self
            .resolver
            .github
            .execute(ProcessRequest {
                args,
                cwd: Some(cwd.to_path_buf()),
                ..github_request()
            })
            .await
            .map_err(|error| match error {
                GitHubRunError::RateLimited => {
                    format!("`gh pr edit` could not be run: {}", ChangeRequestError::RateLimited)
                }
                GitHubRunError::Run(error) => {
                    format!("`gh pr edit` could not be run: {}", classify_run_error_str(error))
                }
            })?;
        if !output.success {
            return Err(refusal_failure(
                format!("`gh pr edit {url}` refused to attach the report's local images"),
                &output.stderr,
            ));
        }
        Ok(())
    }

    /// Make the remote carry the branch's current commit: the push a pull
    /// request needs, skipped when the remote already points at it. Answers
    /// with that commit, so the adoption that follows can ask whether a
    /// pull request it finds covers this head (issue #601).
    async fn push_branch(
        &self,
        cwd: &Path,
        source: &super::CheckoutSourceContext,
        branch: &str,
    ) -> Result<String, PublishFailure> {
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
            return Ok(head);
        }
        self.resolver
            .inspector
            .git_required(cwd, &["push", "--set-upstream", &remote, branch])
            .await
            .map_err(|error| format!("`{branch}` could not be pushed to `{remote}`: {error}"))?;
        Ok(head)
    }

    /// File the run's own words as an issue, or adopt the issue they already
    /// name (issue #362).
    ///
    /// Adopting first is what keeps a person's own filing authoritative: a run
    /// whose criteria say `Closes #292` (or `https://github.com/acme/zeron/issues/292`)
    /// is working on that issue, so the step reads it back instead of opening a
    /// second one beside it. Only an issue this engine can address — the run's
    /// own repository, an `https` URL or an `owner/repo#N` that matches it — is
    /// adopted; anything else is a refusal, because filing beside it would
    /// duplicate the work.
    async fn publish_issue(
        &self,
        request: &PublishRequest,
    ) -> Result<PublishReceipt, PublishFailure> {
        let Some(cwd) = request.cwd.as_deref() else {
            return Err(PublishFailure::Unavailable(
                "this run names no checkout, so there is no repository to file an issue in: a \
                 task started with no working folder has no forge address"
                    .into(),
            ));
        };
        // A checkout that is not a Git repository, or one whose remote is not
        // GitHub, has nowhere to file: `Unavailable`, which `skip` forgives
        // (ADR 0061 §5).
        let source = self.resolver.inspect_checkout(cwd).await.map_err(|error| {
            PublishFailure::Unavailable(format!("the checkout could not be read: {error}"))
        })?;
        let (owner, repository) = github_repository(&source)?;
        // An issue the run already names is the one it works on, and only the
        // run's own words count (`request.references`): the engine's composed
        // title and body are not the run's, and reading them is what made the
        // first version adopt its own provenance footer (issue #362, review
        // round 1).
        let referenced = referenced_issue(&source, &request.references);
        if let Some((number, adopted_from)) = referenced {
            let endpoint = format!("repos/{owner}/{repository}/issues/{number}");
            let output = self
                .resolver
                .github
                .execute(ProcessRequest {
                    args: vec!["api".into(), endpoint.clone()],
                    ..github_request()
                })
                .await
                .map_err(|error| match error {
                    GitHubRunError::RateLimited => {
                        format!("`gh` could not be run: {}", ChangeRequestError::RateLimited)
                    }
                    GitHubRunError::Run(error) => {
                        format!("`gh` could not be run: {}", classify_run_error_str(error))
                    }
                })?;
            if !output.success {
                return Err(refusal_failure(
                    format!(
                        "`{endpoint}` could not read the issue this run names (`{adopted_from}`)"
                    ),
                    &output.stderr,
                ));
            }
            let value: serde_json::Value =
                serde_json::from_slice(&output.stdout).map_err(|_| {
                    format!("`{endpoint}` answered with something that is not an issue")
                })?;
            let state = value
                .get("state")
                .and_then(|state| state.as_str())
                .unwrap_or_default();
            if !state.eq_ignore_ascii_case("open") {
                return Err(PublishFailure::Failed(format!(
                    "the issue this run names (`{adopted_from}`) is `{state}`, not open: adopt \
                     one the work can be filed against, or drop the reference and let the \
                     engine file a new one"
                )));
            }
            let url = issue_url(&value).unwrap_or_else(|| {
                format!("https://github.com/{owner}/{repository}/issues/{number}")
            });
            return Ok(PublishReceipt {
                detail: format!("adopted {url}, which the run already named (`{adopted_from}`)"),
                url,
                number: Some(number),
                head_oid: None,
            });
        }
        let endpoint = format!("repos/{owner}/{repository}/issues");
        let payload = serde_json::to_vec(&serde_json::json!({
            "title": request.title,
            "body": request.body,
        }))
        .map_err(|error| format!("the issue could not be composed: {error}"))?;
        let output = self
            .resolver
            .github
            .execute(ProcessRequest {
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
            .map_err(|error| match error {
                GitHubRunError::RateLimited => {
                    format!("`gh` could not be run: {}", ChangeRequestError::RateLimited)
                }
                GitHubRunError::Run(error) => {
                    format!("`gh` could not be run: {}", classify_run_error_str(error))
                }
            })?;
        if !output.success {
            return Err(refusal_failure(
                format!("`{endpoint}` refused the issue"),
                &output.stderr,
            ));
        }
        let value: serde_json::Value = serde_json::from_slice(&output.stdout)
            .map_err(|_| format!("`{endpoint}` answered with something that is not an issue"))?;
        let url =
            issue_url(&value).ok_or_else(|| format!("`{endpoint}` filed an issue with no URL"))?;
        let number = value
            .get("number")
            .and_then(|number| number.as_u64())
            .or_else(|| number_from_issue_url(&url));
        Ok(PublishReceipt {
            detail: format!("filed {url} for the run's task"),
            url,
            number,
            head_oid: None,
        })
    }

    /// Post the reviewer's verdict to the run's pull request as a review.
    async fn post_review(
        &self,
        request: &PublishRequest,
    ) -> Result<PublishReceipt, PublishFailure> {
        let Some(url) = request.pull_request.as_deref() else {
            return Err(PublishFailure::Unavailable(
                "this run has no published pull request, so there is nothing to post a review \
                 to: publish one first (`publish-pr` on the stage that opens it)"
                    .into(),
            ));
        };
        let url = validated_pull_request_url(url).map_err(|error| {
            format!("the run's pull request URL is not one `gh` writes to: {error}")
        })?;
        let parsed = reqwest::Url::parse(&url)
            .map_err(|_| "the pull request URL does not parse".to_string())?;
        let parts: Vec<&str> = parsed.path().trim_matches('/').split('/').collect();
        let endpoint = format!("repos/{}/{}/pulls/{}/reviews", parts[0], parts[1], parts[3]);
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
            .execute(ProcessRequest {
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
            .map_err(|error| match error {
                GitHubRunError::RateLimited => {
                    format!("`gh` could not be run: {}", ChangeRequestError::RateLimited)
                }
                GitHubRunError::Run(error) => {
                    format!("`gh` could not be run: {}", classify_run_error_str(error))
                }
            })?;
        if !output.success {
            return Err(refusal_failure(
                format!("`{endpoint}` refused the review"),
                &output.stderr,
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
            number: None,
            head_oid: None,
        })
    }

    /// Land approved work without a pull request (issue #1146): fetch the base
    /// branch, rebase the work branch onto it, and fast-forward push the base.
    /// The bounded fetch/rebase/push loop is a small optimistic merge queue for
    /// concurrent runs; a conflict aborts the rebase and refuses the move.
    async fn land_local(
        &self,
        request: &LocalIntegrationRequest,
    ) -> Result<PublishReceipt, PublishFailure> {
        let Some(cwd) = request.cwd.as_deref() else {
            return Err(PublishFailure::Unavailable(
                "this run names no checkout, so there is no repository to integrate locally \
                 into: a task started with no working folder has nowhere to land the work"
                    .into(),
            ));
        };
        let source = self.resolver.inspect_checkout(cwd).await.map_err(|error| {
            PublishFailure::Unavailable(format!("the checkout could not be read: {error}"))
        })?;
        let remote = source
            .branch
            .remote_name
            .clone()
            .unwrap_or_else(|| "origin".to_string());
        if source.branch.remote_url.is_none() {
            return Err(PublishFailure::Unavailable(format!(
                "the checkout has no `{remote}` remote: there is nowhere to fast-forward the \
                 integrated branch to"
            )));
        }
        let base = match source.default_branch.clone() {
            Some(base) => base,
            None => self.local_base_branch(cwd, &remote).await.ok_or_else(|| {
                PublishFailure::Failed(format!(
                    "the repository's default branch could not be read from `{remote}`: local \
                     integration needs a base branch to rebase onto"
                ))
            })?,
        };
        let branch = source.branch.head_branch.clone();
        let base_ref = format!("refs/remotes/{remote}/{base}");
        const MAX_ATTEMPTS: u32 = 3;
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let fetch = self
                .run_git(
                    cwd,
                    &[
                        "fetch",
                        &remote,
                        &format!("+refs/heads/{base}:refs/remotes/{remote}/{base}"),
                    ],
                )
                .await
                .map_err(|error| {
                    PublishFailure::Failed(format!(
                        "the latest `{remote}/{base}` could not be fetched for local \
                         integration: {error}"
                    ))
                })?;
            if !fetch.success {
                return Err(PublishFailure::Failed(format!(
                    "the latest `{remote}/{base}` could not be fetched for local integration: {}",
                    git_failure_line(&fetch)
                )));
            }
            let base_oid = self
                .git_output_required(
                    cwd,
                    &["rev-parse", &base_ref],
                    "the fetched base branch could not be resolved",
                )
                .await?;
            let head_oid = self
                .git_output_required(
                    cwd,
                    &["rev-parse", "HEAD"],
                    "the checkout's commit could not be read",
                )
                .await?;
            if self
                .git_succeeds(cwd, &["merge-base", "--is-ancestor", &head_oid, &base_ref])
                .await?
            {
                return Ok(PublishReceipt {
                    url: format!("local:{remote}/{base}@{base_oid}"),
                    detail: format!(
                        "`{branch}` at {head_oid} is already contained in `{remote}/{base}` \
                         ({base_oid}): nothing to fast-forward"
                    ),
                    number: None,
                    head_oid: Some(head_oid),
                });
            }
            let based_on_base = self
                .git_succeeds(cwd, &["merge-base", "--is-ancestor", &base_ref, &head_oid])
                .await?;
            if !based_on_base {
                let rebase = self
                    .run_git(cwd, &["rebase", &base_ref])
                    .await
                    .map_err(|error| {
                        PublishFailure::Failed(format!(
                            "the work could not be rebased onto `{remote}/{base}`: {error}"
                        ))
                    })?;
                if !rebase.success {
                    let _ = self.run_git(cwd, &["rebase", "--abort"]).await;
                    return Err(PublishFailure::Failed(format!(
                        "the work could not be rebased onto `{remote}/{base}`: a conflict must \
                         be resolved on the branch first ({}); the rebase was aborted",
                        git_failure_line(&rebase)
                    )));
                }
            }
            let integrated_head = self
                .git_output_required(
                    cwd,
                    &["rev-parse", "HEAD"],
                    "the rebased commit could not be read",
                )
                .await?;
            let push = self
                .run_git(cwd, &["push", &remote, &format!("HEAD:refs/heads/{base}")])
                .await
                .map_err(|error| {
                    PublishFailure::Failed(format!(
                        "the work could not be fast-forwarded onto `{remote}/{base}`: {error}"
                    ))
                })?;
            if push.success {
                return Ok(PublishReceipt {
                    url: format!("local:{remote}/{base}@{integrated_head}"),
                    detail: format!(
                        "rebased `{branch}` onto `{remote}/{base}` and fast-forward pushed \
                         {integrated_head}"
                    ),
                    number: None,
                    head_oid: Some(integrated_head),
                });
            }
            let stderr = String::from_utf8_lossy(&push.stderr).to_ascii_lowercase();
            let raced = stderr.contains("non-fast-forward")
                || stderr.contains("fetch first")
                || stderr.contains("rejected")
                || stderr.contains("failed to push some refs");
            if raced && attempt < MAX_ATTEMPTS {
                continue;
            }
            return Err(PublishFailure::Failed(format!(
                "the work could not be fast-forwarded onto `{remote}/{base}`: the push was \
                 refused ({}); the branch was rebased locally, so a retry can push it once the \
                 conflict or race is resolved",
                git_failure_line(&push)
            )));
        }
    }

    /// The base branch for local integration when the checkout has no cached
    /// `refs/remotes/<remote>/HEAD`: the remote's symbolic HEAD, or the usual
    /// `main`/`master` tracking ref when it exists.
    async fn local_base_branch(&self, cwd: &Path, remote: &str) -> Option<String> {
        let head_ref = format!("refs/remotes/{remote}/HEAD");
        if let Some(reference) = self
            .resolver
            .inspector
            .git_optional(cwd, &["symbolic-ref", "--quiet", "--short", &head_ref])
            .await
        {
            return Some(
                reference
                    .strip_prefix(&format!("{remote}/"))
                    .unwrap_or(reference.as_str())
                    .to_string(),
            );
        }
        for candidate in ["main", "master"] {
            let tracking = format!("refs/remotes/{remote}/{candidate}");
            if self
                .resolver
                .inspector
                .git_optional(cwd, &["rev-parse", "--verify", "--quiet", &tracking])
                .await
                .is_some()
            {
                return Some(candidate.to_string());
            }
        }
        None
    }

    /// Run one local Git command through the same process seam as every other
    /// source-control call.
    async fn run_git(
        &self,
        cwd: &Path,
        args: &[&str],
    ) -> Result<super::ProcessOutput, String> {
        self.resolver
            .github
            .runner
            .run(ProcessRequest {
                program: "git".into(),
                args: args.iter().map(|arg| (*arg).to_owned()).collect(),
                stdin: None,
                cwd: Some(cwd.to_owned()),
                env: Vec::new(),
                timeout: GIT_TIMEOUT,
                output_limit: GIT_OUTPUT_LIMIT,
            })
            .await
            .map_err(|error| format!("`git` could not be run: {}", classify_run_error_str(error)))
    }

    /// Run a local Git command whose stdout the caller needs, refusing a
    /// non-zero exit with the fixed sentence `what` and Git's first error line.
    async fn git_output_required(
        &self,
        cwd: &Path,
        args: &[&str],
        what: &str,
    ) -> Result<String, PublishFailure> {
        let output = self
            .run_git(cwd, args)
            .await
            .map_err(|error| PublishFailure::Failed(format!("{what}: {error}")))?;
        if !output.success {
            return Err(PublishFailure::Failed(format!(
                "{what}: {}",
                git_failure_line(&output)
            )));
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    /// Whether a local Git predicate command (`merge-base --is-ancestor`) exited
    /// successfully; a non-zero exit is the predicate's "no".
    async fn git_succeeds(&self, cwd: &Path, args: &[&str]) -> Result<bool, PublishFailure> {
        let output = self
            .run_git(cwd, args)
            .await
            .map_err(PublishFailure::Failed)?;
        Ok(output.success)
    }
}

/// The first non-empty line of a refused local Git command, bounded so a
/// notification never carries a wall of output.
fn git_failure_line(output: &super::ProcessOutput) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("git refused the command");
    line.chars().take(300).collect()
}

/// A `gh api` refusal as a classified publication failure: a rate limit keeps
/// its structured kind and whatever window its stderr named (`Retry-After` /
/// `x-ratelimit-reset`) so the gate can wait for it (issue #911).
fn refusal_failure(context: String, stderr: &[u8]) -> PublishFailure {
    let raw = String::from_utf8_lossy(stderr).to_string();
    let classified = classify_github_failure(stderr);
    let snippet = raw.trim();
    let reason = if snippet.is_empty() {
        format!("{context}: {classified}")
    } else {
        let bounded: String = snippet.chars().take(500).collect();
        format!("{context}: {classified}: {bounded}")
    };
    if let Some(retry_after) = crate::workflow_publish::rate_limit_retry_after(
        &PublishFailure::Failed(raw),
        chrono::Utc::now(),
    ) {
        return PublishFailure::RateLimited {
            reason,
            retry_after,
        };
    }
    PublishFailure::Failed(reason)
}

/// One safe local image the report references: the spelling in the body (so
/// `gh --attach` rewrites that reference).
struct ReportImage {
    reference: String,
}

/// The valid local image references in `body`, resolved against `cwd`.
fn report_images(cwd: &Path, body: &str) -> Vec<ReportImage> {
    let Ok(root) = std::fs::canonicalize(cwd) else {
        return Vec::new();
    };
    let mut images = Vec::new();
    let mut seen = Vec::new();
    for (_, target) in markdown_image_references(body) {
        let Some(reference) = local_image_reference(&target) else {
            continue;
        };
        let Some(path) = safe_image_path(cwd, &root, &reference) else {
            continue;
        };
        if seen.contains(&path) {
            continue;
        }
        seen.push(path);
        images.push(ReportImage { reference });
    }
    images
}

/// A local path spelling, never a URL or anything `gh --attach` would read as
/// an alt-text separator.
fn local_image_reference(target: &str) -> Option<String> {
    let target = target.trim();
    if target.is_empty()
        || target.contains(['\n', '\r', '#'])
        || target.starts_with("data:")
        || target.contains("://")
    {
        return None;
    }
    Some(target.to_string())
}

/// Resolve one reference to a regular image file inside the checkout, with no
/// symlink anywhere on its path. Anything else is skipped, not attached.
fn safe_image_path(cwd: &Path, root: &Path, reference: &str) -> Option<PathBuf> {
    let raw = Path::new(reference);
    let relative = if raw.is_absolute() {
        raw.strip_prefix(root)
            .or_else(|_| raw.strip_prefix(cwd))
            .ok()?
            .to_path_buf()
    } else {
        raw.to_path_buf()
    };
    let mut candidate = root.to_path_buf();
    let mut saw_component = false;
    for component in relative.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(part) => {
                saw_component = true;
                candidate.push(part);
                let metadata = std::fs::symlink_metadata(&candidate).ok()?;
                if metadata.file_type().is_symlink() {
                    return None;
                }
            }
            // Parent traversal, an absolute root, or a prefix is not a path
            // inside this checkout.
            _ => return None,
        }
    }
    if !saw_component {
        return None;
    }
    let metadata = std::fs::symlink_metadata(&candidate).ok()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() || !is_image_file(&candidate) {
        return None;
    }
    let canonical = std::fs::canonicalize(&candidate).ok()?;
    canonical.starts_with(root).then_some(canonical)
}

/// Whether the file's extension and signature both say it is an image `gh`
/// can attach.
fn is_image_file(path: &Path) -> bool {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    let Some(extension) = extension else {
        return false;
    };
    if !matches!(
        extension.as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg"
    ) {
        return false;
    }
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let mut buffer = [0u8; 512];
    let Ok(read) = file.read(&mut buffer) else {
        return false;
    };
    let header = &buffer[..read];
    match extension.as_str() {
        "png" => header.starts_with(b"\x89PNG\r\n\x1a\n"),
        "jpg" | "jpeg" => header.starts_with(&[0xff, 0xd8, 0xff]),
        "gif" => header.starts_with(b"GIF87a") || header.starts_with(b"GIF89a"),
        "webp" => header.len() >= 12 && header.starts_with(b"RIFF") && &header[8..12] == b"WEBP",
        "bmp" => header.starts_with(b"BM"),
        "svg" => std::str::from_utf8(header)
            .map(|text| text.to_ascii_lowercase().contains("<svg"))
            .unwrap_or(false),
        _ => false,
    }
}

/// The semver `gh --version` printed, when it printed one.
fn parse_gh_version(output: &str) -> Option<(u64, u64, u64)> {
    for token in output.split_whitespace() {
        let cleaned = token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '.');
        let core = cleaned.split(['-', '+']).next().unwrap_or(cleaned);
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() == 3
            && let (Ok(major), Ok(minor), Ok(patch)) = (
                parts[0].parse::<u64>(),
                parts[1].parse::<u64>(),
                parts[2].parse::<u64>(),
            )
        {
            return Some((major, minor, patch));
        }
    }
    None
}

/// The pull request URL `gh pr create` printed, even alongside a partial
/// attachment failure.
fn created_pull_request_url(stdout: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stdout);
    for line in text.lines() {
        let line = line.trim();
        if let Ok(url) = validated_pull_request_url(line) {
            return Some(url);
        }
        for token in line.split_whitespace() {
            if let Ok(url) = validated_pull_request_url(token) {
                return Some(url);
            }
        }
    }
    None
}

/// The GitHub repository a checkout publishes to, or why there is none.
///
/// `gh` is pinned to github.com by every request this engine makes
/// (`github_request`), so that is the one host this forge can address. A
/// checkout whose remote is a local path, no remote at all, or another host
/// (GitLab, Forgejo, an alias `parse_git_remote` cannot read) therefore has
/// nowhere to publish to: `Unavailable`, which a template may skip — never a
/// refusal, which no policy forgives (ADR 0061 §5).
fn github_repository(
    source: &super::CheckoutSourceContext,
) -> Result<(String, String), PublishFailure> {
    let (Some(host), Some(owner), Some(repository)) = (
        source.branch.host.as_deref(),
        source.branch.owner.as_deref(),
        source.branch.repository.as_deref(),
    ) else {
        return Err(PublishFailure::Unavailable(
            "the checkout's remote does not name a GitHub repository (owner/repository): there \
             is no forge to publish to"
                .into(),
        ));
    };
    if !host.eq_ignore_ascii_case("github.com") {
        return Err(PublishFailure::Unavailable(format!(
            "the checkout's remote is `{host}/{owner}/{repository}`, which is not a GitHub \
             repository: this engine publishes to github.com, so there is nowhere to publish to"
        )));
    }
    Ok((owner.to_string(), repository.to_string()))
}

/// The issue URL a `gh api` answer names, when it names one.
fn issue_url(value: &serde_json::Value) -> Option<String> {
    [
        value.get("html_url").and_then(|url| url.as_str()),
        value.get("htmlUrl").and_then(|url| url.as_str()),
    ]
    .into_iter()
    .flatten()
    .next()
    .map(str::to_string)
}

/// The number an issue URL ends with: the fallback for an answer that named its
/// URL but not its number.
fn number_from_issue_url(url: &str) -> Option<u64> {
    let parsed = reqwest::Url::parse(url).ok()?;
    let parts: Vec<&str> = parsed.path().trim_matches('/').split('/').collect();
    (parts.len() == 4 && parts[2] == "issues")
        .then(|| parts[3].parse::<u64>().ok())
        .flatten()
}

/// The issue a run's own text already names, and the reference it wrote
/// (issue #362).
///
/// Three spellings count, and every one of them has to name an issue in the
/// run's **own** repository: the pull request's `Closes #n` closes an issue in
/// the repository the pull request is merged into, so adopting an issue filed
/// elsewhere would claim a link the merge does not make.
///
/// - `https://github.com/{owner}/{repo}/issues/{n}` — the URL a person pastes;
/// - `{owner}/{repo}#{n}` — the short form, when it is this repository;
/// - `#{n}` — a bare reference, always this repository.
///
/// The first match wins, and the number is checked against the issue's own
/// state by the caller: a `#1` in prose is adopted only when it resolves.
fn referenced_issue(
    source: &super::CheckoutSourceContext,
    texts: &[String],
) -> Option<(u64, String)> {
    let owner = source.branch.owner.as_deref()?;
    let repository = source.branch.repository.as_deref()?;
    let slug = format!("{owner}/{repository}");
    for text in texts {
        // A pasted URL names its repository itself, so an issue URL is matched
        // before the `#` scan: `.../issues/292` has no `#` in it, and a URL with
        // one is still the URL's issue.
        for token in text.split(|c: char| {
            c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',' | '"' | '\'')
        }) {
            let Ok(url) = reqwest::Url::parse(token) else {
                continue;
            };
            if url.host_str() != Some("github.com") {
                continue;
            }
            let parts: Vec<&str> = url.path().trim_matches('/').split('/').collect();
            if parts.len() == 4
                && parts[2] == "issues"
                && parts[0].eq_ignore_ascii_case(owner)
                && parts[1].eq_ignore_ascii_case(repository)
                && let Ok(number) = parts[3].parse::<u64>()
                && number != 0
            {
                return Some((number, token.to_string()));
            }
        }
        for (index, _) in text.match_indices('#') {
            let digits: String = text[index + 1..]
                .chars()
                .take_while(char::is_ascii_digit)
                .collect();
            let Ok(number) = digits.parse::<u64>() else {
                continue;
            };
            if number == 0 {
                continue;
            }
            // What precedes the `#` says whose issue it is. A bare reference
            // (`#292`, in prose or a bullet) is this repository's; a glued
            // `owner/repo#N` has to be *this* repository, because the pull
            // request that closes the issue is opened here; and a reference
            // glued to any other word (`abc#1`) is a Git ref, not an issue.
            let before = &text[..index];
            let named = if before.is_empty()
                || before.ends_with(|c: char| c.is_whitespace() || matches!(c, '(' | '[' | ','))
            {
                ""
            } else {
                before
                    .rsplit(|c: char| {
                        c.is_whitespace() || matches!(c, '(' | '[' | ',' | '"' | '\'')
                    })
                    .next()
                    .unwrap_or_default()
                    .trim_end_matches(|c: char| matches!(c, ':' | '"' | '\''))
            };
            if named.is_empty() {
                return Some((number, format!("#{number}")));
            }
            if named.eq_ignore_ascii_case(&slug) {
                return Some((number, format!("{named}#{number}")));
            }
        }
    }
    None
}

#[async_trait]
impl ForgePublisher for GitHubForge {
    async fn publish(&self, request: PublishRequest) -> Result<PublishReceipt, PublishFailure> {
        match request.step {
            PublishStep::Issue => self.publish_issue(&request).await,
            PublishStep::PullRequest => self.publish_pull_request(&request).await,
            PublishStep::Review => self.post_review(&request).await,
        }
    }

    /// Whether the person merged the pull request the run published (issue
    /// #354): asked of GitHub by URL, which is the address the ledger recorded
    /// at the stage's `publish-pr` gate.
    ///
    /// A read that cannot be made — no `gh`, no sign-in, a rate limit, a pull
    /// request that is gone — is `Failed` rather than a silent `false`: the
    /// caller waits for the person's verdict either way, and the refusal it
    /// records says why the forge could not be asked instead of pretending the
    /// merge was not there.
    ///
    /// The read is GitHub's `state` field alone and the answer is cached like
    /// the rest of source control's reads (issue #354 review): a `confirm` run
    /// waiting on the person is read by every `workflow_state`, and the pull
    /// request board has no reason to cost each of them four more `gh` calls.
    async fn pull_request_merged(&self, url: &str) -> Result<bool, PublishFailure> {
        self.resolver
            .github
            .merged(url, false)
            .await
            .map_err(|error| PublishFailure::Failed(format!("{url} could not be read: {error}")))
    }

    async fn integrate_local(
        &self,
        request: LocalIntegrationRequest,
    ) -> Result<PublishReceipt, PublishFailure> {
        self.land_local(&request).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use serde_json::json;

    use super::*;
    use crate::source_control::{ProcessOutput, ProcessRunError};
    use crate::workflows::development_template;

    const PR: &str = "https://github.com/acme/zeron/pull/7";
    const ISSUE: &str = "https://github.com/acme/zeron/issues/9";
    const HEAD: &str = "1111111111111111111111111111111111111111";
    const GITHUB_REMOTE: &str = "git@github.com:acme/zeron.git";

    /// A checkout and a forge scripted by *what a call asks for*, not by the
    /// order the calls happen in: the test names the commands a publish is made
    /// of and the answers they get, and asserts on what was asked afterwards.
    struct ScriptedForge {
        requests: Mutex<Vec<ProcessRequest>>,
        /// The pull requests `gh pr list` answers with.
        listed: String,
        /// The commit the remote has for the branch: empty means the branch is
        /// not there yet, so the push is the step that makes it visible.
        remote_head: String,
        /// How the checkout's remote reads: `None` is a checkout with no remote
        /// at all.
        remote_url: Option<String>,
        /// The state the issues this run names answer with: `open` adopts, and
        /// anything else is the refusal an adoption has to report.
        issue_state: String,
        /// The `state` `gh pr view` answers for a pull request (issue #354):
        /// `MERGED` is the person's decision the settlement reads.
        pull_request_state: String,
        /// When set, the POST that opens a pull request fails with this stderr
        /// (issue #911's real-forge rate-limit path).
        publish_stderr: Option<Vec<u8>>,
        /// When set, the `gh pr list` lookup returns this failure stderr.
        list_stderr: Option<Vec<u8>>,
        /// What `gh --version` prints (attachment support is checked only when
        /// the report references a local image).
        gh_version: String,
        /// What `gh pr create` / `gh pr edit` answer when attachment fails.
        create_failure: Option<String>,
        edit_failure: Option<String>,
    }

    impl Default for ScriptedForge {
        fn default() -> Self {
            Self {
                requests: Mutex::new(Vec::new()),
                listed: "[]".into(),
                remote_head: String::new(),
                remote_url: Some(GITHUB_REMOTE.into()),
                issue_state: "open".into(),
                pull_request_state: "OPEN".into(),
                publish_stderr: None,
                list_stderr: None,
                gh_version: "gh version 2.105.0 (2026-11-17)\n\
                             https://github.com/cli/cli/releases/tag/v2.105.0"
                    .into(),
                create_failure: None,
                edit_failure: None,
            }
        }
            }

    impl ScriptedForge {
        /// One issue as `gh api` answers for it.
        fn issue(&self, number: &str, state: &str) -> Vec<u8> {
            format!(
                r#"{{"number":{number},"state":"{state}","html_url":"https://github.com/acme/zeron/issues/{number}"}}"#
            )
            .into_bytes()
        }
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
                // The checkout: a branch of its own on a remote this test names,
                // whose repository default branch is `main`.
                ("git", ["rev-parse", "--show-toplevel"]) => success(b"/work/checkout\n".to_vec()),
                ("git", ["branch", "--show-current"]) => success(b"feature/x\n".to_vec()),
                (
                    "git",
                    [
                        "rev-parse",
                        "--abbrev-ref",
                        "--symbolic-full-name",
                        "@{upstream}",
                    ],
                ) => failure(),
                ("git", ["config", "--get", "branch.feature/x.remote"]) => match &self.remote_url {
                    Some(_) => success(b"origin\n".to_vec()),
                    None => failure(),
                },
                ("git", ["config", "--get", "remote.pushDefault"]) => failure(),
                ("git", ["remote"]) => match &self.remote_url {
                    Some(_) => success(b"origin\n".to_vec()),
                    None => success(Vec::new()),
                },
                ("git", ["remote", "get-url", "--push", "origin"]) => match &self.remote_url {
                    Some(url) => success(format!("{url}\n")),
                    None => failure(),
                },
                ("git", ["remote", "get-url", "origin"]) => match &self.remote_url {
                    Some(url) => success(format!("{url}\n")),
                    None => failure(),
                },
                (
                    "git",
                    [
                        "symbolic-ref",
                        "--quiet",
                        "--short",
                        "refs/remotes/origin/HEAD",
                    ],
                ) => success(b"origin/main\n".to_vec()),
                ("git", ["rev-parse", "HEAD"]) => success(format!("{HEAD}\n")),
                ("git", ["ls-remote", "--heads", "origin", "feature/x"]) => {
                    success(self.remote_head.clone())
                }
                ("git", ["push", "--set-upstream", "origin", "feature/x"]) => success(Vec::new()),
                // Attachment publishing: the version gate and the two commands
                // that carry `--attach`.
                ("gh", ["--version"]) => success(self.gh_version.clone().into_bytes()),
                ("gh", ["pr", "create", ..]) => match &self.create_failure {
                    Some(stderr) => Ok(ProcessOutput {
                        success: false,
                        stdout: Vec::new(),
                        stderr: stderr.as_bytes().to_vec(),
                        stdout_truncated: false,
                    }),
                    None => success(format!("{PR}\n")),
                },
                ("gh", ["pr", "edit", ..]) => match &self.edit_failure {
                    Some(stderr) => Ok(ProcessOutput {
                        success: false,
                        stdout: Vec::new(),
                        stderr: stderr.as_bytes().to_vec(),
                        stdout_truncated: false,
                    }),
                    None => success(format!("{PR}\n")),
                },
                // The forge: this branch has no pull request, the repository's
                // default branch is `main`, and the write opens one.
                ("gh", ["pr", "list", ..]) => match &self.list_stderr {
                    Some(stderr) => Ok(ProcessOutput {
                        success: false,
                        stdout: Vec::new(),
                        stderr: stderr.clone(),
                        stdout_truncated: false,
                    }),
                    None => success(self.listed.clone()),
                },
                ("gh", ["repo", "view", ..]) => {
                    success(br#"{"defaultBranchRef":{"name":"main"}}"#.to_vec())
                }
                // The merge read (issue #354): `state` alone, which is all the
                // settlement asks of the forge.
                ("gh", ["pr", "view", url, "--json", "state"]) => {
                    assert!(url.starts_with("https://github.com/"), "{url}");
                    success(format!(r#"{{"state":"{}"}}"#, self.pull_request_state))
                }
                // The adoption path's own look at the pull request it found.
                ("gh", ["pr", "view", ..]) => success(b"{}".to_vec()),
                ("gh", ["config", "get", ..]) => failure(),
                ("gh", ["api", "--method", "POST", endpoint, "--input", "-"])
                    if *endpoint == "repos/acme/zeron/pulls" =>
                {
                    match &self.publish_stderr {
                        Some(stderr) => Ok(ProcessOutput {
                            success: false,
                            stdout: Vec::new(),
                            stderr: stderr.clone(),
                            stdout_truncated: false,
                        }),
                        None => success(format!(r#"{{"number":7,"html_url":"{PR}"}}"#)),
                    }
                }
                ("gh", ["api", "--method", "POST", endpoint, "--input", "-"])
                    if *endpoint == "repos/acme/zeron/issues" =>
                {
                    success(format!(r#"{{"number":9,"html_url":"{ISSUE}"}}"#))
                }
                ("gh", ["api", endpoint]) if endpoint.starts_with("repos/acme/zeron/issues/") => {
                    let number = endpoint.rsplit('/').next().unwrap_or_default();
                    success(self.issue(number, &self.issue_state))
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
            references: Vec::new(),
            pull_request: None,
        }
    }

    /// The published pull request, as `gh pr list` answers for the branch.
    fn listed_pull_request() -> String {
        json!([{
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
        .to_string()
    }

    /// The `publish-pr` path from end to end: the branch is pushed, and the
    /// pull request is opened against the repository's default branch with the
    /// run's own text. The URL the forge answers with is what the ledger keeps.
    #[tokio::test]
    async fn a_publish_pushes_the_branch_and_opens_the_pull_request() {
        let runner = Arc::new(ScriptedForge::default());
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
            ran.iter()
                .any(|call| call == "git push --set-upstream origin feature/x"),
            "{ran:?}"
        );
        let posted = runner
            .requests()
            .into_iter()
            .find(|request| request.args.iter().any(|arg| arg == "POST"))
            .expect("the pull request was posted");
        assert_eq!(
            posted.args,
            [
                "api",
                "--method",
                "POST",
                "repos/acme/zeron/pulls",
                "--input",
                "-"
            ]
        );
        let payload: serde_json::Value =
            serde_json::from_slice(posted.stdin.as_deref().unwrap()).unwrap();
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
    /// retried gate finishes instead of writing twice (ADR 0061).
    #[tokio::test]
    async fn a_publish_adopts_the_pull_request_the_branch_already_has() {
        let runner = Arc::new(ScriptedForge {
            listed: listed_pull_request(),
            // The remote already has the run's commit, so there is nothing to
            // push either.
            remote_head: format!("{HEAD}\trefs/heads/feature/x\n"),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner.clone());

        let receipt = forge
            .publish(request(PublishStep::PullRequest))
            .await
            .expect("the existing pull request is adopted");
        assert_eq!(receipt.url, PR);
        assert!(
            receipt.detail.contains("already covered"),
            "{}",
            receipt.detail
        );

        let ran = runner.ran();
        assert!(
            !ran.iter().any(|call| call.starts_with("git push")),
            "the remote is current: {ran:?}"
        );
        assert!(
            !ran.iter().any(|call| call.contains("POST")),
            "nothing is opened when the pull request exists: {ran:?}"
        );
    }

    /// A fix round's commits are pushed before the pull request is adopted
    /// (ADR 0061 §2): the second review and the merge proposal certify the code
    /// the forge actually holds, not the tree the first review saw.
    #[tokio::test]
    async fn a_fix_round_pushes_its_commits_and_adopts_the_same_pull_request() {
        let runner = Arc::new(ScriptedForge {
            listed: listed_pull_request(),
            // The remote is behind: the branch has commits the pull request's
            // head does not.
            remote_head: format!(
                "2222222222222222222222222222222222222222\trefs/heads/feature/x\n"
            ),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner.clone());

        let mut fix = request(PublishStep::PullRequest);
        fix.stage = "fix".into();
        fix.visit = 1;
        let receipt = forge
            .publish(fix)
            .await
            .expect("the fix reaches the pull request");
        assert_eq!(receipt.url, PR, "the same pull request, now current");

        let ran = runner.ran();
        let pushed = ran
            .iter()
            .position(|call| call == "git push --set-upstream origin feature/x");
        let looked_up = ran.iter().position(|call| call.starts_with("gh pr list"));
        assert!(pushed.is_some(), "the fix is pushed: {ran:?}");
        assert!(
            pushed < looked_up,
            "the push comes before the adoption, so the pull request is current: {ran:?}"
        );
        assert!(
            !ran.iter().any(|call| call.contains("POST")),
            "no second pull request is opened: {ran:?}"
        );
    }

    /// A pull request `gh pr list` answers with a given state and head
    /// commit (issue #601's merged-then-moved-past branch).
    fn listed_pull_request_in(state: &str, head_ref_oid: &str) -> String {
        json!([{
            "number": 7,
            "title": "Publish the work",
            "url": PR,
            "state": state,
            "baseRefName": "main",
            "headRefName": "feature/x",
            "headRefOid": head_ref_oid,
            "updatedAt": "2026-11-01T12:00:00Z",
            "isCrossRepository": false,
            "headRepositoryOwner": { "login": "acme" },
        }])
        .to_string()
    }

    /// Issue #601: a fix round pushed new commits to a branch whose pull
    /// request was already merged. That merged pull request cannot carry the
    /// new commits, so `publish-pr` must not adopt it as the run's
    /// publication — it opens a new pull request for the current head
    /// instead. A closed (unmerged) pull request is the same: never adopted.
    #[tokio::test]
    async fn a_publish_does_not_adopt_a_terminal_pull_request_behind_the_head() {
        for (state, head_ref_oid) in [
            ("MERGED", "2222222222222222222222222222222222222222"),
            ("CLOSED", HEAD),
        ] {
            let runner = Arc::new(ScriptedForge {
                listed: listed_pull_request_in(state, head_ref_oid),
                remote_head: format!("{HEAD}\trefs/heads/feature/x\n"),
                ..Default::default()
            });
            let forge = GitHubForge::with_runner(runner.clone());

            let receipt = forge
                .publish(request(PublishStep::PullRequest))
                .await
                .unwrap_or_else(|error| panic!("{state}: {error}"));
            assert!(
                receipt.detail.contains("opened"),
                "{state}: a new pull request is opened, not the terminal one adopted: {}",
                receipt.detail
            );
            assert!(
                !receipt.detail.contains("already covered"),
                "{state}: {}",
                receipt.detail
            );
            let ran = runner.ran();
            assert!(
                ran.iter().any(|call| call.contains("POST") && call.contains("pulls")),
                "{state}: the new pull request was posted: {ran:?}"
            );
        }
    }

    /// Issue #601's resumed gate: the branch head *is* the merged pull
    /// request's head — the work already landed and no new commits exist —
    /// so adoption finishes the step idempotently and nothing is opened.
    #[tokio::test]
    async fn a_publish_adopts_a_merged_pull_request_at_the_head() {
        let runner = Arc::new(ScriptedForge {
            listed: listed_pull_request_in("MERGED", HEAD),
            remote_head: format!("{HEAD}\trefs/heads/feature/x\n"),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner.clone());

        let receipt = forge
            .publish(request(PublishStep::PullRequest))
            .await
            .expect("the merged pull request at the head is adopted");
        assert_eq!(receipt.url, PR);
        assert!(
            receipt.detail.contains("already covered"),
            "{}",
            receipt.detail
        );
        let ran = runner.ran();
        assert!(
            !ran.iter().any(|call| call.contains("POST")),
            "nothing is opened beside the merged pull request: {ran:?}"
        );
    }

    /// Issue #362: `publish-issue` files the run's task as an issue in the
    /// checkout's repository, and the number it answers with is what a
    /// `publish-pr` composes `Closes #n` from.
    #[tokio::test]
    async fn a_publish_issue_files_the_task_and_answers_with_its_number() {
        let runner = Arc::new(ScriptedForge::default());
        let forge = GitHubForge::with_runner(runner.clone());

        let mut issue = request(PublishStep::Issue);
        issue.title = "The rate limiter drops requests".into();
        issue.body = "- it survives a burst\n- the drop is logged\n".into();
        let receipt = forge.publish(issue).await.expect("the issue is filed");
        assert_eq!(receipt.url, ISSUE);
        assert_eq!(receipt.number, Some(9));
        assert!(receipt.detail.contains("filed"), "{}", receipt.detail);

        let posted = runner
            .requests()
            .into_iter()
            .find(|request| request.args.iter().any(|arg| arg == "POST"))
            .expect("the issue was posted");
        assert_eq!(
            posted.args,
            [
                "api",
                "--method",
                "POST",
                "repos/acme/zeron/issues",
                "--input",
                "-"
            ]
        );
        let payload: serde_json::Value =
            serde_json::from_slice(posted.stdin.as_deref().unwrap()).unwrap();
        assert_eq!(
            payload,
            json!({
                "title": "The rate limiter drops requests",
                "body": "- it survives a burst\n- the drop is logged\n",
            })
        );
    }

    /// An issue the run's own text names is adopted rather than duplicated
    /// (issue #362): the person already filed it, so the run works on that one —
    /// read back first, and only an issue in this run's repository counts,
    /// because the pull request that closes it is opened there.
    #[tokio::test]
    async fn a_publish_issue_adopts_the_issue_the_run_already_names() {
        for (spelling, words) in [
            ("a bare number", "Closes #292.\n"),
            ("the short form", "Part of acme/zeron#292.\n"),
            ("the short form in a list", "- acme/zeron#292\n"),
            (
                "the URL",
                "See https://github.com/acme/zeron/issues/292 for the report.\n",
            ),
            ("a zero", "see #0 and #292\n"),
            ("prose", "the fix is in #nope, tracking #292\n"),
        ] {
            let runner = Arc::new(ScriptedForge::default());
            let forge = GitHubForge::with_runner(runner.clone());

            let mut issue = request(PublishStep::Issue);
            issue.title = "The rate limiter drops requests".into();
            // The run's own words are what adoption reads: the engine's body is
            // its composition, and its provenance is not a reference.
            issue.references = vec![words.to_string()];
            let receipt = forge
                .publish(issue)
                .await
                .unwrap_or_else(|error| panic!("{spelling}: {error}"));
            assert_eq!(
                receipt.url, "https://github.com/acme/zeron/issues/292",
                "{spelling}"
            );
            assert_eq!(receipt.number, Some(292), "{spelling}");
            assert!(
                receipt.detail.contains("adopted"),
                "{spelling}: {}",
                receipt.detail
            );
            let ran = runner.ran();
            assert!(
                ran.iter()
                    .any(|call| call == "gh api repos/acme/zeron/issues/292"),
                "{spelling}: the issue is read back: {ran:?}"
            );
            assert!(
                !ran.iter().any(|call| call.contains("POST")),
                "{spelling}: nothing is filed beside it: {ran:?}"
            );
        }
    }

    /// The engine's own composed text is never a reference (issue #362, review
    /// round 1): the first version ended every issue body with a provenance
    /// footer naming `#362`, and adoption read that as a bare reference — so a
    /// run in any repository with an open #362 adopted it and filed nothing.
    /// The fix reads `request.references` (the run's words) and not the composed
    /// title/body, and this test is the one that would have caught it: the body
    /// is produced by the real `issue_text`, not hand-written.
    #[tokio::test]
    async fn a_composed_issue_body_is_never_read_as_a_reference() {
        let runner = Arc::new(ScriptedForge::default());
        let forge = GitHubForge::with_runner(runner.clone());
        let mut run = crate::workflow_publish::started_run(
            &["the rate limiter drops requests", "the drop is logged"],
            None,
        );
        let (title, body) = crate::workflow_publish::issue_text(&run, &development_template());
        // The body carries a number of its own (the engine's provenance), and
        // the test says so rather than assuming it: what must not happen is
        // *adopting* it.
        assert!(
            body.contains("362"),
            "the footer still names the engine's issue: {body}"
        );
        assert!(
            !body.contains("#362"),
            "the footer names it without a bare reference: {body}"
        );

        let mut issue = request(PublishStep::Issue);
        issue.title = title;
        issue.body = body;
        issue.references = run.criteria.clone();
        let receipt = forge.publish(issue).await.expect("an issue is filed");
        assert_eq!(
            receipt.url, ISSUE,
            "the composed body is not the run's words: a new issue is filed"
        );
        assert_eq!(receipt.number, Some(9));
        assert!(!receipt.detail.contains("adopted"), "{}", receipt.detail);
        let ran = runner.ran();
        assert!(
            !ran.iter().any(|call| call.contains("issues/362")),
            "the footer was not read back as an issue: {ran:?}"
        );

        // The two guarantees are independent, so each is checked on its own:
        // even a composed body that *does* carry a bare reference (an older
        // footer, a template's own prose) is not adopted, because adoption
        // reads the run's words and never the engine's text.
        let mut issue = request(PublishStep::Issue);
        issue.title = "The rate limiter drops requests".into();
        issue.body = "a footer that names #362".into();
        issue.references = Vec::new();
        let receipt = forge.publish(issue).await.expect("an issue is filed");
        assert_eq!(
            receipt.number,
            Some(9),
            "the engine's own text is never the run's reference"
        );

        // And the run's own words still adopt, even while the composed body
        // carries a number of its own.
        let runner = Arc::new(ScriptedForge::default());
        let forge = GitHubForge::with_runner(runner.clone());
        run.criteria = vec!["implement #292".into(), "the tests are green".into()];
        let (title, body) = crate::workflow_publish::issue_text(&run, &development_template());
        let mut issue = request(PublishStep::Issue);
        issue.title = title;
        issue.body = body;
        issue.references = run.criteria.clone();
        let receipt = forge.publish(issue).await.expect("the run's issue is adopted");
        assert_eq!(receipt.number, Some(292));
    }

    /// A number that names another repository is not adopted: the pull request
    /// is opened here, so its `Closes` would close nothing.
    #[tokio::test]
    async fn a_reference_to_another_repository_is_not_adopted() {
        let runner = Arc::new(ScriptedForge::default());
        let forge = GitHubForge::with_runner(runner.clone());

        let mut issue = request(PublishStep::Issue);
        issue.title = "Port the parser".into();
        issue.references = vec!["Upstream is other/thing#12, and this is our work.\n".into()];
        let receipt = forge.publish(issue).await.expect("an issue is filed");
        assert_eq!(receipt.url, ISSUE, "a new issue, not someone else's");
        assert_eq!(receipt.number, Some(9));
        let ran = runner.ran();
        assert!(
            !ran.iter().any(|call| call.contains("issues/12")),
            "{ran:?}"
        );
    }

    /// An issue the run names that is not open is a refusal, not an adoption:
    /// filing the work against a closed issue would lose it.
    #[tokio::test]
    async fn a_closed_issue_the_run_names_is_refused() {
        let runner = Arc::new(ScriptedForge {
            issue_state: "closed".into(),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner);

        let mut issue = request(PublishStep::Issue);
        issue.references = vec!["Closes #292.\n".into()];
        let error = forge
            .publish(issue)
            .await
            .expect_err("a closed issue is not adopted");
        assert!(!error.is_unavailable(), "a refusal, not a skip: {error}");
        assert!(error.reason().contains("closed"), "{error}");
    }

    /// A checkout that is a Git repository with no GitHub remote has nowhere to
    /// publish to, which is `Unavailable` — the case `on_unavailable: skip`
    /// forgives — not a refusal (ADR 0061 §5). Each of the three ways a remote
    /// can name no GitHub repository is checked, because getting this wrong
    /// makes the bundled `development` refuse `implement → review` for every
    /// mirror, GitLab checkout or aliased SSH remote.
    #[tokio::test]
    async fn a_checkout_whose_remote_is_not_github_has_nowhere_to_publish_to() {
        for (case, remote) in [
            ("a local path", Some("/tmp/nowhere.git".to_string())),
            ("no remote at all", None),
            (
                "another host",
                Some("git@gitlab.com:acme/zeron.git".to_string()),
            ),
        ] {
            let runner = Arc::new(ScriptedForge {
                remote_url: remote,
                ..Default::default()
            });
            let forge = GitHubForge::with_runner(runner.clone());

            let error = forge
                .publish(request(PublishStep::PullRequest))
                .await
                .expect_err(&format!("{case} is nowhere to publish to"));
            assert!(error.is_unavailable(), "{case}: {error}");
            let ran = runner.ran();
            assert!(
                !ran.iter().any(|call| call.starts_with("git push")),
                "{case}: nothing is pushed: {ran:?}"
            );
            assert!(
                !ran.iter()
                    .any(|call| call.starts_with("gh ") && !call.starts_with("gh config")),
                "{case}: the forge is never asked: {ran:?}"
            );
        }
    }

    /// The pull request's `state` is what the person's merge reads (issue
    /// #354): `gh pr view` answers `MERGED` once it landed, and the answer is
    /// the one the settlement acts on. Anything else — open, closed unmerged —
    /// is not a decision to finish, so the run keeps waiting.
    #[tokio::test]
    async fn a_pull_request_the_person_merged_reads_as_merged() {
        for (state, merged) in [("MERGED", true), ("OPEN", false), ("CLOSED", false)] {
            let runner = Arc::new(ScriptedForge {
                listed: listed_pull_request(),
                pull_request_state: state.into(),
                ..Default::default()
            });
            let forge = GitHubForge::with_runner(runner.clone());
            assert_eq!(
                forge
                    .pull_request_merged(PR)
                    .await
                    .expect("the forge is asked"),
                merged,
                "{state} is merged={merged}"
            );
            let ran = runner.ran();
            assert!(
                ran.iter().any(|call| call.starts_with("gh pr view")),
                "the answer comes from the pull request itself: {ran:?}"
            );
        }
    }

    /// A forge that cannot answer leaves the run waiting (issue #354): the
    /// trait's default is `Unavailable`, which is the same "cannot read it" a
    /// non-GitHub provider or a signed-out `gh` produces.
    #[tokio::test]
    async fn a_forge_that_cannot_read_the_pull_request_says_so() {
        struct Blind;
        #[async_trait]
        impl ForgePublisher for Blind {
            async fn publish(
                &self,
                _request: PublishRequest,
            ) -> Result<PublishReceipt, PublishFailure> {
                Err(PublishFailure::Unavailable("no forge".into()))
            }
        }
        let error = Blind
            .pull_request_merged(PR)
            .await
            .expect_err("a forge that cannot read it says so");
        assert!(error.is_unavailable(), "{error}");
    }



    /// Issue #911: a rate limit on the first lookup (`gh pr list`) carries its
    /// Retry-After window through to `PublishFailure::RateLimited`; losing it
    /// would turn a multi-minute window into the short default backoff.
    #[tokio::test]
    async fn a_lookup_rate_limit_carries_its_retry_after() {
        use std::time::Duration;
        for (stderr, expected) in [
            (
                b"gh: API rate limit exceeded; Retry-After: 3000".to_vec(),
                Duration::from_secs(3000),
            ),
            (
                b"gh: HTTP 429 Too Many Requests (Retry-After: 120)".to_vec(),
                Duration::from_secs(120),
            ),
            (
                b"You have triggered an abuse detection mechanism. Retry-After: 60".to_vec(),
                Duration::from_secs(60),
            ),
        ] {
            let runner = Arc::new(ScriptedForge {
                list_stderr: Some(stderr.clone()),
                ..Default::default()
            });
            let forge = GitHubForge::with_runner(runner);
            let failure = forge
                .publish(request(PublishStep::PullRequest))
                .await
                .expect_err("the lookup was refused");
            match failure {
                PublishFailure::RateLimited {
                    reason,
                    retry_after,
                } => {
                    assert_eq!(retry_after, Some(expected), "{stderr:?}");
                    assert!(
                        reason.contains(&expected.as_secs().to_string()),
                        "the window stays readable in the reason: {reason}"
                    );
                }
                other => panic!("expected a rate-limit failure, got {other:?}"),
            }
        }
    }

    /// Issue #911: the real `GitHubForge` publish path turns a POST 429 into
    /// `PublishFailure::RateLimited` carrying the Retry-After window from raw
    /// stderr, instead of collapsing it to a permanent `Failed`.
    #[tokio::test]
    async fn a_real_forge_publish_rate_limit_carries_its_retry_after() {
        use std::time::Duration;
        for (stderr, expected) in [
            (
                b"gh: HTTP 429 Too Many Requests (Retry-After: 120)".to_vec(),
                Duration::from_secs(120),
            ),
            (
                b"You have triggered an abuse detection mechanism. Retry-After: 60".to_vec(),
                Duration::from_secs(60),
            ),
        ] {
            let runner = Arc::new(ScriptedForge {
                publish_stderr: Some(stderr.clone()),
                ..Default::default()
            });
            let forge = GitHubForge::with_runner(runner);
            let failure = forge
                .publish(request(PublishStep::PullRequest))
                .await
                .expect_err("the forge refused the pull request");
            match failure {
                PublishFailure::RateLimited {
                    reason,
                    retry_after,
                } => {
                    assert_eq!(retry_after, Some(expected));
                    assert!(
                        reason.contains("rate limit") || reason.contains("HTTP 429"),
                        "{reason}"
                    );
                }
                other => panic!("expected a rate-limit failure, got {other:?}"),
            }
        }
    }

    /// Issue #911: a real `gh` rate-limit refusal keeps its raw stderr long
    /// enough to classify 429 / abuse detection and read the Retry-After window
    /// into the structured failure — the enum's Display alone would lose both.
    #[test]
    fn a_real_forge_rate_limit_refusal_keeps_the_window() {
        use std::time::Duration;
        let context = "`repos/acme/zeron/pulls` refused the pull request".to_string();
        for (stderr, expected) in [
            (
                "gh: HTTP 429 Too Many Requests (Retry-After: 120)",
                Some(Duration::from_secs(120)),
            ),
            (
                "You have triggered an abuse detection mechanism. Retry-After: 60",
                Some(Duration::from_secs(60)),
            ),
            (
                "API rate limit exceeded; Retry-After: 7200",
                Some(Duration::from_secs(7200)),
            ),
            ("HTTP 429 Too Many Requests", None),
        ] {
            let failure = refusal_failure(context.clone(), stderr.as_bytes());
            assert!(
                matches!(failure, PublishFailure::RateLimited { .. }),
                "{stderr}: {failure:?}"
            );
            assert!(
                failure.reason().contains(stderr).then_some(()).is_some()
                    || failure.reason().contains("rate limit"),
                "the raw refusal is kept for diagnosis: {}",
                failure.reason()
            );
            assert_eq!(
                crate::workflow_publish::rate_limit_retry_after(&failure, chrono::Utc::now()),
                Some(expected),
                "{stderr}"
            );
        }
        let permanent = refusal_failure(
            context,
            b"not logged into any GitHub hosts; run gh auth login",
        );
        assert!(
            matches!(permanent, PublishFailure::Failed(_)),
            "an auth refusal stays permanent: {permanent:?}"
        );
        assert!(
            permanent.reason().contains("not logged into any GitHub hosts"),
            "the raw refusal is kept: {}",
            permanent.reason()
        );
    }

    fn write_png(path: &Path) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, b"\x89PNG\r\n\x1a\nreport image").unwrap();
    }

    fn image_request(cwd: &Path, body: &str) -> PublishRequest {
        let mut pull = request(PublishStep::PullRequest);
        pull.cwd = Some(cwd.to_path_buf());
        pull.body = body.to_string();
        pull
    }

    fn attached_paths(request: &ProcessRequest) -> Vec<&str> {
        request
            .args
            .windows(2)
            .filter(|pair| pair[0] == "--attach")
            .map(|pair| pair[1].as_str())
            .collect()
    }

    /// A report's safe local image references reach the pull request body and
    /// are uploaded with `gh pr create --attach`, so the local paths are
    /// rewritten to the forge's asset URLs instead of being published broken.
    #[tokio::test]
    async fn report_images_are_attached_when_the_pull_request_is_created() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_png(&root.join("shots/before.png"));
        let after = root.join("shots/after.png");
        write_png(&after);
        let body = format!(
            "## Report\n\n![Before](./shots/before.png)\n![After]({})\n",
            after.display()
        );
        let runner = Arc::new(ScriptedForge::default());
        let forge = GitHubForge::with_runner(runner.clone());

        let receipt = forge
            .publish(image_request(root, &body))
            .await
            .expect("the images are attached");
        assert_eq!(receipt.url, PR);
        assert!(receipt.detail.contains("opened"), "{}", receipt.detail);
        assert!(
            receipt.detail.contains("2 attached image"),
            "{}",
            receipt.detail
        );

        let requests = runner.requests();
        let created = requests
            .iter()
            .find(|request| request.args.starts_with(&["pr".into(), "create".into()]))
            .expect("gh pr create was used");
        assert_eq!(created.cwd.as_deref(), Some(root));
        assert_eq!(
            attached_paths(created),
            vec!["./shots/before.png", after.to_str().unwrap()]
        );
        let body_arg = created
            .args
            .windows(2)
            .find(|pair| pair[0] == "--body")
            .map(|pair| pair[1].as_str())
            .unwrap();
        assert!(
            body_arg.contains("![Before](./shots/before.png)"),
            "{body_arg}"
        );
        assert!(body_arg.contains("![After]("), "{body_arg}");
        assert!(
            runner.ran().iter().any(|call| call == "gh --version"),
            "the version gate ran: {:?}",
            runner.ran()
        );
        assert!(
            !runner
                .ran()
                .iter()
                .any(|call| call.contains("api --method POST repos/acme/zeron/pulls")),
            "the API path is not also used: {:?}",
            runner.ran()
        );
    }

    /// Unsafe references — outside the worktree, a symlink, missing, a non-image
    /// file (even with an image suffix), a URL — are never handed to `--attach`.
    #[tokio::test]
    async fn unsafe_report_images_are_not_attached() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let outside_dir = tempfile::tempdir().unwrap();
        let outside = outside_dir.path().join("outside.png");
        write_png(&outside);
        write_png(&root.join("real.png"));
        std::fs::write(root.join("fake.png"), b"not an image").unwrap();
        std::fs::write(root.join("notes.txt"), b"plain text").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(root.join("real.png"), root.join("link.png")).unwrap();
            std::os::unix::fs::symlink(&outside, root.join("link-out.png")).unwrap();
        }
        let body = format!(
            "![outside]({})\n![missing](missing.png)\n![fake](fake.png)\n\
             ![text](notes.txt)\n![traversal](../outside.png)\n![remote](https://example.com/a.png)\n\
             ![symlink](link.png)\n![symlink out](link-out.png)\n",
            outside.display()
        );
        let runner = Arc::new(ScriptedForge::default());
        let forge = GitHubForge::with_runner(runner.clone());

        let receipt = forge
            .publish(image_request(root, &body))
            .await
            .expect("no safe image means the existing path");
        assert_eq!(receipt.url, PR);
        let ran = runner.ran();
        assert!(
            !ran.iter().any(|call| call.contains("--attach")),
            "nothing unsafe is attached: {ran:?}"
        );
        assert!(
            !ran.iter().any(|call| call == "gh --version"),
            "no attachment means no version check: {ran:?}"
        );
        assert!(
            ran.iter()
                .any(|call| call.contains("POST") && call.contains("pulls")),
            "the existing gh api path still opens the pull request: {ran:?}"
        );

        // Mixed valid and unsafe references: only the safe file is attached.
        let mixed_body = format!("![good](real.png)\n![bad](fake.png)\n");
        let runner = Arc::new(ScriptedForge::default());
        let forge = GitHubForge::with_runner(runner.clone());
        forge
            .publish(image_request(root, &mixed_body))
            .await
            .expect("the safe image is attached");
        let created = runner
            .requests()
            .into_iter()
            .find(|request| request.args.starts_with(&["pr".into(), "create".into()]))
            .expect("gh pr create was used for the safe image");
        assert_eq!(attached_paths(&created), vec!["real.png"]);
    }

    /// An existing pull request is updated with `gh pr edit --attach` (its body
    /// carries the report image references so gh rewrites them), not re-opened;
    /// with no images the adoption stays the unchanged no-op.
    #[tokio::test]
    async fn report_images_update_an_existing_pull_request_with_gh_pr_edit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_png(&root.join("shots/before.png"));
        let runner = Arc::new(ScriptedForge {
            listed: listed_pull_request(),
            remote_head: format!("{HEAD}\trefs/heads/feature/x\n"),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner.clone());

        let receipt = forge
            .publish(image_request(root, "![Before](shots/before.png)\n"))
            .await
            .expect("the existing pull request is updated");
        assert_eq!(receipt.url, PR);
        assert!(
            receipt.detail.contains("already covered"),
            "{}",
            receipt.detail
        );
        assert!(
            receipt.detail.contains("updated with 1 attached image"),
            "{}",
            receipt.detail
        );
        let requests = runner.requests();
        let edited = requests
            .iter()
            .find(|request| request.args.starts_with(&["pr".into(), "edit".into()]))
            .expect("gh pr edit was used");
        assert_eq!(&edited.args[..3], ["pr", "edit", PR]);
        assert_eq!(attached_paths(edited), vec!["shots/before.png"]);
        assert!(
            !runner.ran().iter().any(|call| call.contains("pr create")
                || call.contains("api --method POST repos/acme/zeron/pulls")),
            "no second pull request is opened: {:?}",
            runner.ran()
        );
    }

    /// `gh` older than v2.99.0 has no `--attach`: a report with images is a
    /// refusal naming the requirement rather than a silent drop; a report with
    /// no images never asks the version and keeps working on old `gh`.
    #[tokio::test]
    async fn an_old_gh_refuses_attachments_explicitly() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_png(&root.join("shot.png"));
        let runner = Arc::new(ScriptedForge {
            gh_version: "gh version 2.98.3 (2025-01-01)".into(),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner.clone());

        let error = forge
            .publish(image_request(root, "![shot](shot.png)\n"))
            .await
            .expect_err("old gh cannot attach");
        assert!(!error.is_unavailable(), "a refusal, not a skip: {error}");
        assert!(error.reason().contains("2.98.3"), "{error}");
        assert!(error.reason().contains("2.99.0"), "{error}");
        assert!(error.reason().contains("--attach"), "{error}");
        let ran = runner.ran();
        assert!(ran.iter().any(|call| call == "gh --version"), "{ran:?}");
        assert!(
            !ran.iter().any(|call| call.contains("pr create")
                || call.contains("pr edit")
                || call.contains("--attach")),
            "nothing is attached or opened: {ran:?}"
        );

        // v2.99.0 is the boundary that supports `--attach`.
        let runner = Arc::new(ScriptedForge {
            gh_version: "gh version 2.99.0 (2026-01-01)".into(),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner.clone());
        forge
            .publish(image_request(root, "![shot](shot.png)\n"))
            .await
            .expect("2.99.0 supports --attach");

        // Without images, an old gh still publishes through the existing path.
        let runner = Arc::new(ScriptedForge {
            gh_version: "gh version 2.0.0 (2020-01-01)".into(),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner.clone());
        forge
            .publish(image_request(root, "no images here\n"))
            .await
            .expect("no images needs no --attach");
        assert!(
            !runner.ran().iter().any(|call| call == "gh --version"),
            "the version is not consulted without images: {:?}",
            runner.ran()
        );
    }

    /// A failed `--attach` upload is a refusal that names the attachment, never
    /// a published pull request that silently lost its images.
    #[tokio::test]
    async fn an_attachment_upload_failure_is_a_refusal() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_png(&root.join("shot.png"));

        let runner = Arc::new(ScriptedForge {
            create_failure: Some("HTTP 422: failed to upload attachment".into()),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner.clone());
        let error = forge
            .publish(image_request(root, "![shot](shot.png)\n"))
            .await
            .expect_err("a failed attachment refuses the publish");
        assert!(!error.is_unavailable(), "{error}");
        assert!(error.reason().contains("gh pr create"), "{error}");
        assert!(error.reason().contains("local images"), "{error}");

        let runner = Arc::new(ScriptedForge {
            listed: listed_pull_request(),
            remote_head: format!("{HEAD}\trefs/heads/feature/x\n"),
            edit_failure: Some("HTTP 422: failed to upload attachment".into()),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner.clone());
        let error = forge
            .publish(image_request(root, "![shot](shot.png)\n"))
            .await
            .expect_err("a failed edit attachment refuses the publish");
        assert!(!error.is_unavailable(), "{error}");
        assert!(error.reason().contains("gh pr edit"), "{error}");
        assert!(error.reason().contains("local images"), "{error}");
    }

    /// A merged pull request whose head is the branch's head is already the
    /// work's record: adoption stays the idempotent no-op even when the report
    /// references images, because a merged pull request cannot be edited.
    #[tokio::test]
    async fn a_merged_pull_request_at_the_head_is_adopted_without_editing_images() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_png(&root.join("shot.png"));
        let runner = Arc::new(ScriptedForge {
            listed: listed_pull_request_in("MERGED", HEAD),
            remote_head: format!("{HEAD}\trefs/heads/feature/x\n"),
            ..Default::default()
        });
        let forge = GitHubForge::with_runner(runner.clone());
        let receipt = forge
            .publish(image_request(root, "![shot](shot.png)\n"))
            .await
            .expect("the merged pull request is adopted");
        assert!(receipt.detail.contains("already covered"), "{}", receipt.detail);
        assert!(
            !runner
                .ran()
                .iter()
                .any(|call| call.contains("pr edit") || call.contains("pr create")),
            "a merged pull request is not edited: {:?}",
            runner.ran()
        );
    }

    /// Run `git` in `dir` for the local-integration tests and answer its
    /// trimmed stdout, panicking with both streams when Git refuses.
    fn local_git(dir: &Path, args: &[&str]) -> String {
        let output = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?} failed:\n{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }

    /// A local bare remote and a checkout on `feature/x`, with `main` already
    /// pushed and `feature/x` one commit ahead of it.
    struct LocalRepo {
        _dir: tempfile::TempDir,
        remote: std::path::PathBuf,
        work: std::path::PathBuf,
    }

    impl LocalRepo {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let remote = dir.path().join("remote.git");
            let work = dir.path().join("work");
            std::fs::create_dir_all(&work).unwrap();
            let bare = std::process::Command::new("git")
                .args(["init", "--bare"])
                .arg(&remote)
                .output()
                .expect("git init --bare runs");
            assert!(bare.status.success(), "bare remote initializes");
            // The bare remote's HEAD names `main` even when the runner's
            // global init.defaultBranch is `master`: clones below check it out.
            local_git(&remote, &["symbolic-ref", "HEAD", "refs/heads/main"]);
            let init = std::process::Command::new("git")
                .args(["init", "-b", "main"])
                .arg(&work)
                .output()
                .expect("git init runs");
            assert!(init.status.success(), "work checkout initializes");
            local_git(&work, &["config", "user.email", "test@example.com"]);
            local_git(&work, &["config", "user.name", "Test"]);
            // Keep the fixture's bytes LF on every platform; a runner's
            // global core.autocrlf must not change what a checkout reads.
            local_git(&work, &["config", "core.autocrlf", "false"]);
            std::fs::write(work.join("file.txt"), "base\n").unwrap();
            local_git(&work, &["add", "."]);
            local_git(&work, &["commit", "-m", "base"]);
            local_git(
                &work,
                &["remote", "add", "origin", remote.to_str().unwrap()],
            );
            local_git(&work, &["push", "-u", "origin", "main"]);
            local_git(
                &work,
                &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"],
            );
            local_git(&work, &["checkout", "-b", "feature/x"]);
            std::fs::write(work.join("file.txt"), "feature\n").unwrap();
            local_git(&work, &["commit", "-am", "feature"]);
            Self {
                _dir: dir,
                remote,
                work,
            }
        }

        fn advance_main_elsewhere(&self, file: &str, content: &str) {
            let other = self._dir.path().join("other");
            let clone = std::process::Command::new("git")
                .args(["clone", "-b", "main", self.remote.to_str().unwrap()])
                .arg(&other)
                .output()
                .expect("git clone runs");
            assert!(clone.status.success(), "other clone succeeds");
            local_git(&other, &["config", "user.email", "other@example.com"]);
            local_git(&other, &["config", "user.name", "Other"]);
            local_git(&other, &["config", "core.autocrlf", "false"]);
            std::fs::write(other.join(file), content).unwrap();
            local_git(&other, &["add", file]);
            local_git(&other, &["commit", "-m", "concurrent change"]);
            local_git(&other, &["push", "origin", "main"]);
        }

        fn request(&self) -> LocalIntegrationRequest {
            LocalIntegrationRequest {
                cwd: Some(self.work.clone()),
                run_id: "run-1".into(),
                workflow: "development".into(),
                stage: "merge".into(),
                visit: 1,
            }
        }
    }

    /// Issue #1146: local integration rebases onto the base and fast-forward
    /// pushes with no pull request; a second call is an idempotent receipt.
    #[tokio::test]
    async fn local_integration_rebases_and_fast_forwards_the_base_branch() {
        let repo = LocalRepo::new();
        let forge = GitHubForge::new();
        let receipt = forge
            .integrate_local(repo.request())
            .await
            .expect("the work integrates locally");
        assert!(receipt.detail.contains("rebased"), "{}", receipt.detail);
        assert!(
            receipt.detail.contains("fast-forward pushed"),
            "{}",
            receipt.detail
        );
        assert!(
            receipt.url.starts_with("local:origin/main@"),
            "{}",
            receipt.url
        );
        let feature = local_git(&repo.work, &["rev-parse", "HEAD"]);
        assert_eq!(receipt.head_oid.as_deref(), Some(feature.as_str()));
        assert_eq!(
            local_git(&repo.remote, &["rev-parse", "refs/heads/main"]),
            feature,
            "the remote's main is the rebased feature commit"
        );
        assert_eq!(
            std::fs::read_to_string(repo.work.join("file.txt")).unwrap(),
            "feature\n"
        );

        let again = forge
            .integrate_local(repo.request())
            .await
            .expect("an already-integrated branch is the receipt");
        assert!(
            again.detail.contains("already contained"),
            "{}",
            again.detail
        );
        assert_eq!(
            local_git(&repo.remote, &["rev-parse", "refs/heads/main"]),
            feature,
            "no second commit was pushed"
        );
    }

    /// Issue #1146's simple merge queue: a concurrently advanced base is
    /// fetched, rebased onto, and both changes land by fast-forward push.
    #[tokio::test]
    async fn local_integration_rebases_onto_a_concurrently_advanced_base() {
        let repo = LocalRepo::new();
        repo.advance_main_elsewhere("other.txt", "other\n");
        let forge = GitHubForge::new();
        let receipt = forge
            .integrate_local(repo.request())
            .await
            .expect("the work rebases onto the moved base");
        assert!(receipt.detail.contains("rebased"), "{}", receipt.detail);
        let feature = local_git(&repo.work, &["rev-parse", "HEAD"]);
        assert_eq!(
            local_git(&repo.remote, &["rev-parse", "refs/heads/main"]),
            feature
        );
        assert_eq!(
            std::fs::read_to_string(repo.work.join("other.txt")).unwrap(),
            "other\n",
            "the concurrent change is in the rebased branch"
        );
        assert_eq!(
            local_git(&repo.work, &["log", "--format=%s", "-2"]),
            "feature\nconcurrent change"
        );
    }

    /// A rebase conflict refuses the move with the rebase aborted, leaving the
    /// work branch usable for the fix round instead of half-rebased.
    #[tokio::test]
    async fn local_integration_refuses_a_conflict_and_aborts_the_rebase() {
        let repo = LocalRepo::new();
        repo.advance_main_elsewhere("file.txt", "other\n");
        let forge = GitHubForge::new();
        let before = local_git(&repo.work, &["rev-parse", "HEAD"]);
        let error = forge
            .integrate_local(repo.request())
            .await
            .expect_err("a conflicting rebase refuses the move");
        assert!(!error.is_unavailable(), "a conflict is a failure: {error}");
        assert!(
            error.reason().contains("conflict") && error.reason().contains("aborted"),
            "{}",
            error.reason()
        );
        assert_eq!(
            local_git(&repo.work, &["rev-parse", "HEAD"]),
            before,
            "the work branch is back on its own commit"
        );
        assert_eq!(
            local_git(&repo.work, &["status", "--porcelain"]),
            "",
            "the worktree is clean after the abort"
        );
        assert_eq!(
            std::fs::read_to_string(repo.work.join("file.txt")).unwrap(),
            "feature\n"
        );
        assert_ne!(
            local_git(&repo.remote, &["rev-parse", "refs/heads/main"]),
            before,
            "nothing conflicting was pushed"
        );
    }

    /// A checkout with no remote has nowhere to fast-forward the integrated
    /// branch to: `Unavailable`, so the template's policy decides.
    #[tokio::test]
    async fn local_integration_without_a_remote_has_nowhere_to_land() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("solo");
        std::fs::create_dir_all(&work).unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .arg(&work)
            .output()
            .expect("git init runs");
        assert!(init.status.success());
        local_git(&work, &["config", "user.email", "test@example.com"]);
        local_git(&work, &["config", "user.name", "Test"]);
        std::fs::write(work.join("file.txt"), "base\n").unwrap();
        local_git(&work, &["add", "."]);
        local_git(&work, &["commit", "-m", "base"]);
        let request = LocalIntegrationRequest {
            cwd: Some(work),
            run_id: "run-1".into(),
            workflow: "development".into(),
            stage: "merge".into(),
            visit: 1,
        };
        let error = GitHubForge::new()
            .integrate_local(request)
            .await
            .expect_err("there is nowhere to push");
        assert!(error.is_unavailable(), "{error}");
        assert!(error.reason().contains("remote"), "{}", error.reason());
    }
}
