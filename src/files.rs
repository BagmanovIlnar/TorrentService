use crate::auth::CurrentUser;
use crate::api::App;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use crate::torrent::user_root;
use tower::ServiceExt;
use std::time::UNIX_EPOCH;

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
    /// чье это: владельцы торрентов с таким путём данных, внутри него или под ним.
    /// Только админу, остальные видят пустым.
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

/// Скачать/удалить/посмотреть можно только существующий путь внутри DOWNLOADS_DIR — это граница доверия.
///
/// Виртуальный корень «Файлов»: `downloads/…` — своё (<downloads>/<user>/downloads), `shared/…` — общее.
/// Остальное — как на диске: админу всё (каталоги других пользователей, их torrents/), обычному
/// пользователю — только старая раскладка (<category>/…, до перестройки хранилища).
/// Возвращает реальный путь и виртуальный префикс, которым дополняются пути вложенных записей.
/// Err("not found") = нет пути, иначе — запрет.
fn map_path(root: &Path, user: &str, users: &[String], is_admin: bool, rel: &str) -> anyhow::Result<(PathBuf, String)> {
    let rel = rel.trim().trim_start_matches('/');
    anyhow::ensure!(!rel.contains('\0'), "bad path");
    let (base, prefix): (PathBuf, &str) = match rel.split_once('/') {
        Some(("downloads", rest)) => (user_root(root, user).join(rest), "downloads"),
        Some(("shared", rest)) => (root.join("shared").join(rest), "shared"),
        _ if rel == "downloads" => (user_root(root, user), "downloads"),
        _ if rel == "shared" => (root.join("shared"), "shared"),
        _ => (root.join(rel), ""),
    };
    let real = base.canonicalize().map_err(|_| anyhow::anyhow!("not found"))?;
    // downloads/ — не выше своего корня, shared/ — не выше общего, остальное — внутри downloads/.
    // canonicalize закрывает и "../", и симлинки.
    let allowed = match prefix {
        "downloads" => user_root(root, user),
        "shared" => root.join("shared"),
        _ => root.to_path_buf(),
    };
    anyhow::ensure!(real.starts_with(&allowed), "path escapes root");
    if prefix.is_empty() && !is_admin {
        // чужие каталоги и свой <user>/torrents — мимо виртуальной схемы не пройти
        anyhow::ensure!(
            !users.iter().any(|u| real.starts_with(root.join(u))) && !real.starts_with(root.join(user)),
            "forbidden"
        );
    }
    Ok((real, prefix.to_string()))
}

pub fn vresolve(app: &App, user: &str, rel: &str) -> Result<(PathBuf, String), Response> {
    let root = app.downloads_dir.canonicalize().map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response())?;
    let (users, is_admin) = {
        let p = app.persist.lock().unwrap();
        (p.users.keys().cloned().collect::<Vec<_>>(), crate::state::is_admin(&p, user))
    };
    map_path(&root, user, &users, is_admin, rel).map_err(|e| {
        if e.to_string() == "not found" { StatusCode::NOT_FOUND.into_response() } else { StatusCode::FORBIDDEN.into_response() }
    })
}

/// Путь относительно downloads/ → путь в «Файлах» для этого пользователя (своё показывается как downloads/…)
pub fn to_virtual(user: &str, rel: &str) -> String {
    let own = format!("{user}/downloads/");
    match rel.strip_prefix(&own) {
        Some(rest) => format!("downloads/{rest}"),
        None => rel.to_string(),
    }
}

/// Можно ли удалять: админ — где угодно; пользователь — только в своём downloads/ (не сам корень).
/// Общие и старые (общие для всех) пути — только чтение.
fn writable(app: &App, user: &str, rel: &str) -> bool {
    if crate::state::is_admin(&app.persist.lock().unwrap(), user) {
        return rel != "";
    }
    matches!(rel.trim().trim_start_matches('/').split_once('/'), Some(("downloads", rest)) if !rest.is_empty())
}

