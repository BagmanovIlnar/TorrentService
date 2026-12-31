// Импорт торрентов из qBittorrent (WebUI API): что скачано/раздаётся, категории (= подпапки в загрузках),
// теги, трекеры, приоритеты файлов и пауза. Файлы должны лежать там же, где их сложил qBittorrent
// (или путь заменяется по префиксу), иначе librqbit перечитает их заново.
use crate::api::{add_torrent, App};
use crate::auth::CurrentUser;
use crate::torrent::AddOpts;
use crate::state;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::time::Duration;

#[derive(Deserialize)]
pub struct ImportReq {
    /// адрес WebUI, например http://192.168.1.37:8080
    pub url: String,
    pub user: String,
    pub pass: String,
    /// префикс пути в qBittorrent и чем заменить здесь (пусто — пути совпадают)
    #[serde(default)]
    pub map_from: String,
    #[serde(default)]
    pub map_to: String,
    /// только эти торренты: хэш (полный или начало) либо часть имени, через запятую; пусто — все
    #[serde(default)]
    pub only: String,
    /// пропускать торренты, чьих файлов нет на диске
    #[serde(default = "yes")]
    pub skip_missing: bool,
    /// данные — в папки категорий (downloads/<категория>/<имя>/), как здесь принято; у qBittorrent
    /// категория часто просто метка при общем save_path — тогда готовые файлы переносятся (rename)
    #[serde(default = "yes")]
    pub move_to_category: bool,
    /// остановленные в qBittorrent — добавить на паузе
    #[serde(default = "yes")]
    pub paused_as_paused: bool,
    #[serde(default = "yes")]
    pub trackers: bool,
    #[serde(default = "yes")]
    pub tags: bool,
    /// файлы с приоритетом 0 в qBittorrent — не качать и здесь
    #[serde(default = "yes")]
    pub file_priority: bool,
}
fn yes() -> bool {
    true
}

#[derive(Deserialize, Default)]
struct QTorrent {
    hash: String,
    #[serde(default)]
    infohash_v1: Option<String>,
    name: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    save_path: String,
    /// файл (одофайловый) или корневая папка (многофайловый)
    #[serde(default)]
    content_path: String,
    #[serde(default)]
    category: String,
    /// метки через запятую
    #[serde(default)]
    tags: String,
}

#[derive(Deserialize)]
struct QTracker {
    url: String,
}
#[derive(Deserialize)]
struct QFile {
    priority: i32,
}

enum Outcome {
    Added(bool),
    /// данных в загрузках не было — скопированы из QBT_COPY_FROM (пауза как в qBittorrent)
    Copied(bool),
    Exists,
    Skipped(String),
}

/// Ход импорта: один на процесс (второй запрос — 409). Итог остаётся до следующего запуска — UI покажет его и после F5.
#[derive(Clone, Default, Serialize)]
pub struct Progress {
    running: bool,
    total: usize,
    done: usize,
    /// имя текущего торрента (или «вход в qBittorrent…»)
    current: String,
    /// живые счётчики за прошлые торренты (итог — в result)
    added: usize,
    skipped: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}
static PROGRESS: std::sync::Mutex<Option<Progress>> = std::sync::Mutex::new(None);

fn progress(f: impl FnOnce(&mut Progress)) {
    if let Some(p) = PROGRESS.lock().unwrap().as_mut() {
        f(p);
    }
}

/// false — импорт уже идёт
fn begin() -> bool {
    let mut g = PROGRESS.lock().unwrap();
    if g.as_ref().is_some_and(|p| p.running) {
        return false;
    }
    *g = Some(Progress { running: true, current: "вход в qBittorrent…".into(), ..Default::default() });
    true
}

/// POST /import/qbittorrent — запускает импорт в фоне и отвечает сразу; ход — GET (он же переживает обрыв
/// соединения: раньше весь импорт был одним запросом, прокси рвал его на таймауте, а с ним и сам импорт).
/// Читает список у qBittorrent и добавляет каждый торрент как .torrent-файл (экспорт), чтобы не ждать
/// метаданных и сохранить все трекеры. Доступен любому пользователю: импортированные торренты подписываются
/// на того, кто импортирует (тот же принцип, что при обычном добавлении).
pub async fn import(user: CurrentUser, State(app): State<App>, Json(req): Json<ImportReq>) -> Response {
    if !begin() {
        return (StatusCode::CONFLICT, "импорт уже идёт").into_response();
    }
    let (app, user) = (app.clone(), user.0);
    tokio::spawn(async move {
        let r = run(&app, &user, &req).await;
        progress(|p| {
            p.running = false;
            p.current.clear();
            match r {
                Ok(v) => p.result = Some(v),
                Err(e) => p.error = Some(e),
            }
        });
    });
    Json(json!({ "started": true })).into_response()
}

