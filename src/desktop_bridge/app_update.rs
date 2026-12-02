use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, State, Url, ipc::Channel};
use tauri_plugin_updater::{Update, UpdaterExt};
use tracing::{info, warn};

use crate::{app::AppContext, config::UpdateChannel, error::AppError};

/// Manifests are a few kilobytes; a source that cannot serve one in this time is unusable.
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);
/// Installers are several megabytes and mirrors may transfer them at about 100 KB/s.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);
/// Assets of the latest stable release. It also carries `latest-prerelease.json`, the manifest
/// of the highest published version, so both channels read fixed URLs that mirrors can proxy.
const LATEST_RELEASE_DOWNLOAD: &str =
    "https://github.com/2doright/airslate-pc-server/releases/latest/download/";

/// GitHub first, then download proxies that serve `https://{host}/{github.com URL}`. Every
/// package is verified against the updater public key, so a source can fail but cannot
/// substitute a package.
const UPDATE_SOURCES: [UpdateSource; 4] = [
    UpdateSource::GitHub,
    UpdateSource::Mirror("ghfast.top"),
    UpdateSource::Mirror("gh-proxy.com"),
    UpdateSource::Mirror("ghproxy.net"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UpdateSource {
    GitHub,
    Mirror(&'static str),
}

impl UpdateSource {
    fn name(self) -> &'static str {
        match self {
            Self::GitHub => "github.com",
            Self::Mirror(host) => host,
        }
    }

    fn route(self, github_url: &Url) -> Url {
        match self {
            Self::GitHub => github_url.clone(),
            Self::Mirror(host) => mirrored(host, github_url),
        }
    }
}

fn mirrored(host: &str, github_url: &Url) -> Url {
    Url::parse(&format!("https://{host}/{github_url}"))
        .expect("a mirror host followed by an absolute URL is a valid URL")
}

/// An update and the source that announced it, which is tried first for the download.
#[derive(Clone)]
struct FoundUpdate {
    update: Update,
    source: UpdateSource,
}

/// The update found by the latest check; installing it never repeats the check.
#[derive(Default)]
pub struct PendingUpdate {
    found: Mutex<Option<FoundUpdate>>,
}

impl PendingUpdate {
    fn replace(&self, found: Option<FoundUpdate>) -> Result<(), AppError> {
        *self.lock()? = found;
        Ok(())
    }

    fn current(&self) -> Result<FoundUpdate, AppError> {
        self.lock()?.clone().ok_or(AppError::NoPendingUpdate)
    }

    fn lock(&self) -> Result<MutexGuard<'_, Option<FoundUpdate>>, AppError> {
        self.found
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
    let found = find_update(&app, channel).await.map_err(error_message)?;
    let dto = found
        .as_ref()
        .map(|found| AppUpdateDto::from(&found.update));
    pending.replace(found).map_err(error_message)?;
    Ok(dto)
}

#[tauri::command]
pub async fn install_app_update(
    app: AppHandle,
    pending: State<'_, PendingUpdate>,
    on_progress: Channel<UpdateDownloadProgress>,
) -> Result<(), String> {
    let found = pending.current().map_err(error_message)?;
    let package = download_update(&found, &on_progress)
        .await
        .map_err(error_message)?;
    found
        .update
        .install(package)
        .map_err(|error| error_message(AppError::from(error)))?;
    app.restart()
}

async fn find_update(
    app: &AppHandle,
    channel: UpdateChannel,
) -> Result<Option<FoundUpdate>, AppError> {
    let manifest = channel_manifest_url(channel);
    let mut failures = Vec::new();
    for source in UPDATE_SOURCES {
        match check_source(app, source.route(&manifest)).await {
            Ok(update) => {
                info!(source = source.name(), ?channel, "update manifest checked");
                return Ok(update.map(|update| FoundUpdate { update, source }));
            }
            Err(error) => {
                warn!(source = source.name(), error = %error, "update manifest unavailable");
                failures.push(format!("{}: {error}", source.name()));
            }
        }
    }
    Err(AppError::UpdateSourcesFailed(failures.join("; ")))
}

async fn check_source(app: &AppHandle, manifest: Url) -> Result<Option<Update>, AppError> {
    let updater = app
        .updater_builder()
        .endpoints(vec![manifest])?
        .timeout(CHECK_TIMEOUT)
        .build()?;
    Ok(updater.check().await?)
}

async fn download_update(
    found: &FoundUpdate,
    on_progress: &Channel<UpdateDownloadProgress>,
) -> Result<Vec<u8>, AppError> {
    let mut failures = Vec::new();
    for source in download_order(found.source) {
        let mut attempt = found.update.clone();
        attempt.download_url = source.route(&found.update.download_url);
        attempt.timeout = Some(DOWNLOAD_TIMEOUT);
        let mut downloaded_bytes = 0_u64;
        let download = attempt.download(
            |chunk_length, content_length| {
                downloaded_bytes += chunk_length as u64;
                if let Err(error) = on_progress.send(UpdateDownloadProgress {
                    downloaded_bytes,
                    content_length,
                }) {
                    warn!(error = %error, "update download progress delivery failed");
                }
            },
            || {},
        );
        match download.await {
            Ok(package) => {
                info!(source = source.name(), %attempt.version, "update package verified");
                return Ok(package);
            }
            Err(error) => {
                warn!(source = source.name(), error = %error, "update package download failed");
                failures.push(format!("{}: {error}", source.name()));
            }
        }
    }
    Err(AppError::UpdateSourcesFailed(failures.join("; ")))
}

/// The source that announced the update first, then every other source in priority order.
fn download_order(first: UpdateSource) -> Vec<UpdateSource> {
    let others = UPDATE_SOURCES.into_iter().filter(|&source| source != first);
    std::iter::once(first).chain(others).collect()
}

fn channel_manifest_url(channel: UpdateChannel) -> Url {
    let manifest = match channel {
        UpdateChannel::Stable => "latest.json",
        UpdateChannel::Prerelease => "latest-prerelease.json",
    };
    Url::parse(&format!("{LATEST_RELEASE_DOWNLOAD}{manifest}"))
        .expect("the latest release download URL is valid")
}

fn error_message(error: AppError) -> String {
    error.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_read_fixed_manifests_of_the_latest_release() {
        let stable = channel_manifest_url(UpdateChannel::Stable);
        let prerelease = channel_manifest_url(UpdateChannel::Prerelease);

        assert_eq!(stable.host_str(), Some("github.com"));
        assert_eq!(
            stable.path(),
            "/2doright/airslate-pc-server/releases/latest/download/latest.json"
        );
        assert_eq!(
            prerelease.path(),
            "/2doright/airslate-pc-server/releases/latest/download/latest-prerelease.json"
        );
    }

    #[test]
    fn mirrors_prefix_the_complete_github_url() {
        let package = Url::parse("https://github.com/o/r/releases/download/v1.0.0/app.msi")
            .expect("test URL should parse");

        assert_eq!(UpdateSource::GitHub.route(&package), package);
        assert_eq!(
            UpdateSource::Mirror("ghfast.top").route(&package).as_str(),
            "https://ghfast.top/https://github.com/o/r/releases/download/v1.0.0/app.msi"
        );
    }

    #[test]
    fn github_is_checked_first() {
        assert_eq!(UPDATE_SOURCES[0], UpdateSource::GitHub);
    }

    #[test]
    fn download_starts_at_the_announcing_source_and_tries_every_other_once() {
        let mirror = UPDATE_SOURCES[2];
        let order = download_order(mirror);

        assert_eq!(order.len(), UPDATE_SOURCES.len());
        assert_eq!(order[0], mirror);
        for source in UPDATE_SOURCES {
            assert_eq!(order.iter().filter(|tried| **tried == source).count(), 1);
        }
    }
}