fn resolve(app: &App, user: &str, rel: &str) -> Result<PathBuf, Response> {
    vresolve(app, user, rel).map(|(p, _)| p)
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

/// GET /files — содержимое каталога. path — виртуальный (см. vresolve); пусто = корень
/// с двумя записями: downloads (своё) и shared (общее); админу сверх того — как на диске.
#[utoipa::path(get, path = "/files", params(FilesQuery), responses((status = 200, body = [EntryInfo]), (status = 403)))]
pub async fn get_files(user: CurrentUser, State(app): State<App>, Query(q): Query<FilesQuery>) -> Response {
    let asked = q.path.as_deref().unwrap_or("").trim().trim_start_matches('/');
    let (dir, _prefix) = match vresolve(&app, &user.0, asked) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let root = match app.downloads_dir.canonicalize() {
        Ok(r) => r,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    // админу — чье это: <путь данных торрента в «Файлах», владелец>; замок state не держим во время обхода
    let cps: Vec<(String, String)> = {
        let p = app.persist.lock().unwrap();
        if !crate::state::is_admin(&p, &user.0) {
            vec![]
        } else {
            let dl = app.downloads_dir.display().to_string();
            p.torrents.values().filter_map(|r| {
                let t = app.session.get(r.id.into())?;
                let cp = crate::torrent::content_path(&app, r, &t, &t.name().unwrap_or_default());
                Some((to_virtual(&user.0, cp.strip_prefix(dl.as_str())?), crate::state::owner(r).to_string()))
            }).collect()
        }
    };
    // корень: downloads (своё, создаём на лету) + shared; админу — ещё реальные записи верхнего уровня
    let mut entries: Vec<EntryInfo> = Vec::new();
    let full = |name: &str| if asked.is_empty() { name.to_string() } else { format!("{asked}/{name}") };
    let (is_admin, user_names): (bool, Vec<String>) = {
        let p = app.persist.lock().unwrap();
        (crate::state::is_admin(&p, &user.0), p.users.keys().cloned().collect())
    };
    if asked.is_empty() {
        let own = user_root(&root, &user.0);
        fs::create_dir_all(&own).ok();
        entries.push(EntryInfo { name: "downloads".into(), path: "downloads".into(), is_dir: true, size: 0, modified: 0, preview: find_preview(&own, &own).map(|r| format!("downloads/{r}")), owners: vec![] });
        let sh = root.join("shared");
        if sh.is_dir() {
            entries.push(EntryInfo { name: "shared".into(), path: "shared".into(), is_dir: true, size: 0, modified: 0, preview: find_preview(&sh, &sh).map(|r| format!("shared/{r}")), owners: vec![] });
        }
        // админу — папка каждого пользователя (<user>/downloads, <user>/torrents), создаём заранее, чтобы корень не был пустым,
        // пока никто ещё ничего не добавил
        if is_admin {
            for u in user_names.iter().filter(|u| **u != user.0) {
                fs::create_dir_all(user_root(&root, u)).ok();
            }
        }
    }
    let Ok(rd) = fs::read_dir(&dir) else {
        return Json(entries).into_response();
    };
    for entry in rd.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        let name = entry.file_name().to_string_lossy().to_string();
        // в корне не дублируем своё и общее под реальными именами; чужие каталоги пользователям не показываем
        if asked.is_empty() && (name == "shared" || name == user.0 || (!is_admin && user_names.iter().any(|u| u == &name))) {
            continue;
        }
        let rel = full(&name);
        let is_dir = meta.is_dir();
        // папка пользователя в корне — помечаем владельцем, чтобы в «Файлах» было видно, чьё это
        let whose = if asked.is_empty() && is_admin && user_names.contains(&name) { vec![name.clone()] } else { owners(&cps, &rel) };
        entries.push(EntryInfo {
            name,
            path: rel.clone(),
            is_dir,
            size: meta.len(),
            modified: meta.modified().ok().and_then(|m| m.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0),
            preview: if is_dir { find_preview(&dir, &entry.path()).map(|r| full(&r)) } else { None },
            owners: whose,
        });
    }
    entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.cmp(&b.name)));
    Json(entries).into_response()
}

/// GET /file?path= — содержимое файла; Range поддерживается (перемотка видео в браузере)
#[utoipa::path(get, path = "/file", params(FilesQuery), responses((status = 200), (status = 206), (status = 403), (status = 404)))]
pub async fn get_file(user: CurrentUser, State(app): State<App>, Query(q): Query<FilesQuery>, req: axum::extract::Request) -> Response {
    let path = match resolve(&app, &user.0, q.path.as_deref().unwrap_or("")) {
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
pub async fn delete_file(user: CurrentUser, State(app): State<App>, Query(q): Query<FilesQuery>) -> Response {
    let Some(rel) = q.path.filter(|p| !p.trim().is_empty()) else {
        return (StatusCode::BAD_REQUEST, "path required").into_response();
    };
    if !writable(&app, &user.0, &rel) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let target = match resolve(&app, &user.0, &rel) {
        Ok(p) => p,
        Err(r) => return r,
    };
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
    fn files_paths_isolated_and_traversal_blocked() {
        let tmp = std::env::temp_dir().join(format!("ts_test_{}", std::process::id()));
        let (bob, alice) = ("bob".to_string(), "alice".to_string());
        for d in ["bob/downloads/movies", "bob/torrents", "alice/downloads/x", "shared/film", "legacy"] {
            fs::create_dir_all(tmp.join(d)).unwrap();
        }
        fs::write(tmp.join("alice/downloads/x/secret.txt"), "x").unwrap();
        // macOS: /tmp — симлинк на /private/tmp, работаем с каноническим путём
        let root = tmp.canonicalize().unwrap();
        let users = vec![bob.clone(), alice.clone()];
        let bob = |rel| map_path(&root, "bob", &users, false, rel);
        // своё — через виртуальные downloads/, общее — через shared/
        assert_eq!(bob("downloads/movies").unwrap(), (root.join("bob/downloads/movies"), "downloads".into()));
        assert_eq!(bob("shared/film").unwrap(), (root.join("shared/film"), "shared".into()));
        // чужое, свой torrents/ и реальный путь к своему — запрещены; старая раскладка — только читать
        assert!(bob("alice/downloads/x").is_err());
        assert!(bob("downloads/../torrents").is_err());
        assert!(bob("bob/downloads/movies").is_err());
        assert!(bob("legacy").is_ok());
        // .. наружу, абсолютный снаружи, симлинк наружу — нет
        assert!(bob("../").is_err());
        assert!(bob("downloads/../../../etc").is_err());
        assert!(bob("/etc/passwd").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc", tmp.join("bob/downloads/evil")).unwrap();
            assert!(bob("downloads/evil/passwd").is_err());
        }
        // несуществующий — «not found», не паника
        assert_eq!(bob("downloads/nope").unwrap_err().to_string(), "not found");
        // админу — всё как на диске
        let admin = |rel| map_path(&root, "bob", &users, true, rel);
        assert_eq!(admin("alice/downloads/x").unwrap(), (root.join("alice/downloads/x"), "".into()));
        assert_eq!(admin("bob/torrents").unwrap(), (root.join("bob/torrents"), "".into()));
        // виртуальное → реальное для «Открыть папку»
        assert_eq!(to_virtual("bob", "bob/downloads/movies"), "downloads/movies");
        assert_eq!(to_virtual("bob", "shared/film"), "shared/film");
        assert_eq!(to_virtual("bob", "legacy"), "legacy");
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
