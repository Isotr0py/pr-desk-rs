//! GitHub 头像 / 组织图标拉取与本地磁盘缓存（egui 版）。
//! - 解析：`api.github.com/users/<name>` → `avatar_url`（github.com 被墙的网络下可用）
//! - 下载：`avatars.githubusercontent.com/...&s=64` → `data/avatars/<login>-v2.png`（orgs/ 子目录存组织）
//! - 文件缺失或超过 7 天由 `prefetch*` 重新拉取；`get_*` 只在缓存新鲜且能解码时返回
//!   `Some(egui::TextureHandle)`，否则返回 None，UI 走字母降级。
//! 头像落盘前做圆形 alpha 预裁（见 pr_desk_rs::circle_crop），UI 侧不再裁圆；
//! `-v2` 文件名后缀是缓存版本号：预裁引入前的旧方图（无 -v2）自然失效重拉，不会圆/方混用。
//! 组织图标是方形 logo，不裁圆。远程后端走 `get_*_bytes`，只传图片字节，不共享文件路径。

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const CACHE_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const METADATA_CHECK_TTL: Duration = Duration::from_secs(1);

fn metadata_check_due(last_check: std::time::Instant, now: std::time::Instant) -> bool {
    now.saturating_duration_since(last_check) >= METADATA_CHECK_TTL
}

/// login/org 名为 URL 路径片段，落盘前过滤掉非 [a-z0-9-] 字符并小写化。
fn key(name: &str) -> String {
    name.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>()
        .to_lowercase()
}

pub fn cache_dir() -> PathBuf {
    // 数据目录可被 set_data_dir 重锚定（防 cargo clean 清掉 target/ 里的库）
    pr_desk_rs::data_dir().join("avatars")
}

pub fn avatar_path(login: &str) -> PathBuf {
    // -v2：缓存版本号。v1 是未裁圆的方图，路径错开后旧缓存永远不再命中，
    // 由 prefetch 按 TTL/缺失语义自然重拉成预裁圆图（老 .png 残留无害）。
    cache_dir().join(format!("{}-v2.png", key(login)))
}

pub fn org_icon_path(org: &str) -> PathBuf {
    cache_dir().join("orgs").join(format!("{}.png", key(org)))
}

/// mtime 是否在 TTL（7 天）内；未来时间一律视为不新鲜。
fn fresh_at(mtime: std::time::SystemTime, now: std::time::SystemTime) -> bool {
    now.duration_since(mtime)
        .map(|age| age < CACHE_TTL)
        .unwrap_or(false)
}

/// 缓存是否在 TTL（7 天）内；元数据读取失败一律视为不新鲜。
fn fresh(path: &Path) -> bool {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map(|mtime| fresh_at(mtime, std::time::SystemTime::now()))
        .unwrap_or(false)
}

/// 内存与磁盘缓存共用 mtime + TTL 契约；文件缺席时允许负缓存命中。
fn cache_hit(
    cached_mtime: Option<std::time::SystemTime>,
    current_mtime: Option<std::time::SystemTime>,
    now: std::time::SystemTime,
) -> bool {
    cached_mtime == current_mtime
        && current_mtime
            .map(|mtime| fresh_at(mtime, now))
            .unwrap_or(true)
}

/// 读盘 + 解码为 RGBA（坏文件删除并返回 None——错误页存成 .png、解码失败等
/// 都走这里，否则坏缓存永远留在盘上且 prefetch 因 TTL 新鲜不重拉）。
fn load_rgba(path: &Path) -> Option<egui::ColorImage> {
    if !fresh(path) {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    let img = match image::load_from_memory(&bytes) {
        Ok(img) => img,
        Err(e) => {
            tracing::debug!("removing undecodable avatar cache {}: {e}", path.display());
            let _ = std::fs::remove_file(path);
            return None;
        }
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        let _ = std::fs::remove_file(path);
        return None;
    }
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [w as usize, h as usize],
        &rgba,
    ))
}

/// 同步读缓存；未命中 / 过期 / 解码失败均返回 None（UI 用首字母占位）。
pub fn get_avatar(ctx: &egui::Context, login: &str) -> Option<egui::TextureHandle> {
    load_cached(ctx, &avatar_path(login))
}

/// 组织图标入口
pub fn get_org_icon(ctx: &egui::Context, org: &str) -> Option<egui::TextureHandle> {
    load_cached(ctx, &org_icon_path(org))
}

enum RemoteTextureIdentity {
    Hash(u64),
    Bytes(std::sync::Arc<Vec<u8>>),
}

struct RemoteTextureCacheEntry {
    identity: RemoteTextureIdentity,
    texture: Option<egui::TextureHandle>,
}