/// GET /import/qbittorrent — ход импорта {running, total, done, current, result?, error?} или null
pub async fn status() -> Json<Option<Progress>> {
    Json(PROGRESS.lock().unwrap().clone())
}

/// подходит ли торрент под фильтр «только эти»: пусто — все; иначе хэш (начало) или часть имени, без учёта регистра
fn wanted(t: &QTorrent, only: &[String]) -> bool {
    only.is_empty()
        || only.iter().any(|q| {
            t.hash.to_lowercase().starts_with(q)
                || t.infohash_v1.as_ref().is_some_and(|h| h.to_lowercase().starts_with(q))
                || t.name.to_lowercase().contains(q)
        })
}

async fn run(app: &App, user: &str, req: &ImportReq) -> Result<Value, String> {
    let base = req.url.trim().trim_end_matches('/').to_string();
    let client = reqwest::Client::builder().timeout(Duration::from_secs(120)).build().map_err(|e| e.to_string())?;
    // qBittorrent проверяет Referer у WebUI-запросов (Host header validation / CSRF); сессия — cookie SID
    let login = client
        .post(format!("{base}/api/v2/auth/login"))
        .header("Referer", &base)
        .form(&[("username", req.user.as_str()), ("password", req.pass.as_str())])
        .send()
        .await
        .map_err(|e| format!("{base}: {}", crate::update::why(&e)))?;
    if !login.status().is_success() {
        return Err(format!("вход в qBittorrent: HTTP {}", login.status()));
    }
    let sid = login
        .headers()
        .get(reqwest::header::SET_COOKIE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|s| s.to_string());
    drop(login);
    let auth = |r: reqwest::RequestBuilder| match &sid {
        Some(c) => r.header(reqwest::header::COOKIE, c),
        None => r,
    };
    // старые qBittorrent отвечают «Ok.», новые — 204 с cookie SID; вернее всего — что после входа пускает в API
    if get(&client, &base, &auth, "/api/v2/app/version").await.is_err() {
        return Err("вход в qBittorrent не удался: неверный логин или пароль".into());
    }
    let torrents: Vec<QTorrent> = serde_json::from_slice(&get(&client, &base, &auth, "/api/v2/torrents/info").await?)
        .map_err(|e| format!("список торрентов: {e}"))?;
    let only: Vec<String> = req.only.split([',', '\n']).map(|s| s.trim().to_lowercase()).filter(|s| !s.is_empty()).collect();
    let torrents: Vec<QTorrent> = torrents.into_iter().filter(|t| wanted(t, &only)).collect();
    if torrents.is_empty() && !only.is_empty() {
        return Err(format!("в qBittorrent нет торрентов по запросу «{}»", req.only.trim()));
    }
    progress(|p| p.total = torrents.len());
    // папка qBittorrent (смонтирована read-only), откуда копируются данные, которых нет в загрузках; пусто — не копировать
    let copy_from = std::env::var("QBT_COPY_FROM").unwrap_or_default().trim().trim_end_matches('/').to_string();
    let (mut added, mut paused_n, mut copied, mut exists, mut skipped) = (0, 0, 0, 0, Vec::new());
    for t in &torrents {
        progress(|p| p.current = t.name.clone());
        match one(app, user, req, &client, &base, &auth, &copy_from, t).await {
            Ok(Outcome::Copied(p)) => {
                copied += 1;
                added += 1;
                paused_n += p as usize;
                progress(|p| p.added += 1);
            }
            Ok(Outcome::Added(p)) => {
                added += 1;
                paused_n += p as usize;
                progress(|p| p.added += 1);
            }
            Ok(Outcome::Exists) => exists += 1,
            Ok(Outcome::Skipped(why)) => {
                skipped.push(json!({ "name": t.name, "reason": why }));
                progress(|p| p.skipped += 1);
            }
            Err(e) => {
                skipped.push(json!({ "name": t.name, "reason": e }));
                progress(|p| p.skipped += 1);
            }
        }
        progress(|p| p.done += 1);
    }
    tracing::info!("qBittorrent import: {added} добавлено ({paused_n} на паузе, {copied} скопировано), {exists} уже было, {} пропущено", skipped.len());
    Ok(json!({ "total": torrents.len(), "added": added, "paused": paused_n, "copied": copied, "exists": exists, "skipped": skipped }))
}

type Auth<'a> = &'a (dyn Fn(reqwest::RequestBuilder) -> reqwest::RequestBuilder + Sync);

