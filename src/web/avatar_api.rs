use std::path::Path as FsPath;

use axum::extract::{Path, State};
use axum::response::{IntoResponse, Response};
use pr_desk_rs::github;

use crate::state::LockRecover;

use super::{ApiError, ApiResult, WebState};

fn valid_avatar_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 39
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn read_cached_avatar(path: &FsPath) -> Option<Vec<u8>> {
    let modified = std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()?;
    if std::time::SystemTime::now()
        .duration_since(modified)
        .map(|age| age >= crate::avatars::CACHE_TTL)
        .unwrap_or(true)
    {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 64 || image::load_from_memory(&bytes).is_err() {
        return None;
    }
    Some(bytes)
}

pub(super) async fn user_avatar(
    State(state): State<WebState>,
    Path(name): Path<String>,
) -> ApiResult<Response> {
    avatar(State(state), Path(("user".to_string(), name))).await
}

pub(super) async fn avatar(
    State(state): State<WebState>,
    Path((kind, name)): Path<(String, String)>,
) -> ApiResult<Response> {
    if !matches!(kind.as_str(), "user" | "org") || !valid_avatar_name(&name) {
        return Err(ApiError::bad_request("invalid avatar identity"));
    }
    let (token, proxy) = {
        let app = state.app.lock_recover();
        (app.cfg.token(), app.cfg.proxy.clone())
    };
    let github = github::GitHub::new(token, &proxy).map_err(ApiError::internal)?;
    let path = match kind.as_str() {
        "user" => {
            crate::avatars::prefetch(&github, vec![name.clone()]).await;
            crate::avatars::avatar_path(&name)
        }
        "org" => {
            crate::avatars::prefetch_orgs(&github, vec![name.clone()]).await;
            crate::avatars::org_icon_path(&name)
        }
        _ => unreachable!(),
    };
    let bytes = tokio::task::spawn_blocking(move || read_cached_avatar(&path))
        .await
        .map_err(ApiError::internal)?
        .ok_or_else(|| ApiError::not_found("avatar not available"))?;
    Ok(([(axum::http::header::CONTENT_TYPE, "image/png")], bytes).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avatar_names_and_cached_images_reject_unsafe_content() {
        for name in ["octocat", "acme-org", "A123"] {
            assert!(valid_avatar_name(name));
        }
        for name in ["", "../secret", "bad/name", "bad!name", "中文"] {
            assert!(!valid_avatar_name(name));
        }
        assert!(!valid_avatar_name(&"a".repeat(40)));

        let dir = std::env::temp_dir().join(format!("pr-desk-web-avatar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("avatar.png");
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(16, 16)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        std::fs::write(&path, bytes.into_inner()).unwrap();
        assert!(read_cached_avatar(&path).is_some());
        std::fs::write(&path, vec![b'x'; 128]).unwrap();
        assert!(read_cached_avatar(&path).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
