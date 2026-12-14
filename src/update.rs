//! 应用内更新：Release manifest 检查、平台资产选择及带校验的下载。

use std::collections::BTreeMap;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;

const API: &str = "https://api.github.com";
pub const DEFAULT_REPOSITORY: &str = "Isotr0py/pr-desk-rs";
pub const MANIFEST_FILE: &str = "update-manifest.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Nightly,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Nightly => "nightly",
        }
    }

    fn release_path(self) -> &'static str {
        match self {
            Self::Stable => "releases/latest",
            Self::Nightly => "releases/tags/nightly",
        }
    }
}

impl FromStr for Channel {
    type Err = anyhow::Error;

    fn from_str(value: &str) -> Result<Self> {
        match value {
            "stable" => Ok(Self::Stable),
            "nightly" => Ok(Self::Nightly),
            _ => anyhow::bail!("不支持的更新 channel: {value:?}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildInfo {
    pub version: String,
    pub channel: Channel,
    pub commit: Option<String>,
    pub repository: String,
}

impl BuildInfo {
    pub fn current() -> Result<Self> {
        let channel = option_env!("PR_DESK_BUILD_CHANNEL")
            .unwrap_or("stable")
            .parse()?;
        let commit = option_env!("PR_DESK_BUILD_SHA")
            .map(str::trim)
            .filter(|sha| !sha.is_empty())
            .map(str::to_string);
        let repository = option_env!("PR_DESK_RELEASE_REPOSITORY")
            .map(str::trim)
            .filter(|repository| !repository.is_empty())
            .unwrap_or(DEFAULT_REPOSITORY)
            .to_string();
        Ok(Self {
            version: env!("CARGO_PKG_VERSION").to_string(),
            channel,
            commit,
            repository,
        })
    }

    pub fn is_development(&self) -> bool {
        self.commit.is_none()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    WindowsX86_64,
    LinuxX86_64,
    MacosAarch64,
}

impl Platform {
    pub const ALL: [Self; 3] = [Self::WindowsX86_64, Self::LinuxX86_64, Self::MacosAarch64];

    pub fn current() -> Result<Self> {
        Self::from_target(std::env::consts::OS, std::env::consts::ARCH)
    }

    pub fn from_target(os: &str, arch: &str) -> Result<Self> {
        match (os, arch) {
            ("windows", "x86_64") => Ok(Self::WindowsX86_64),
            ("linux", "x86_64") => Ok(Self::LinuxX86_64),
            ("macos", "aarch64") => Ok(Self::MacosAarch64),
            _ => anyhow::bail!("当前平台没有可用的更新资产: {os}+{arch}"),
        }
    }

    pub fn manifest_key(self) -> &'static str {
        match self {
            Self::WindowsX86_64 => "windows-x86_64",
            Self::LinuxX86_64 => "linux-x86_64",
            Self::MacosAarch64 => "macos-arm64",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UpdateAsset {
    pub file: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvailableUpdate {
    pub commit: String,
    pub release_url: String,
    pub asset: UpdateAsset,
    pub download_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateStatus {
    UpToDate,
    Available(AvailableUpdate),
}

#[derive(Clone)]
pub struct UpdateClient {
    client: reqwest::Client,
    api: String,
    build: BuildInfo,
}

impl std::fmt::Debug for UpdateClient {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("UpdateClient")
            .field("api", &self.api)
            .field("build", &self.build)
            .finish_non_exhaustive()
    }
}

impl UpdateClient {
    pub fn new(proxy: &str, token: Option<&str>) -> Result<Self> {
        Self::with_build_info(BuildInfo::current()?, proxy, token)
    }

    pub fn with_build_info(build: BuildInfo, proxy: &str, token: Option<&str>) -> Result<Self> {
        Self::with_api(build, proxy, token, API)
    }

    fn with_api(build: BuildInfo, proxy: &str, token: Option<&str>, api: &str) -> Result<Self> {
        validate_repository(&build.repository)?;
        let mut headers = reqwest::header::HeaderMap::new();
        headers.insert("Accept", "application/vnd.github+json".parse()?);
        headers.insert("X-GitHub-Api-Version", "2022-11-28".parse()?);
        if let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) {
            headers.insert(
                "Authorization",
                format!("Bearer {token}")
                    .parse()
                    .context("GitHub token 含非法字符")?,
            );
        }
        let client = crate::http_client_builder(proxy, Duration::from_secs(60))?
            .default_headers(headers)
            .build()?;
        Ok(Self {
            client,
            api: api.trim_end_matches('/').to_string(),
            build,
        })
    }

    pub fn build_info(&self) -> &BuildInfo {
        &self.build
    }

    /// 自动检查：开发构建返回 None，不发起网络请求。
    pub async fn check_automatic(&self) -> Result<Option<UpdateStatus>> {
        if self.build.is_development() {
            return Ok(None);
        }
        self.check_manual().await.map(Some)
    }

    /// 手动检查：开发构建查询 nightly；正式构建查询自身 channel。
    pub async fn check_manual(&self) -> Result<UpdateStatus> {
        let platform = Platform::current()?;
        let channel = if self.build.is_development() {
            Channel::Nightly
        } else {
            self.build.channel
        };
        let release_url = format!(
            "{}/repos/{}/{}",
            self.api,
            self.build.repository,
            channel.release_path()
        );
        let response = self
            .client
            .get(release_url)
            .send()
            .await
            .context("请求 GitHub Release 失败")?;
        let response = ensure_success(response, "GitHub Release").await?;
        let release: Release = response
            .json()
            .await
            .context("解析 GitHub Release JSON 失败")?;
        let manifest_asset = find_release_asset(&release, MANIFEST_FILE)?;
        let response = self
            .client
            .get(&manifest_asset.browser_download_url)
            .send()
            .await
            .context("下载更新 manifest 失败")?;
        let response = ensure_success(response, "更新 manifest").await?;
        let manifest_bytes = response.bytes().await.context("读取更新 manifest 失败")?;
        let manifest = parse_manifest(&manifest_bytes, channel)?;
        let (asset, download_url) = select_release_asset(&release, &manifest, platform)?;
        compare_build(
            self.build.commit.as_deref(),
            &manifest.commit,
            &release.html_url,
            asset,
            download_url,
        )
    }

    /// 下载到调用方指定的临时文件；失败时删除残留文件。若 Release 已切换，重新检查并重试一次。
    pub async fn download(
        &self,
        update: &AvailableUpdate,
        destination: impl AsRef<Path>,
    ) -> Result<()> {
        let destination = destination.as_ref().to_path_buf();
        let error = match self.download_once(update, &destination).await {
            Ok(()) => return Ok(()),
            Err(error) => error,
        };
        match self.check_manual().await {
            Ok(UpdateStatus::Available(refreshed)) if refreshed != *update => {
                self.download_once(&refreshed, &destination).await
            }
            _ => Err(error),
        }
    }

    async fn download_once(&self, update: &AvailableUpdate, destination: &Path) -> Result<()> {
        let response = self
            .client
            .get(&update.download_url)
            .send()
            .await
            .context("下载更新资产失败")?;
        let mut response = ensure_success(response, "更新资产").await?;
        let result = async {
            let mut file = tokio::fs::File::create(destination)
                .await
                .with_context(|| format!("创建更新临时文件失败: {}", destination.display()))?;
            let mut hasher = Sha256::new();
            let mut downloaded = 0_u64;
            while let Some(chunk) = response.chunk().await.context("读取更新资产失败")? {
                downloaded = downloaded
                    .checked_add(chunk.len() as u64)
                    .context("更新资产大小溢出")?;
                anyhow::ensure!(
                    downloaded <= update.asset.size,
                    "更新资产大小超过 manifest: {downloaded} > {}",
                    update.asset.size
                );
                file.write_all(&chunk)
                    .await
                    .context("写入更新临时文件失败")?;
                hasher.update(&chunk);
            }
            file.flush().await.context("刷新更新临时文件失败")?;
            anyhow::ensure!(
                downloaded == update.asset.size,
                "更新资产大小不符: 期望 {}，实际 {downloaded}",
                update.asset.size
            );
            let actual_sha256 = format!("{:x}", hasher.finalize());
            anyhow::ensure!(
                actual_sha256 == update.asset.sha256,
                "更新资产 SHA256 不符: 期望 {}，实际 {actual_sha256}",
                update.asset.sha256
            );
            Ok(())
        }
        .await;
        if result.is_err() {
            let _ = tokio::fs::remove_file(destination).await;
        }
        result
    }
}

#[derive(Debug, Deserialize)]
struct Release {
    html_url: String,
    assets: Vec<ReleaseAsset>,
}

#[derive(Debug, Clone, Deserialize)]
struct ReleaseAsset {
    name: String,
    browser_download_url: String,
}

#[derive(Debug, Deserialize)]
struct Manifest {
    schema: u32,
    commit: String,
    channel: String,
    assets: BTreeMap<String, UpdateAsset>,
}

fn validate_repository(repository: &str) -> Result<()> {
    let valid_part = |part: &str| {
        !part.is_empty()
            && part.bytes().all(
                |byte| matches!(byte, b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'.' | b'_' | b'-'),
            )
    };
    let mut parts = repository.split('/');
    let valid = parts.next().is_some_and(valid_part)
        && parts.next().is_some_and(valid_part)
        && parts.next().is_none();
    anyhow::ensure!(valid, "更新仓库格式无效: {repository:?}");
    Ok(())
}

async fn ensure_success(response: reqwest::Response, context: &str) -> Result<reqwest::Response> {
    let status = response.status();
    anyhow::ensure!(status.is_success(), "{context} 请求失败: {status}");
    Ok(response)
}

fn normalize_sha256(value: &str) -> Result<String> {
    anyhow::ensure!(
        value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "更新资产 SHA256 必须是完整 64 位 hex"
    );
    Ok(value.to_ascii_lowercase())
}

fn parse_manifest(bytes: &[u8], expected_channel: Channel) -> Result<Manifest> {
    let mut manifest: Manifest =
        serde_json::from_slice(bytes).context("解析更新 manifest JSON 失败")?;
    anyhow::ensure!(manifest.schema == 1, "不支持的更新 manifest schema");
    anyhow::ensure!(
        manifest.commit.len() == 40 && manifest.commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "更新 manifest commit 必须是完整 40 位 hex"
    );
    manifest.commit = manifest.commit.to_ascii_lowercase();
    let channel = Channel::from_str(&manifest.channel)?;
    anyhow::ensure!(
        channel == expected_channel,
        "更新 manifest channel 不符: 期望 {}，实际 {}",
        expected_channel.as_str(),
        channel.as_str()
    );
    for platform in Platform::ALL {
        anyhow::ensure!(
            manifest.assets.contains_key(platform.manifest_key()),
            "更新 manifest 缺少平台资产: {}",
            platform.manifest_key()
        );
    }
    anyhow::ensure!(
        manifest.assets.len() == Platform::ALL.len(),
        "更新 manifest 含不支持的平台资产"
    );
    for (platform, asset) in &mut manifest.assets {
        anyhow::ensure!(
            !asset.file.is_empty(),
            "更新 manifest 资产文件名为空: {platform}"
        );
        asset.sha256 = normalize_sha256(&asset.sha256)?;
    }
    Ok(manifest)
}

fn find_release_asset<'a>(release: &'a Release, name: &str) -> Result<&'a ReleaseAsset> {
    let mut matches = release.assets.iter().filter(|asset| asset.name == name);
    let asset = matches
        .next()
        .ok_or_else(|| anyhow::anyhow!("GitHub Release 缺少资产: {name}"))?;
    anyhow::ensure!(matches.next().is_none(), "GitHub Release 资产重复: {name}");
    anyhow::ensure!(
        !asset.browser_download_url.is_empty(),
        "GitHub Release 资产下载 URL 为空: {name}"
    );
    Ok(asset)
}

fn select_release_asset<'a>(
    release: &'a Release,
    manifest: &'a Manifest,
    platform: Platform,
) -> Result<(&'a UpdateAsset, &'a str)> {
    let asset = manifest
        .assets
        .get(platform.manifest_key())
        .ok_or_else(|| {
            anyhow::anyhow!("更新 manifest 缺少平台资产: {}", platform.manifest_key())
        })?;
    let release_asset = find_release_asset(release, &asset.file)?;
    Ok((asset, release_asset.browser_download_url.as_str()))
}

fn compare_build(
    current_commit: Option<&str>,
    manifest_commit: &str,
    release_url: &str,
    asset: &UpdateAsset,
    download_url: &str,
) -> Result<UpdateStatus> {
    if let Some(current) = current_commit {
        anyhow::ensure!(
            current.len() == 40 && current.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "当前构建 SHA 必须是完整 40 位 hex"
        );
        if current.eq_ignore_ascii_case(manifest_commit) {
            return Ok(UpdateStatus::UpToDate);
        }
    }
    anyhow::ensure!(!release_url.is_empty(), "GitHub Release HTML URL 为空");
    Ok(UpdateStatus::Available(AvailableUpdate {
        commit: manifest_commit.to_string(),
        release_url: release_url.to_string(),
        asset: asset.clone(),
        download_url: download_url.to_string(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::sync::atomic::{AtomicU64, Ordering};

    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    const OTHER_COMMIT: &str = "abcdef0123456789abcdef0123456789abcdef01";
    const PAYLOAD: &[u8] = b"verified update payload";

    fn payload_sha256() -> String {
        format!("{:x}", Sha256::digest(PAYLOAD))
    }

    fn manifest_value(channel: &str) -> serde_json::Value {
        serde_json::json!({
            "schema": 1,
            "commit": COMMIT,
            "channel": channel,
            "assets": {
                "windows-x86_64": {"file": "windows.zip", "size": 1, "sha256": payload_sha256()},
                "linux-x86_64": {"file": "linux.tar.gz", "size": 2, "sha256": payload_sha256()},
                "macos-arm64": {"file": "macos.tar.gz", "size": 3, "sha256": payload_sha256()}
            }
        })
    }

    fn manifest(channel: Channel) -> Manifest {
        parse_manifest(
            &serde_json::to_vec(&manifest_value(channel.as_str())).unwrap(),
            channel,
        )
        .unwrap()
    }

    fn release_value(base: &str) -> serde_json::Value {
        serde_json::json!({
            "html_url": "https://github.com/o/r/releases/tag/nightly",
            "assets": [
                {"name": MANIFEST_FILE, "browser_download_url": format!("{base}/manifest")},
                {"name": "windows.zip", "browser_download_url": format!("{base}/windows.zip")},
                {"name": "linux.tar.gz", "browser_download_url": format!("{base}/linux.tar.gz")},
                {"name": "macos.tar.gz", "browser_download_url": format!("{base}/macos.tar.gz")}
            ]
        })
    }

    fn release(base: &str) -> Release {
        serde_json::from_value(release_value(base)).unwrap()
    }

    fn build(commit: Option<&str>, channel: Channel) -> BuildInfo {
        BuildInfo {
            version: "1.2.3".into(),
            channel,
            commit: commit.map(str::to_string),
            repository: "o/r".into(),
        }
    }

    fn available(size: u64, sha256: String, url: String) -> AvailableUpdate {
        AvailableUpdate {
            commit: COMMIT.into(),
            release_url: "https://github.com/o/r/releases/tag/nightly".into(),
            asset: UpdateAsset {
                file: "windows.zip".into(),
                size,
                sha256,
            },
            download_url: url,
        }
    }

    #[test]
    fn channel_selects_release_endpoint() {
        assert_eq!(Channel::Stable.release_path(), "releases/latest");
        assert_eq!(Channel::Nightly.release_path(), "releases/tags/nightly");
        assert_eq!("stable".parse::<Channel>().unwrap(), Channel::Stable);
        assert_eq!("nightly".parse::<Channel>().unwrap(), Channel::Nightly);
        assert!("beta".parse::<Channel>().is_err());
    }

    #[test]
    fn platform_maps_supported_targets_and_rejects_others() {
        for (os, arch, platform, key) in [
            (
                "windows",
                "x86_64",
                Platform::WindowsX86_64,
                "windows-x86_64",
            ),
            ("linux", "x86_64", Platform::LinuxX86_64, "linux-x86_64"),
            ("macos", "aarch64", Platform::MacosAarch64, "macos-arm64"),
        ] {
            assert_eq!(Platform::from_target(os, arch).unwrap(), platform);
            assert_eq!(platform.manifest_key(), key);
        }
        for target in [
            ("windows", "aarch64"),
            ("linux", "aarch64"),
            ("macos", "x86_64"),
            ("freebsd", "x86_64"),
        ] {
            assert!(Platform::from_target(target.0, target.1).is_err());
        }
    }

    #[test]
    fn manifest_validates_schema_commit_channel_and_assets() {
        let parsed = manifest(Channel::Nightly);
        assert_eq!(parsed.schema, 1);
        assert_eq!(parsed.commit, COMMIT);
        assert_eq!(parsed.assets.len(), 3);

        for (name, mutate) in [
            (
                "schema",
                (|value: &mut serde_json::Value| value["schema"] = 2.into())
                    as fn(&mut serde_json::Value),
            ),
            ("short commit", |value| value["commit"] = "abc".into()),
            ("non-hex commit", |value| {
                value["commit"] = "g".repeat(40).into()
            }),
            ("channel", |value| value["channel"] = "stable".into()),
            ("short sha256", |value| {
                value["assets"]["windows-x86_64"]["sha256"] = "abc".into()
            }),
            ("empty file", |value| {
                value["assets"]["linux-x86_64"]["file"] = "".into()
            }),
        ] {
            let mut value = manifest_value("nightly");
            mutate(&mut value);
            assert!(
                parse_manifest(&serde_json::to_vec(&value).unwrap(), Channel::Nightly).is_err(),
                "应拒绝 {name}"
            );
        }

        let mut missing = manifest_value("nightly");
        missing["assets"]
            .as_object_mut()
            .unwrap()
            .remove("macos-arm64");
        assert!(parse_manifest(&serde_json::to_vec(&missing).unwrap(), Channel::Nightly).is_err());
        let mut unknown = manifest_value("nightly");
        unknown["assets"]["plan9-x86_64"] = unknown["assets"]["linux-x86_64"].clone();
        assert!(parse_manifest(&serde_json::to_vec(&unknown).unwrap(), Channel::Nightly).is_err());
        assert!(parse_manifest(b"not json", Channel::Nightly).is_err());
    }

    #[test]
    fn selects_each_platform_from_release_assets() {
        let manifest = manifest(Channel::Nightly);
        let release = release("https://download.example");
        for (platform, file, url) in [
            (
                Platform::WindowsX86_64,
                "windows.zip",
                "https://download.example/windows.zip",
            ),
            (
                Platform::LinuxX86_64,
                "linux.tar.gz",
                "https://download.example/linux.tar.gz",
            ),
            (
                Platform::MacosAarch64,
                "macos.tar.gz",
                "https://download.example/macos.tar.gz",
            ),
        ] {
            let (asset, download_url) =
                select_release_asset(&release, &manifest, platform).unwrap();
            assert_eq!(asset.file, file);
            assert_eq!(download_url, url);
        }
    }

    #[test]
    fn release_asset_lookup_rejects_missing_and_duplicates() {
        let manifest = manifest(Channel::Nightly);
        let mut release_without_asset = release("https://download.example");
        release_without_asset
            .assets
            .retain(|asset| asset.name != "windows.zip");
        assert!(
            select_release_asset(&release_without_asset, &manifest, Platform::WindowsX86_64)
                .is_err()
        );

        let mut release_with_duplicate = release("https://download.example");
        let duplicate = release_with_duplicate
            .assets
            .iter()
            .find(|asset| asset.name == "windows.zip")
            .unwrap()
            .clone();
        release_with_duplicate.assets.push(duplicate);
        let error =
            select_release_asset(&release_with_duplicate, &manifest, Platform::WindowsX86_64)
                .unwrap_err()
                .to_string();
        assert!(error.contains("重复"));

        let release = release("https://download.example");
        assert!(find_release_asset(&release, "missing").is_err());
    }

    #[test]
    fn comparison_uses_full_commit_sha() {
        let manifest = manifest(Channel::Nightly);
        let release = release("https://download.example");
        let (asset, url) =
            select_release_asset(&release, &manifest, Platform::WindowsX86_64).unwrap();
        assert_eq!(
            compare_build(
                Some(&COMMIT.to_uppercase()),
                COMMIT,
                &release.html_url,
                asset,
                url
            )
            .unwrap(),
            UpdateStatus::UpToDate
        );
        let status =
            compare_build(Some(OTHER_COMMIT), COMMIT, &release.html_url, asset, url).unwrap();
        let UpdateStatus::Available(update) = status else {
            panic!("不同 commit 必须有更新");
        };
        assert_eq!(update.commit, COMMIT);
        assert_eq!(update.release_url, release.html_url);
        assert_eq!(update.asset, *asset);
        assert_eq!(update.download_url, url);
        assert!(compare_build(Some("abc"), COMMIT, &release.html_url, asset, url).is_err());
        assert!(matches!(
            compare_build(None, COMMIT, &release.html_url, asset, url).unwrap(),
            UpdateStatus::Available(_)
        ));
    }

    struct MockResponse {
        path: String,
        status: u16,
        content_type: &'static str,
        body: Vec<u8>,
    }

    impl MockResponse {
        fn json(path: &str, value: serde_json::Value) -> Self {
            Self {
                path: path.into(),
                status: 200,
                content_type: "application/json",
                body: serde_json::to_vec(&value).unwrap(),
            }
        }

        fn bytes(path: &str, body: &[u8]) -> Self {
            Self {
                path: path.into(),
                status: 200,
                content_type: "application/octet-stream",
                body: body.to_vec(),
            }
        }
    }

    fn serve_with(
        make_responses: impl FnOnce(&str) -> Vec<MockResponse>,
    ) -> (String, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let responses = make_responses(&base);
        let handle = std::thread::spawn(move || {
            let mut requests = Vec::new();
            for response in responses {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(10)))
                    .unwrap();
                let mut request = Vec::new();
                let mut buffer = [0_u8; 4096];
                loop {
                    let read = stream.read(&mut buffer).unwrap();
                    assert!(read > 0, "客户端提前断开");
                    request.extend_from_slice(&buffer[..read]);
                    if request.windows(4).any(|window| window == b"\r\n\r\n") {
                        break;
                    }
                }
                let request = String::from_utf8(request).unwrap();
                let request_line = request.lines().next().unwrap();
                assert_eq!(request_line, format!("GET {} HTTP/1.1", response.path));
                requests.push(request);
                let reason = if response.status == 200 {
                    "OK"
                } else {
                    "Error"
                };
                let headers = format!(
                    "HTTP/1.1 {} {reason}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    response.status,
                    response.content_type,
                    response.body.len()
                );
                stream.write_all(headers.as_bytes()).unwrap();
                stream.write_all(&response.body).unwrap();
            }
            requests
        });
        (base, handle)
    }

    #[tokio::test]
    async fn automatic_check_skips_development_build_without_network() {
        let client =
            UpdateClient::with_api(build(None, Channel::Stable), "", None, "http://127.0.0.1:9")
                .unwrap();
        assert_eq!(client.check_automatic().await.unwrap(), None);
    }

    #[tokio::test]
    async fn manual_development_check_uses_nightly_and_token() {
        let platform = Platform::current().unwrap();
        let asset_file = manifest_value("nightly")["assets"][platform.manifest_key()]["file"]
            .as_str()
            .unwrap()
            .to_string();
        let (base, server) = serve_with(|base| {
            let mut release = release_value(base);
            release["assets"].as_array_mut().unwrap().retain(|asset| {
                asset["name"] == MANIFEST_FILE
                    || asset["name"].as_str() == Some(asset_file.as_str())
            });
            vec![
                MockResponse::json("/repos/o/r/releases/tags/nightly", release),
                MockResponse::bytes(
                    "/manifest",
                    &serde_json::to_vec(&manifest_value("nightly")).unwrap(),
                ),
            ]
        });
        let client =
            UpdateClient::with_api(build(None, Channel::Stable), "", Some("test-token"), &base)
                .unwrap();
        let UpdateStatus::Available(update) = client.check_manual().await.unwrap() else {
            panic!("开发构建手动检查应返回 nightly 更新");
        };
        assert_eq!(update.commit, COMMIT);
        assert_eq!(update.download_url, format!("{base}/{asset_file}"));
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 2);
        for request in requests {
            assert!(
                request
                    .to_ascii_lowercase()
                    .contains("authorization: bearer test-token")
            );
        }
    }

    static NEXT_TEMP_FILE: AtomicU64 = AtomicU64::new(0);

    fn temp_file(label: &str) -> PathBuf {
        let id = NEXT_TEMP_FILE.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "pr-desk-update-{}-{id}-{label}",
            std::process::id()
        ))
    }

    #[tokio::test]
    async fn download_writes_verified_file() {
        let (base, server) = serve_with(|_| vec![MockResponse::bytes("/asset", PAYLOAD)]);
        let client =
            UpdateClient::with_api(build(None, Channel::Nightly), "", None, &base).unwrap();
        let destination = temp_file("success");
        client
            .download(
                &available(
                    PAYLOAD.len() as u64,
                    payload_sha256(),
                    format!("{base}/asset"),
                ),
                &destination,
            )
            .await
            .unwrap();
        assert_eq!(tokio::fs::read(&destination).await.unwrap(), PAYLOAD);
        server.join().unwrap();
        tokio::fs::remove_file(destination).await.unwrap();
    }

    #[tokio::test]
    async fn download_refreshes_stale_release_and_retries_once() {
        let platform = Platform::current().unwrap();
        let asset_file = manifest_value("nightly")["assets"][platform.manifest_key()]["file"]
            .as_str()
            .unwrap()
            .to_string();
        let mut refreshed_manifest = manifest_value("nightly");
        refreshed_manifest["assets"][platform.manifest_key()]["size"] =
            (PAYLOAD.len() as u64).into();
        refreshed_manifest["assets"][platform.manifest_key()]["sha256"] = payload_sha256().into();
        for (label, status, stale_body) in [
            ("deleted", 404, &b"gone"[..]),
            (
                "oversized",
                200,
                &b"larger than the verified update payload"[..],
            ),
        ] {
            let (base, server) = serve_with(|base| {
                vec![
                    MockResponse {
                        path: "/stale.zip".into(),
                        status,
                        content_type: "application/octet-stream",
                        body: stale_body.to_vec(),
                    },
                    MockResponse::json("/repos/o/r/releases/tags/nightly", release_value(base)),
                    MockResponse::bytes(
                        "/manifest",
                        &serde_json::to_vec(&refreshed_manifest).unwrap(),
                    ),
                    MockResponse::bytes(&format!("/{asset_file}"), PAYLOAD),
                ]
            });
            let client =
                UpdateClient::with_api(build(None, Channel::Nightly), "", None, &base).unwrap();
            let destination = temp_file(label);
            client
                .download(
                    &available(
                        PAYLOAD.len() as u64,
                        payload_sha256(),
                        format!("{base}/stale.zip"),
                    ),
                    &destination,
                )
                .await
                .unwrap();
            assert_eq!(tokio::fs::read(&destination).await.unwrap(), PAYLOAD);
            assert_eq!(server.join().unwrap().len(), 4);
            tokio::fs::remove_file(destination).await.unwrap();
        }
    }

    #[tokio::test]
    async fn download_rejects_size_or_hash_mismatch_and_cleans_up() {
        for (label, size, sha256) in [
            ("short-size", (PAYLOAD.len() + 1) as u64, payload_sha256()),
            ("hash", PAYLOAD.len() as u64, "0".repeat(64)),
        ] {
            let (base, server) = serve_with(|_| vec![MockResponse::bytes("/asset", PAYLOAD)]);
            let client =
                UpdateClient::with_api(build(None, Channel::Nightly), "", None, &base).unwrap();
            let destination = temp_file(label);
            let error = client
                .download(
                    &available(size, sha256, format!("{base}/asset")),
                    &destination,
                )
                .await
                .unwrap_err();
            assert!(error.to_string().contains("不符") || error.to_string().contains("超过"));
            assert!(!destination.exists(), "失败后必须清理 {label}");
            server.join().unwrap();
        }
    }
}