thread_local! {
    static REMOTE_TEX_CACHE: RefCell<HashMap<(String, String), RemoteTextureCacheEntry>> =
        RefCell::new(HashMap::new());
}

fn load_remote_cached_with_identity(
    ctx: &egui::Context,
    kind: &str,
    name: &str,
    bytes: &[u8],
    circle: bool,
    identity: RemoteTextureIdentity,
    is_hit: impl Fn(&RemoteTextureIdentity) -> bool,
) -> Option<egui::TextureHandle> {
    let key = (kind.to_string(), name.to_string());
    REMOTE_TEX_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(entry) = cache.get(&key) {
            if is_hit(&entry.identity) {
                return entry.texture.clone();
            }
        }
        let texture = decode_remote_rgba(bytes, circle).map(|image| {
            ctx.load_texture(
                format!("avatar:remote:{kind}:{name}"),
                image,
                egui::TextureOptions::LINEAR,
            )
        });
        cache.insert(
            key,
            RemoteTextureCacheEntry {
                identity,
                texture: texture.clone(),
            },
        );
        texture
    })
}

fn load_remote_cached(
    ctx: &egui::Context,
    kind: &str,
    name: &str,
    bytes: &[u8],
    circle: bool,
) -> Option<egui::TextureHandle> {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    let hash = hasher.finish();
    load_remote_cached_with_identity(
        ctx,
        kind,
        name,
        bytes,
        circle,
        RemoteTextureIdentity::Hash(hash),
        |cached| matches!(cached, RemoteTextureIdentity::Hash(cached) if *cached == hash),
    )
}

fn load_remote_shared(
    ctx: &egui::Context,
    kind: &str,
    name: &str,
    bytes: &std::sync::Arc<Vec<u8>>,
    circle: bool,
) -> Option<egui::TextureHandle> {
    load_remote_cached_with_identity(
        ctx,
        kind,
        name,
        bytes,
        circle,
        RemoteTextureIdentity::Bytes(bytes.clone()),
        |cached| matches!(cached, RemoteTextureIdentity::Bytes(cached) if std::sync::Arc::ptr_eq(cached, bytes)),
    )
}

fn decode_remote_rgba(bytes: &[u8], circle: bool) -> Option<egui::ColorImage> {
    let image = image::load_from_memory(bytes).ok()?.to_rgba8();
    let (width, height) = image.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let image = if circle {
        pr_desk_rs::circle_crop::circle_crop(&image)
    } else {
        image
    };
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        &image,
    ))
}

/// 后端提供头像字节时的纹理入口；不接收路径，也不访问磁盘或网络。
pub fn get_avatar_bytes(
    ctx: &egui::Context,
    login: &str,
    bytes: &[u8],
) -> Option<egui::TextureHandle> {
    load_remote_cached(ctx, "user", login, bytes, true)
}

/// 后端提供组织图标字节时的纹理入口；不接收路径，也不访问磁盘或网络。
pub fn get_org_icon_bytes(
    ctx: &egui::Context,
    org: &str,
    bytes: &[u8],
) -> Option<egui::TextureHandle> {
    load_remote_cached(ctx, "org", org, bytes, false)
}

fn get_avatar_bytes_shared(
    ctx: &egui::Context,
    login: &str,
    bytes: &std::sync::Arc<Vec<u8>>,
) -> Option<egui::TextureHandle> {
    load_remote_shared(ctx, "user", login, bytes, true)
}

fn get_org_icon_bytes_shared(
    ctx: &egui::Context,
    org: &str,
    bytes: &std::sync::Arc<Vec<u8>>,
) -> Option<egui::TextureHandle> {
    load_remote_shared(ctx, "org", org, bytes, false)
}

fn backend_texture(
    app: &std::sync::Arc<std::sync::Mutex<crate::state::App>>,
    ctx: &egui::Context,
    kind: &str,
    name: &str,
) -> Option<egui::TextureHandle> {
    use crate::state::LockRecover;

    let (remote, bytes) = {
        let app = app.lock_recover();
        (
            app.cfg.backend_mode == "remote",
            app.remote_avatars
                .get(&(kind.to_string(), name.to_string()))
                .cloned(),
        )
    };
    if remote {
        let bytes = bytes?;
        return match kind {
            "user" => get_avatar_bytes_shared(ctx, name, &bytes),
            _ => get_org_icon_bytes_shared(ctx, name, &bytes),
        };
    }
    match kind {
        "user" => get_avatar(ctx, name),
        _ => get_org_icon(ctx, name),
    }
}

pub fn avatar_for_backend(
    app: &std::sync::Arc<std::sync::Mutex<crate::state::App>>,
    ctx: &egui::Context,
    login: &str,
) -> Option<egui::TextureHandle> {
    backend_texture(app, ctx, "user", login)
}

