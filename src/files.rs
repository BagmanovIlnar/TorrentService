use crate::auth::CurrentUser;
use crate::api::App;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use tower::ServiceExt;
use std::time::UNIX_EPOCH;

/// Разрешить путь только внутри DOWNLOADS_DIR: canonicalize закрывает и "../",
/// и симлинки. Это граница доверия — DELETE сюда без проверки нельзя.
pub fn resolve_safe(root_canonical: &Path, root: &Path, rel: &str) -> anyhow::Result<PathBuf> {
    let rel = rel.trim_start_matches('/');
    anyhow::ensure!(!rel.contains('\0'), "bad path");
    let candidate = root.join(rel);
    let canonical = candidate.canonicalize()?;
    anyhow::ensure!(canonical.starts_with(root_canonical), "path escapes root");
    Ok(canonical)
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct FilesQuery {
    /// относительный путь внутри downloads/; пусто = корень
    pub path: Option<String>,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct EntryInfo {
    pub name: String,
    /// относительный путь — передавать обратно в ?path=
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    /// unix epoch
    pub modified: u64,
    /// для каталога: относительный путь первого видеофайла внутри (кадр для плитки)
    pub preview: Option<String>,
    /// чье это: владельцы (первые подписчики) торрентов с таким путём данных, внутри него или под ним.
    /// Только админу, остальные видят пустым (чужие торренты им не видны).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub owners: Vec<String>,
}

/// Владельцы торрентов, чей путь данных (относительно downloads/) — сам `rel` (торрент), лежит в нём
/// (файл/подпапка торрента) или под ним (папка категории). Отсортированы, без повторов.
fn owners(cps: &[(String, String)], rel: &str) -> Vec<String> {
    let inside = |p: &str, d: &str| p.strip_prefix(d).is_some_and(|r| r.starts_with('/'));
    let mut v: Vec<String> = cps.iter().filter(|(c, _)| rel == c || inside(rel, c) || inside(c, rel)).map(|(_, o)| o.clone()).collect();
    v.sort();
    v.dedup();
    v
}

/// Скачать/удалить/посмотреть можно только существующий путь внутри DOWNLOADS_DIR
fn resolve(app: &App, rel: &str) -> Result<PathBuf, Response> {
    let root = app.downloads_dir.canonicalize().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    resolve_safe(&root, &app.downloads_dir, rel).map_err(|_| StatusCode::FORBIDDEN.into_response())
}

fn is_video(name: &str) -> bool {
    matches!(
        name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).as_deref(),
        Some("mp4" | "m4v" | "mkv" | "webm" | "mov" | "ts" | "avi" | "mpg" | "mpeg" | "wmv" | "flv")
    )
}

/// Первый видеофайл внутри каталога (глубина ≤ 2, ≤ 500 записей) — кадр для плитки папки;
/// иначе плитка огромной папки заставила бы обойти всё дерево. Предпочитаем то, что браузер
/// играет сам (mp4/mkv/…) — кадр рисует браузер, а не ffmpeg.
fn find_preview(root: &Path, dir: &Path) -> Option<String> {
    let mut stack = vec![(dir.to_path_buf(), 0usize)];
    let mut seen = 0usize;
    let (mut any, mut playable) = (None, None);
    'walk: while let Some((d, depth)) = stack.pop() {
        for entry in fs::read_dir(d).ok()?.flatten() {
            seen += 1;
            if seen > 500 {
                break 'walk;
            }
            let Ok(ty) = entry.file_type() else { continue };
            let p = entry.path();
            if ty.is_dir() {
                if depth < 2 {
                    stack.push((p, depth + 1));
                }
            } else if is_video(&p.to_string_lossy()) {
                let rel = p.strip_prefix(root).ok().map(|r| r.to_string_lossy().to_string());
                if PLAYABLE.contains(&p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase().as_str()) {
                    playable = rel;
                    break 'walk;
                }
                any = any.or(rel);
            }
        }
    }
    playable.or(any)
}

const PLAYABLE: &[&str] = &["mp4", "m4v", "webm", "mov", "mkv"];