async fn get(client: &reqwest::Client, base: &str, auth: Auth<'_>, path: &str) -> Result<Bytes, String> {
    let r = auth(client.get(format!("{base}{path}")).header("Referer", base)).send().await.map_err(|e| crate::update::why(&e))?;
    let st = r.status();
    if !st.is_success() {
        return Err(format!("{path}: HTTP {st}"));
    }
    r.bytes().await.map_err(|e| e.to_string())
}

async fn one(app: &App, user: &str, req: &ImportReq, client: &reqwest::Client, base: &str, auth: Auth<'_>, copy_from: &str, t: &QTorrent) -> Result<Outcome, String> {
    // librqbit понимает только v1; у гибридных берём v1-хеш, чистые v2 пропускаем
    let is_v1 = |h: &str| h.len() == 40 && h.chars().all(|c| c.is_ascii_hexdigit());
    let hash = t
        .infohash_v1
        .clone()
        .filter(|h| is_v1(h))
        .or_else(|| is_v1(&t.hash).then(|| t.hash.clone()))
        .ok_or_else(|| "только BitTorrent v2 — librqbit не умеет".to_string())?;
    // уже в сервисе: только подписка (и пауза, если так было у qBittorrent)
    // уже в сервисе: вторую копию не заводим (один infohash = один экземпляр в librqbit)
    if let Some(owner) = app.persist.lock().unwrap().torrents.get(&hash).map(state::owner) {
        return Ok(if owner == user { Outcome::Exists } else { Outcome::Skipped(format!("уже добавил {owner}")) });
    }
    // где лежат данные: content_path (файл или корневая папка), с заменой префикса пути
    let src = if t.content_path.is_empty() { format!("{}/{}", t.save_path.trim_end_matches('/'), t.name) } else { t.content_path.clone() };
    let local = if !req.map_from.is_empty() && src.starts_with(&req.map_from) {
        format!("{}{}", req.map_to, &src[req.map_from.len()..])
    } else {
        src.clone()
    };
    let rel = Path::new(&local).strip_prefix(&app.downloads_dir).map_err(|_| format!("вне каталога загрузок: {local}"))?.to_path_buf();
    if !inside(&rel) {
        return Ok(Outcome::Skipped(format!("вне каталога загрузок: {local}")));
    }
    // librqbit кладёт данные в <папка>/<имя торрента>/ (или <папка>/<файл>) — как qBittorrent с подпапкой
    let leaf = rel.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    if leaf != t.name {
        return Ok(Outcome::Skipped(format!("данные должны лежать в «{}/», сейчас {}", t.name, local)));
    }
    let qbt_cat = t.category.trim();
    let by_folder = || rel.parent().map(|p| p.display().to_string()).filter(|s| !s.is_empty());
    // категория здесь = подпапка загрузок: метку qBittorrent превращаем в папку, готовые файлы переносим
    let category = if req.move_to_category && !qbt_cat.is_empty() { Some(qbt_cat.to_string()) } else { by_folder() };
    let target = crate::torrent::torrent_dir(&crate::torrent::user_root(&app.downloads_dir, user), category.as_deref(), &t.name, false).join(&leaf);
    // данных нет в загрузках — копируем из папки qBittorrent тем же относительным путём; есть — остаются на месте
    let mut copied = false;
    if !copy_from.is_empty() && !Path::new(&local).exists() && !target.exists() {
        let src = Path::new(copy_from).join(&rel);
        if src.exists() {
            let what = format!("копировать {} → {}", src.display(), target.display());
            let (s, d) = (src, target.clone());
            tokio::task::spawn_blocking(move || copy_data(&s, &d)).await.map_err(|e| e.to_string())?.map_err(|e| format!("{what}: {e}"))?;
            copied = true;
        }
    }
    if req.skip_missing && !Path::new(&local).exists() && !target.exists() {
        return Ok(Outcome::Skipped(format!("файлов нет: {local}")));
    }
    if target != Path::new(&local) && Path::new(&local).exists() {
        if target.exists() {
            return Ok(Outcome::Skipped(format!("уже есть {} и {}", target.display(), local)));
        }
        if let Some(par) = target.parent() {
            std::fs::create_dir_all(par).map_err(|e| format!("создать {}: {e}", par.display()))?;
        }
        std::fs::rename(&local, &target).map_err(|e| format!("перенести {local} → {}: {e}", target.display()))?;
    }
    let h = &t.hash;
    let bytes = get(client, base, auth, &format!("/api/v2/torrents/export?hash={h}")).await.map_err(|e| format!("экспорт .torrent: {e}"))?;
    let trackers: Vec<String> = if req.trackers {
        let v: Vec<QTracker> = serde_json::from_slice(&get(client, base, auth, &format!("/api/v2/torrents/trackers?hash={h}")).await?)
            .map_err(|e| format!("трекеры: {e}"))?;
        v.into_iter().map(|x| x.url).filter(|u| !u.starts_with("**")).collect()
    } else {
        Vec::new()
    };
    let skip: Vec<usize> = if req.file_priority {
        let v: Vec<QFile> = serde_json::from_slice(&get(client, base, auth, &format!("/api/v2/torrents/files?hash={h}")).await?)
            .map_err(|e| format!("файлы: {e}"))?;
        v.into_iter().enumerate().filter(|(_, f)| f.priority == 0).map(|(i, _)| i).collect()
    } else {
        Vec::new()
    };
    let tags: Vec<String> = if req.tags { t.tags.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect() } else { Vec::new() };
    let paused = req.paused_as_paused && is_stopped(&t.state);
    let opts = AddOpts { category, paused, trackers, ignore_start_paused: true, ..Default::default() };
    let (hash, id) = add_torrent(app, user, librqbit::AddTorrent::from_bytes(bytes), &opts, tags).await.map_err(|e| format!("добавление: {e}"))?;
    // приоритеты файлов — только после завершения начальной проверки (для большого торрента это минуты), поэтому в фоне
    if !skip.is_empty() {
        if let Some(t) = app.session.get(id.into()) {
            let n = t.with_metadata(|m| m.file_infos.len()).unwrap_or(0);
            let wanted: std::collections::HashSet<usize> = (0..n).filter(|i| !skip.contains(i)).collect();
            let app = app.clone();
            tokio::spawn(async move {
                let _ = t.wait_until_initialized().await;
                crate::torrent::set_wanted_files(&app, &t, wanted).await.ok();
            });
        }
    }
    if paused {
        let desired = {
            let mut p = app.persist.lock().unwrap();
            let d = state::user_pause(&mut p, &hash, user);
            app.save(&p);
            d
        };
        if !desired {
            crate::torrent::pause(&app.session, id).await.ok();
        }
    }
    Ok(if copied { Outcome::Copied(paused) } else { Outcome::Added(paused) })
}

