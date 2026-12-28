//! Whether there is a newer version. The UI asks (`components/runtime/UpdateNotice.tsx`) and shows a
//! notice; downloading and installing is up to the user.

use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::server::Server;

/// GitHub's address of the latest release, `https://api.github.com/repos/<owner>/<name>/releases/latest`.
/// Builds without one never ask. The repository has to be public.
const RELEASE_URL: Option<&str> = option_env!("PRESENTON_RELEASE_URL");
const TIMEOUT: Duration = Duration::from_secs(20);

/// GitHub's description of a release. Drafts and pre-releases are never the latest.
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    html_url: String,
}

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Update {
    version: String,
    /// The release's page.
    url: String,
}

/// The newer version, if there is one; an error when it could not be found out.
#[tauri::command]
#[allow(clippy::needless_pass_by_value)] // as Tauri passes them
pub async fn newer_version(app: AppHandle, server: State<'_, Server>) -> Result<Option<Update>, String> {
    let Some(url) = RELEASE_URL.filter(|url| !url.is_empty()) else { return Ok(None) };
    // GitHub refuses requests without a user agent. Nothing about the user or the installed version is sent.
    let request = server.state.http.get(url).header("user-agent", "Presenton").timeout(TIMEOUT);
    let answer = async { request.send().await?.error_for_status()?.json::<Release>().await }.await;
    match answer {
        Ok(release) => Ok(newer(&app.package_info().version, release)),
        Err(e) => {
            tracing::info!("asking for new versions: {e}");
            Err(e.to_string())
        }
    }
}

fn newer(current: &Version, release: Release) -> Option<Update> {
    let version = Version::parse(release.tag_name.trim_start_matches('v')).ok()?;
    let is_newer = version.cmp_precedence(current).is_gt();
    (is_newer && release.html_url.starts_with("https://")).then(|| Update { version: version.to_string(), url: release.html_url })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_newer_releases_count() {
        let newer = |tag: &str, url: &str| newer(&Version::new(0, 9, 0), Release { tag_name: tag.into(), html_url: url.into() }).map(|u| u.version);
        let page = "https://github.com/o/r/releases/tag/x";
        assert_eq!(newer("v0.10.0", page).as_deref(), Some("0.10.0"));
        assert_eq!(newer("1.0.0", page).as_deref(), Some("1.0.0"));
        for tag in ["v0.9.0", "0.9.0+build.2", "v0.9.0-beta.1", "v0.8.9", "nightly", ""] {
            assert_eq!(newer(tag, page), None, "{tag}");
        }
        assert_eq!(newer("v1.0.0", "file:///etc/passwd"), None);
    }
}
