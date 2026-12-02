use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use semver::Version;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State, Url, ipc::Channel};
use tauri_plugin_updater::{Update, UpdaterExt};

use crate::{app::AppContext, config::UpdateChannel, error::AppError};

const UPDATE_REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Published releases including prereleases, which `releases/latest` never returns.
const RELEASES_API_URL: &str =
    "https://api.github.com/repos/2doright/airslate-pc-server/releases?per_page=30";
const UPDATE_MANIFEST_ASSET: &str = "latest.json";
const RELEASES_USER_AGENT: &str = concat!("airslate-pc-server/", env!("CARGO_PKG_VERSION"));

/// The update found by the latest check; installing it never repeats the check.
#[derive(Default)]
pub struct PendingUpdate {
    update: Mutex<Option<Update>>,
}

impl PendingUpdate {
    fn replace(&self, update: Option<Update>) -> Result<(), AppError> {
        *self.lock()? = update;
        Ok(())
    }

    fn current(&self) -> Result<Update, AppError> {
        self.lock()?.clone().ok_or(AppError::NoPendingUpdate)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Option<Update>>, AppError> {
        self.update
            .lock()
            .map_err(|_| AppError::StatePoisoned("pending update"))
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateDto {
    pub current_version: String,
    pub version: String,
    pub notes: String,
}

impl From<&Update> for AppUpdateDto {
    fn from(update: &Update) -> Self {
        Self {
            current_version: update.current_version.clone(),
            version: update.version.clone(),
            notes: update.body.clone().unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateDownloadProgress {
    pub downloaded_bytes: u64,
    pub content_length: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct PublishedRelease {
    tag_name: String,
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: Url,
}

#[tauri::command]
pub async fn check_app_update(
    app: AppHandle,
    context: State<'_, AppContext>,
    pending: State<'_, PendingUpdate>,
) -> Result<Option<AppUpdateDto>, String> {
    let channel = context
        .runtime
        .config_snapshot()
        .map_err(error_message)?
        .update_channel;
    let update = find_update(&app, channel).await.map_err(error_message)?;
    let dto = update.as_ref().map(AppUpdateDto::from);
    pending.replace(update).map_err(error_message)?;
    Ok(dto)
}

#[tauri::command]
pub async fn install_app_update(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
    on_progress: Channel<UpdateDownloadProgress>,
) -> Result<(), String> {
    let update = pending.current().map_err(error_message)?;
    let mut downloaded_bytes = 0_u64;
    update
        .download_and_install(
            |chunk_length, content_length| {
                downloaded_bytes += chunk_length as u64;
                if let Err(error) = on_progress.send(UpdateDownloadProgress {
                    downloaded_bytes,
                    content_length,
                }) {
                    tracing::warn!(error = %error, "update download progress delivery failed");
                }
            },
            || {},
        )
        .await
        .map_err(|error| error_message(AppError::from(error)))?;
    app.restart()
}

async fn find_update(app: &AppHandle, channel: UpdateChannel) -> Result<Option<Update>, AppError> {
    // Stable keeps the configured `releases/latest` endpoint.
    let endpoints = match channel {
        UpdateChannel::Stable => None,
        UpdateChannel::Prerelease => Some(vec![newest_manifest_url().await?]),
    };
    let mut builder = app.updater_builder().timeout(UPDATE_REQUEST_TIMEOUT);
    if let Some(endpoints) = endpoints {
        builder = builder.endpoints(endpoints)?;
    }
    Ok(builder.build()?.check().await?)
}

async fn newest_manifest_url() -> Result<Url, AppError> {
    let releases: Vec<PublishedRelease> = reqwest::Client::builder()
        .user_agent(RELEASES_USER_AGENT)
        .timeout(UPDATE_REQUEST_TIMEOUT)
        .build()?
        .get(RELEASES_API_URL)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    newest_manifest(releases)
}

/// The manifest of the highest released version, so a stable release newer than every
/// prerelease is offered on the prerelease channel too.
fn newest_manifest(releases: Vec<PublishedRelease>) -> Result<Url, AppError> {
    releases
        .into_iter()
        .filter_map(|release| {
            let version = Version::parse(release.tag_name.strip_prefix('v')?).ok()?;
            let manifest = release
                .assets
                .into_iter()
                .find(|asset| asset.name == UPDATE_MANIFEST_ASSET)?;
            Some((version, manifest.browser_download_url))
        })
        .max_by(|(left, _), (right, _)| left.cmp(right))
        .map(|(_, manifest)| manifest)
        .ok_or(AppError::UpdateManifestMissing)
}

fn error_message(error: AppError) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asset_url(tag_name: &str, name: &str) -> Url {
        Url::parse(&format!("https://example.com/{tag_name}/{name}"))
            .expect("test URL should parse")
    }

    fn release(tag_name: &str, asset_names: &[&str]) -> PublishedRelease {
        PublishedRelease {
            tag_name: tag_name.to_string(),
            assets: asset_names
                .iter()
                .map(|name| ReleaseAsset {
                    name: (*name).to_string(),
                    browser_download_url: asset_url(tag_name, name),
                })
                .collect(),
        }
    }

    #[test]
    fn newest_manifest_prefers_the_highest_version_with_a_manifest() {
        let releases = vec![
            release("v1.9.0-beta.4", &["AirSlate.msi"]),
            release("v1.9.0-beta.10", &["latest.json"]),
            release("v1.9.0-beta.9", &["latest.json"]),
            release("v1.8.1", &["latest.json"]),
        ];

        assert_eq!(
            newest_manifest(releases)
                .expect("a manifest should be found")
                .as_str(),
            "https://example.com/v1.9.0-beta.10/latest.json"
        );
    }

    #[test]
    fn newest_manifest_offers_a_stable_release_newer_than_every_prerelease() {
        let releases = vec![
            release("v1.9.0-beta.3", &["latest.json"]),
            release("v1.9.0", &["latest.json"]),
        ];

        assert_eq!(
            newest_manifest(releases)
                .expect("a manifest should be found")
                .as_str(),
            "https://example.com/v1.9.0/latest.json"
        );
    }

    #[test]
    fn newest_manifest_requires_a_published_manifest() {
        let releases = vec![
            release("nightly", &["latest.json"]),
            release("v1.9.0-beta.2", &["AirSlate.msi"]),
        ];

        assert!(matches!(
            newest_manifest(releases),
            Err(AppError::UpdateManifestMissing)
        ));
    }

    #[test]
    fn github_release_list_deserializes() {
        let releases: Vec<PublishedRelease> = serde_json::from_str(
            r#"[{
                "tag_name": "v1.9.0-beta.3",
                "prerelease": true,
                "assets": [{
                    "name": "latest.json",
                    "browser_download_url": "https://github.com/o/r/releases/download/v3/latest.json"
                }]
            }]"#,
        )
        .expect("release list should deserialize");

        assert_eq!(
            newest_manifest(releases)
                .expect("a manifest should be found")
                .as_str(),
            "https://github.com/o/r/releases/download/v3/latest.json"
        );
    }
}