/// GET /files — содержимое каталога в downloads/
#[utoipa::path(get, path = "/files", params(FilesQuery), responses((status = 200, body = [EntryInfo]), (status = 403)))]
pub async fn get_files(user: CurrentUser, State(app): State<App>, Query(q): Query<FilesQuery>) -> Response {
    let dir = match resolve(&app, q.path.as_deref().unwrap_or("")) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let root = match app.downloads_dir.canonicalize() {
        Ok(r) => r,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let Ok(rd) = fs::read_dir(&dir) else {
        return (StatusCode::BAD_REQUEST, "not a directory").into_response();
    };
    // админу — чье это: <путь данных торрента относительно downloads/, владелец>; замок state не держим во время обхода
    let cps: Vec<(String, String)> = {
        let p = app.persist.lock().unwrap();
        if !crate::state::is_admin(&p, &user.0) {
            vec![]
        } else {
            let dl = app.downloads_dir.display().to_string();
            p.torrents.values().filter_map(|r| {
                let t = app.session.get(r.id.into())?;
                let cp = crate::torrent::content_path(&app, r, &t, &t.name().unwrap_or_default());
                Some((cp.strip_prefix(dl.as_str())?.to_string(), r.subscribers.first()?.clone()))
            }).collect()
        }
    };
    let mut entries = Vec::new();
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let Some(rel) = entry.path().strip_prefix(&root).ok().map(|r| r.to_string_lossy().to_string()) else { continue };
        let is_dir = meta.is_dir();
        entries.push(EntryInfo {
            name: entry.file_name().to_string_lossy().to_string(),
            path: rel.clone(),
            is_dir,
            size: meta.len(),
            modified: meta.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0),
            preview: if is_dir { find_preview(&root, &entry.path()) } else { None },
            owners: owners(&cps, &rel),
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
    Json(entries).into_response()
}

/// GET /file?path= — содержимое файла; Range поддерживается (перемотка видео в браузере)
#[utoipa::path(get, path = "/file", params(FilesQuery), responses((status = 200), (status = 206), (status = 403), (status = 404)))]
pub async fn get_file(_user: CurrentUser, State(app): State<App>, Query(q): Query<FilesQuery>, req: axum::extract::Request) -> Response {
    let path = match resolve(&app, q.path.as_deref().unwrap_or("")) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !path.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    // ServeFile из tower-http: Range/If-Range/HEAD и Content-Type по расширению
    match tower_http::services::ServeFile::new(&path).oneshot(req).await {
        Ok(r) => r.map(axum::body::Body::new), // Err = Infallible
    }
}

/// DELETE /files — удалить файл или каталог (рекурсивно)
#[utoipa::path(delete, path = "/files", params(FilesQuery), responses((status = 200), (status = 403), (status = 404)))]
pub async fn delete_file(_user: CurrentUser, State(app): State<App>, Query(q): Query<FilesQuery>) -> Response {
    let Some(rel) = q.path.filter(|p| !p.trim().is_empty()) else {
        return (StatusCode::BAD_REQUEST, "path required").into_response();
    };
    let target = match resolve(&app, &rel) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if target == app.downloads_dir.canonicalize().unwrap_or_default() {
        return StatusCode::FORBIDDEN.into_response();
    }
    let res = if target.is_dir() { fs::remove_dir_all(&target) } else { fs::remove_file(&target) };
    match res {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn owners_by_torrent_data_path() {
        let cps = [("movies/Foo".into(), "bob".to_string()), ("movies/Bar".into(), "alice".to_string()), ("music/song.mp3".into(), "alice".to_string())];
        let o = |rel| owners(&cps, rel);
        assert_eq!(o("movies/Foo"), ["bob"]); // сам торрент
        assert_eq!(o("movies/Foo/Subs"), ["bob"]); // внутри него
        assert_eq!(o("movies"), ["alice", "bob"]); // папка категории — все, у кого там лежит
        assert!(o("other").is_empty());
    }

    #[test]
    fn path_traversal_blocked() {
        let tmp = std::env::temp_dir().join(format!("ts_test_{}", std::process::id()));
        fs::create_dir_all(tmp.join("sub")).unwrap();
        let root = tmp.canonicalize().unwrap();
        // существующий путь внутри — ок
        assert!(resolve_safe(&root, &tmp, "sub").is_ok());
        assert!(resolve_safe(&root, &tmp, "").is_ok());
        // .. наружу — нет
        assert!(resolve_safe(&root, &tmp, "../").is_err());
        assert!(resolve_safe(&root, &tmp, "sub/../../etc").is_err());
        // абсолютный путь снаружи — нет
        assert!(resolve_safe(&root, &tmp, "/etc/passwd").is_err());
        // несуществующий — ошибка (canonicalize), не паника
        assert!(resolve_safe(&root, &tmp, "nope").is_err());
        // симлинк наружу — нет
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", tmp.join("evil")).unwrap();
            assert!(resolve_safe(&root, &tmp, "evil/passwd").is_err());
        }
        fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn preview_is_first_video_inside() {
        assert!(is_video("A.MKV") && is_video("x.ts") && !is_video("a.mp3") && !is_video("mkv"));
        let tmp = std::env::temp_dir().join(format!("ts_prev_{}", std::process::id()));
        fs::create_dir_all(tmp.join("movies/film")).unwrap();
        fs::create_dir_all(tmp.join("empty")).unwrap();
        fs::write(tmp.join("movies/a.txt"), "x").unwrap();
        fs::write(tmp.join("movies/film/b.mp4"), "x").unwrap();
        // macOS: /tmp — симлинк на /private/tmp, работаем с каноническим путём
        let tmp = tmp.canonicalize().unwrap();
        let root = tmp.clone();
        assert_eq!(find_preview(&root, &tmp.join("movies")).as_deref(), Some("movies/film/b.mp4"));
        // предпочитаем проигрываемое браузером: .ts рядом — но вернём .mkv; только .ts — вернём его
        fs::create_dir_all(tmp.join("mixed/sub")).unwrap();
        fs::create_dir_all(tmp.join("tsonly")).unwrap();
        fs::write(tmp.join("mixed/a.ts"), "x").unwrap();
        fs::write(tmp.join("mixed/sub/b.mkv"), "x").unwrap();
        fs::write(tmp.join("tsonly/c.ts"), "x").unwrap();
        assert_eq!(find_preview(&root, &tmp.join("mixed")).as_deref(), Some("mixed/sub/b.mkv"));
        assert_eq!(find_preview(&root, &tmp.join("tsonly")).as_deref(), Some("tsonly/c.ts"));
        assert_eq!(find_preview(&root, &tmp.join("empty")), None);
        fs::remove_dir_all(&tmp).ok();
    }
}