/// stopped*/paused* (и ошибки/пропавшие файлы) в qBittorrent = не раздаётся сейчас
fn is_stopped(s: &str) -> bool {
    s.starts_with("stopped") || s.starts_with("paused") || s == "error" || s == "missingFiles"
}

/// путь состоит только из обычных компонентов — без «..», корня и т.п. (путь приходит из qBittorrent, ему нельзя доверять)
fn inside(rel: &Path) -> bool {
    rel.components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

/// рекурсивно скопировать файл или каталог (права файла сохраняются)
fn copy_data(src: &Path, dst: &Path) -> std::io::Result<()> {
    if src.is_dir() {
        std::fs::create_dir_all(dst)?;
        for e in std::fs::read_dir(src)? {
            let e = e?;
            copy_data(&e.path(), &dst.join(e.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(p) = dst.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::copy(src, dst).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_filter_by_hash_or_name() {
        let t = |hash: &str, name: &str| QTorrent { hash: hash.into(), name: name.into(), ..Default::default() };
        let f = |s: &str| s.split(',').map(|q| q.trim().to_lowercase()).filter(|q| !q.is_empty()).collect::<Vec<_>>();
        assert!(wanted(&t("ab12", "Фильм 2024"), &[]));
        assert!(wanted(&t("ab12", "Фильм 2024"), &f("AB12")));
        assert!(wanted(&t("ab12", "Фильм 2024"), &f("другой, фильм")));
        assert!(!wanted(&t("ab12", "Фильм 2024"), &f("сериал")));
    }

    use super::*;

    #[test]
    fn copy_data_mirrors_tree_and_rel_is_safe() {
        let tmp = std::env::temp_dir().join(format!("ts-copy-{}", std::process::id()));
        let (src, dst) = (tmp.join("src/Film"), tmp.join("dst/Film"));
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("a.mkv"), b"aaa").unwrap();
        std::fs::write(src.join("sub/b.mkv"), b"bbb").unwrap();
        copy_data(&src, &dst).unwrap();
        assert_eq!(std::fs::read(dst.join("a.mkv")).unwrap(), b"aaa");
        assert_eq!(std::fs::read(dst.join("sub/b.mkv")).unwrap(), b"bbb");
        assert!(inside(Path::new("movies/Film")));
        assert!(!inside(Path::new("../state")) && !inside(Path::new("movies/../x")));
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn second_import_is_refused_until_first_ends() {
        assert!(begin());
        assert!(!begin());
        progress(|p| {
            p.done = 1;
            p.running = false;
        });
        assert!(begin());
        progress(|p| p.running = false);
    }
}