pub fn org_icon_for_backend(
    app: &std::sync::Arc<std::sync::Mutex<crate::state::App>>,
    ctx: &egui::Context,
    org: &str,
) -> Option<egui::TextureHandle> {
    backend_texture(app, ctx, "org", org)
}

// 进程内纹理缓存：列表每次重建（刷新/过滤/切档案）都会为每行取头像 + 组织图标，
// 没有它每次重建 = 全量文件读盘 + PNG 解码（实测 108 行 600ms+）。
// 稳定帧在短 TTL 内直接复用；到期后以文件 mtime + 缓存 TTL 做一致性校验：
// prefetch 写入（tmp+rename）或坏缓存被删都会使 mtime 变化/消失，下次检查自动重载。
// 负缓存（文件缺席 → None）同样成立，prefetch 补拉落盘后 mtime 从 None 变 Some，
// 下次检查命中新图。调用点都在 UI 线程（渲染时取纹理），thread_local 即可，无需 Send。
struct LocalTextureCacheEntry {
    mtime: Option<std::time::SystemTime>,
    checked_at: std::time::Instant,
    texture: Option<egui::TextureHandle>,
}

thread_local! {
    static TEX_CACHE: RefCell<HashMap<PathBuf, LocalTextureCacheEntry>> =
        RefCell::new(HashMap::new());
}

fn load_cached(ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
    let instant_now = std::time::Instant::now();
    let system_now = std::time::SystemTime::now();
    TEX_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if let Some(entry) = c.get(path) {
            if !metadata_check_due(entry.checked_at, instant_now) {
                return if cache_hit(entry.mtime, entry.mtime, system_now) {
                    entry.texture.clone()
                } else {
                    None
                };
            }
        }
        let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        if let Some(entry) = c.get_mut(path) {
            if cache_hit(entry.mtime, mtime, system_now) {
                entry.checked_at = instant_now;
                return entry.texture.clone();
            }
        }
        let texture = load_rgba(path).map(|img| {
            ctx.load_texture(
                format!("avatar:{}", path.display()),
                img,
                egui::TextureOptions::LINEAR,
            )
        });
        c.insert(
            path.to_path_buf(),
            LocalTextureCacheEntry {
                mtime,
                checked_at: instant_now,
                texture: texture.clone(),
            },
        );
        texture
    })
}

/// 经共享 GitHub 客户端解析头像 URL 再下载（github.com/<login>.png 的重定向在
/// 本机网络下不可用；api.github.com + avatars.githubusercontent.com 可达）。
/// 复用 GitHub 客户端而不是自建——独立 reqwest 客户端在 worker 运行时下偶发
/// 请求挂死（原因未查明），共享客户端的连接池已被证明稳定。
async fn fetch_one(
    gh: &pr_desk_rs::github::GitHub,
    name: String,
    path: PathBuf,
    circle: bool,
) -> bool {
    let Ok(Some(avatar_url)) = gh.fetch_avatar_url(&name).await else {
        tracing::info!("avatar: {name} 的 /users 解析失败");
        return false;
    };
    let bytes = match gh.fetch_bytes(&avatar_url).await {
        Ok(b) => b,
        Err(e) => {
            tracing::info!("avatar: {name} 下载失败 {avatar_url}: {e}");
            return false;
        }
    };
    // GitHub 对不存在的名字也会 302 到默认头像图；过小的响应视为错误页，不写缓存
    if bytes.len() < 64 {
        return false;
    }
    // 只写真图片（网络错误页/代理拦截页不落盘）。CDN 对真人照片回 JPEG
    //（FF D8 FF），默认头像才是 PNG——统一解码再按 PNG 落盘，否则按 .png
    // 扩展名解析 JPEG 会解码失败，缓存被反复删了重拉
    let is_png = bytes.starts_with(b"\x89PNG\r\n\x1a\n");
    let is_jpeg = bytes.starts_with(b"\xFF\xD8\xFF");
    if !is_png && !is_jpeg {
        tracing::info!("avatar: {name} 下载内容不是 PNG/JPEG，丢弃");
        return false;
    }
    let Ok(img) = image::load_from_memory(&bytes) else {
        tracing::info!("avatar: {name} 图片解码失败，丢弃");
        return false;
    };
    // 头像做圆形 alpha 预裁（circle_crop）：透明圆角烘进像素后 UI 不再裁圆。
    // 组织图标是方形 logo，不裁。
    let img = if circle {
        image::DynamicImage::ImageRgba8(pr_desk_rs::circle_crop::circle_crop(&img.to_rgba8()))
    } else {
        img
    };
    let mut buf = Vec::new();
    if img
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Png)
        .is_err()
    {
        return false;
    }
    let bytes = buf;
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    // 先写临时文件再 rename，避免 UI 线程读到写了一半的 PNG
    let tmp = path.with_extension("part");
    if std::fs::write(&tmp, &bytes).is_err() {
        return false;
    }
    std::fs::rename(&tmp, &path).is_ok()
}

