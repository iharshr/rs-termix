//! Only the official device sign-in provisions a repository. No workspace
//! data, tokens, passphrases or arbitrary target names enter the create body.
use super::{Inner, LOGIN_REQUIRED, Session, auth, cli};
use crate::github_sync::{Github, bounded_json};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Method, StatusCode};
use serde_json::json;

const INSTALL: &str = "GitHub needs permission to access rs-termix-config. Install or configure rs-termix-sync for only that private repository, then retry setup.";
const CREATE: &str = "GitHub did not allow automatic creation. If rs-termix-config is missing, create it as private with a README. Install rs-termix-sync for only that repository, then retry setup.";
const OAUTH_SETUP: &str = "GitHub could not provision your private rs-termix-config repository. Check your OAuth access and account limits, then retry setup or sign out and choose restricted access.";

impl Inner {
    // Returning from GitHub must never trigger another create request.
    pub(super) async fn check_install(&self, session: &mut Session) -> Result<()> {
        let github = self.github(session).await?;
        let access = session.access.as_ref().context(LOGIN_REQUIRED)?;
        ensure!(
            access.managed() && !access.oauth(),
            "No GitHub App installation to check."
        );
        let repo = access.personal_repo()?;
        if let Some(data) = github.private_repo(&repo).await? {
            access.verify_owner(&repo, &data)?;
            ensure!(data["permissions"]["push"] != false, INSTALL);
            self.ready(&repo, "Found");
        }
        Ok(())
    }
    pub(super) async fn setup_repository(
        &self,
        session: &mut Session,
        use_cli: bool,
    ) -> Result<()> {
        let github = self.github(session).await?;
        let access = session.access.as_mut().context(LOGIN_REQUIRED)?;
        ensure!(
            access.managed(),
            "This sign-in uses an existing repository."
        );
        let repo = access.personal_repo()?;
        {
            let mut v = self.view();
            v.repo = repo.clone();
            v.needs_setup = true;
            v.detail = format!("Checking {repo}…");
        }
        let (result, repo_id) = if let Some(data) = github.private_repo(&repo).await? {
            let repo_id = access.verify_owner(&repo, &data)?;
            ensure!(data["permissions"]["push"] != false, INSTALL);
            ("Found", repo_id)
        } else {
            #[cfg(test)]
            ensure!(
                github.test_branch.is_none(),
                "Live tests require an existing private repository."
            );
            ensure!(
                !self.store.has_sync_base(&repo).await?,
                "This device previously synced here. Restore access or recover the original private repository before continuing."
            );
            match create_private(&github, access, &repo).await? {
                Some(result) => result,
                None if access.oauth() => bail!(OAUTH_SETUP),
                None if use_cli => {
                    cli::create(&access.login, access.user_id).await?;
                    self.view().detail = format!(
                        "Created private repository {repo} with GitHub CLI. Install rs-termix-sync for this repository to finish. Your workspace is still local."
                    );
                    return Ok(());
                }
                None => bail!(CREATE),
            }
        };
        if access.oauth() {
            access.repo_id = Some(repo_id);
        }
        self.ready(&repo, result);
        Ok(())
    }
    fn ready(&self, repo: &str, result: &str) {
        let mut v = self.view();
        v.needs_setup = false;
        v.detail = format!(
            "{result} private repository {repo}. Enter your encryption passphrase to review changes. No workspace data uploaded."
        );
    }
}

async fn create_private(
    github: &Github,
    access: &auth::Access,
    repo: &str,
) -> Result<Option<(&'static str, u64)>> {
    let response = github
        .request(Method::POST, "user/repos")
        .json(&json!({
            "name": auth::REPO_NAME,
            "private": true,
            "auto_init": true,
            "has_issues": false,
            "has_wiki": false,
            "has_projects": false
        }))
        .send()
        .await
        .context("Repository creation outcome unknown. Retry setup to check GitHub.")?;
    let id = match response.status() {
        StatusCode::CREATED => {
            let data = bounded_json(response).await?;
            Some(access.verify_owner(repo, &data)?)
        }
        // A concurrent sign-in may have won creation, or GitHub may hide a
        // private repository outside this installation. Never change visibility.
        StatusCode::UNPROCESSABLE_ENTITY | StatusCode::CONFLICT => None,
        StatusCode::FORBIDDEN | StatusCode::NOT_FOUND => return Ok(None),
        _ => bail!("GitHub could not create the private repository. Check access and retry setup."),
    };
    let data = github
        .private_repo(repo)
        .await?
        .context(if access.oauth() { OAUTH_SETUP } else { INSTALL })?;
    let observed = access.verify_owner(repo, &data)?;
    ensure!(
        id.is_none_or(|id| observed == id),
        "The repository changed during setup. Check GitHub and retry."
    );
    ensure!(data["permissions"]["push"] != false, INSTALL);
    Ok(Some((
        if id.is_some() { "Created" } else { "Found" },
        observed,
    )))
}
