use std::env;
use std::error::Error;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use objc2_app_kit::NSWorkspace;
use objc2_foundation::{NSBundle, NSString, NSURL};
use serde::{Deserialize, Serialize};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, PackageInfo, WebviewUrl, WebviewWindowBuilder};

const WINDOW: &str = "updates";
const RELEASE_API: &str = "https://api.github.com/repos/cyberneura/kayoiji/releases/latest";
const RELEASES_URL: &str = "https://github.com/cyberneura/kayoiji/releases";

#[derive(Deserialize)]
struct GitHubRelease {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
}

#[derive(Serialize)]
struct Release {
    version: String,
    update_available: bool,
    download_url: Option<String>,
}

#[derive(Serialize)]
pub(crate) struct UpdateStatus {
    current_version: String,
    homebrew: bool,
    latest: Option<Release>,
}

pub(crate) fn show_window(app: &AppHandle) -> tauri::Result<()> {
    let window = match app.get_webview_window(WINDOW) {
        Some(window) => {
            window.reload()?;
            window
        }
        None => WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::App(WINDOW.into()))
            .title("Check for Updates")
            .inner_size(460.0, 320.0)
            .min_inner_size(370.0, 280.0)
            .minimizable(false)
            .maximizable(false)
            .center()
            .on_new_window(|url, _| {
                if url
                    .as_str()
                    .strip_prefix(RELEASES_URL)
                    .is_some_and(|path| path.is_empty() || path.starts_with('/'))
                {
                    if let Some(url) = NSURL::URLWithString(&NSString::from_str(url.as_str())) {
                        NSWorkspace::sharedWorkspace().openURL(&url);
                    }
                }
                NewWindowResponse::Deny
            })
            .build()?,
    };
    window.show()?;
    window.set_focus()
}

#[tauri::command]
pub(crate) async fn update_status(app: AppHandle) -> Result<UpdateStatus, String> {
    let package = app.package_info().clone();
    tauri::async_runtime::spawn_blocking(move || {
        let homebrew = homebrew_manages_bundle();
        let latest = fetch_release(&package).inspect_err(|error| {
            eprintln!("kayoiji: could not read the latest release: {error}");
        });
        UpdateStatus {
            current_version: package.version.to_string(),
            homebrew,
            latest: latest.ok(),
        }
    })
    .await
    .map_err(|error| error.to_string())
}

fn fetch_release(package: &PackageInfo) -> Result<Release, Box<dyn Error>> {
    let output = Command::new("/usr/bin/curl")
        .args([
            "--disable",
            "--fail",
            "--silent",
            "--show-error",
            "--max-time",
            "10",
        ])
        .args([
            "--header",
            "Accept: application/vnd.github+json",
            "--user-agent",
        ])
        .arg(format!("Kayoiji/{}", package.version))
        .arg(RELEASE_API)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).trim()).into());
    }
    let release: GitHubRelease = serde_json::from_slice(&output.stdout)?;
    release.info(package)
}

impl GitHubRelease {
    fn info(&self, package: &PackageInfo) -> Result<Release, Box<dyn Error>> {
        let tag = &self.tag_name;
        let version = tag.strip_prefix('v').unwrap_or(tag).parse()?;
        let update_available = package.version.cmp_precedence(&version).is_lt();
        let asset_name = format!("Kayoiji_{version}_aarch64.zip");
        let download_url = self
            .assets
            .iter()
            .any(|asset| asset.name == asset_name)
            .then(|| format!("{RELEASES_URL}/download/{tag}/{asset_name}"));
        Ok(Release {
            version: version.to_string(),
            update_available,
            download_url,
        })
    }
}

fn homebrew_manages_bundle() -> bool {
    let bundle_path = NSBundle::mainBundle().bundlePath().to_string();
    let Ok(bundle) = Path::new(&bundle_path).canonicalize() else {
        return false;
    };
    let Some(version) = installed_bundle_version(&bundle) else {
        return false;
    };
    env::var_os("HOMEBREW_PREFIX")
        .map(PathBuf::from)
        .into_iter()
        .chain([PathBuf::from("/opt/homebrew"), PathBuf::from("/usr/local")])
        .any(|prefix| cask_links_to_bundle(&prefix.join("Caskroom/kayoiji"), &bundle, &version))
}

fn installed_bundle_version(bundle: &Path) -> Option<String> {
    // 動作中のプロセスが古い版のままでも、Caskroom のリンクはディスクにある版と照合する。
    let output = Command::new("/usr/bin/plutil")
        .args([
            "-extract",
            "CFBundleShortVersionString",
            "raw",
            "-expect",
            "string",
            "-o",
            "-",
        ])
        .arg(bundle.join("Contents/Info.plist"))
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let version = std::str::from_utf8(&output.stdout).ok()?.trim();
    (Path::new(version).file_name()? == version).then(|| version.to_owned())
}

fn cask_links_to_bundle(cask: &Path, bundle: &Path, version: &str) -> bool {
    // 手動インストールで置き換えても前のリンクは残るので、リンクが記録している版も照合する。
    let link = cask.join(version).join("Kayoiji.app");
    link.is_symlink() && link.canonicalize().is_ok_and(|target| target == bundle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn a_homebrew_cask_manages_the_bundle_only_when_path_and_version_match() {
        let root = env::temp_dir().join(format!("kayoiji-cask-test-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let cask = root.join("Caskroom/kayoiji");
        let version = cask.join("0.10.0");
        let installed = root.join("Input Methods/Kayoiji.app");
        let manual = root.join("Downloads/Kayoiji.app");
        fs::create_dir_all(&version).unwrap();
        fs::create_dir_all(&installed).unwrap();
        fs::create_dir_all(&manual).unwrap();
        symlink(&installed, version.join("Kayoiji.app")).unwrap();

        let installed = installed.canonicalize().unwrap();
        let manual = manual.canonicalize().unwrap();
        assert!(cask_links_to_bundle(&cask, &installed, "0.10.0"));
        assert!(!cask_links_to_bundle(&cask, &manual, "0.10.0"));
        assert!(!cask_links_to_bundle(&cask, &installed, "0.11.0"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn latest_release_compares_versions_and_selects_the_macos_asset() {
        let release: GitHubRelease = serde_json::from_str(
            r#"{"tag_name":"v0.10.0","assets":[{"name":"Kayoiji_0.10.0_windows_setup.exe"},{"name":"Kayoiji_0.10.0_aarch64.zip"}]}"#,
        )
        .unwrap();
        for (version, available) in [("0.9.0", true), ("0.10.0", false), ("0.11.0", false)] {
            let package = PackageInfo {
                version: version.parse().unwrap(),
                name: "Kayoiji".into(),
                authors: "",
                description: "",
                crate_name: "kayoiji",
            };
            let info = release.info(&package).unwrap();
            assert_eq!(info.version, "0.10.0");
            assert_eq!(info.update_available, available);
            assert_eq!(
                info.download_url.as_deref(),
                Some("https://github.com/cyberneura/kayoiji/releases/download/v0.10.0/Kayoiji_0.10.0_aarch64.zip")
            );
        }
    }
}