async fn prefetch_to(
    gh: &pr_desk_rs::github::GitHub,
    path_of: fn(&str) -> PathBuf,
    names: Vec<String>,
    circle: bool,
) -> usize {
    let names: BTreeSet<String> = names
        .into_iter()
        .filter(|n| !n.trim().is_empty())
        .filter(|n| !fresh(&path_of(n)))
        .collect();
    if names.is_empty() {
        return 0;
    }
    tracing::info!("avatar prefetch: {} 个待拉取", names.len());
    let mut set = tokio::task::JoinSet::new();
    for name in names {
        let path = path_of(&name);
        let gh = gh.clone();
        set.spawn(async move { fetch_one(&gh, name, path, circle).await });
    }
    let mut fetched = 0;
    while let Some(res) = set.join_next().await {
        if matches!(res, Ok(true)) {
            fetched += 1;
        }
    }
    tracing::info!("avatar prefetch: 拉取完成 {fetched}");
    fetched
}

/// 后台预取用户头像；返回实际新拉取的数量（全部为新鲜缓存时返回 0，调用方据此决定是否重绘）。
pub async fn prefetch(gh: &pr_desk_rs::github::GitHub, logins: Vec<String>) -> usize {
    prefetch_to(gh, avatar_path, logins, true).await
}

/// 后台预取组织图标（方形 logo，不做圆形预裁）。
pub async fn prefetch_orgs(gh: &pr_desk_rs::github::GitHub, orgs: Vec<String>) -> usize {
    prefetch_to(gh, org_icon_path, orgs, false).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::UNIX_EPOCH;

    #[test]
    fn fresh_at_enforces_ttl_boundaries() {
        let mtime = UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(fresh_at(mtime, mtime));
        assert!(fresh_at(mtime, mtime + CACHE_TTL - Duration::from_secs(1)));
        assert!(!fresh_at(mtime, mtime + CACHE_TTL));
        assert!(!fresh_at(mtime, mtime + CACHE_TTL + Duration::from_secs(1)));
        assert!(!fresh_at(mtime + Duration::from_secs(1), mtime));
    }

    #[test]
    fn memory_hit_requires_same_fresh_mtime() {
        let old_mtime = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let new_mtime = old_mtime + Duration::from_secs(1);
        let now = new_mtime + Duration::from_secs(1);
        assert!(cache_hit(Some(old_mtime), Some(old_mtime), now));
        assert!(!cache_hit(Some(old_mtime), Some(new_mtime), now));
        assert!(!cache_hit(Some(new_mtime), Some(old_mtime), now));
        assert!(!cache_hit(
            Some(old_mtime),
            Some(old_mtime),
            old_mtime + CACHE_TTL,
        ));
    }

    #[test]
    fn missing_file_keeps_negative_cache_until_mtime_appears() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        assert!(cache_hit(None, None, now));
        assert!(!cache_hit(None, Some(now), now));
    }

    #[test]
    fn local_metadata_checks_use_a_short_ttl() {
        let now = std::time::Instant::now();
        assert!(!metadata_check_due(now, now));
        assert!(!metadata_check_due(
            now,
            now + METADATA_CHECK_TTL - Duration::from_millis(1),
        ));
        assert!(metadata_check_due(now, now + METADATA_CHECK_TTL));
    }

    fn png_bytes() -> Vec<u8> {
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            2,
            2,
            image::Rgba([10, 20, 30, 255]),
        ));
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    }

    #[test]
    fn backend_bytes_decode_without_a_cache_path() {
        let bytes = png_bytes();
        let ctx = egui::Context::default();
        assert!(get_avatar_bytes(&ctx, "user", &bytes).is_some());
        assert!(get_org_icon_bytes(&ctx, "org", &bytes).is_some());
        assert!(get_avatar_bytes(&ctx, "invalid", b"not an image").is_none());
    }

    #[test]
    fn shared_remote_bytes_hit_by_arc_identity_and_decode_replacements() {
        let bytes = std::sync::Arc::new(png_bytes());
        let ctx = egui::Context::default();
        let first = get_avatar_bytes_shared(&ctx, "shared-user", &bytes).unwrap();
        let cached = get_avatar_bytes_shared(&ctx, "shared-user", &bytes.clone()).unwrap();
        assert_eq!(first.id(), cached.id());

        let replacement = std::sync::Arc::new(bytes.as_ref().clone());
        let decoded = get_avatar_bytes_shared(&ctx, "shared-user", &replacement).unwrap();
        assert_ne!(first.id(), decoded.id());
    }
}
