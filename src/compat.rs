use crate::api::{add_torrent, own_torrent, set_category, App, SyncState};
use crate::auth::{login_check, CurrentUser, COOKIE_NAME};
use crate::state::{self, ShareLimits};
use crate::torrent::{AddOpts, TorrentInfo};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::Json;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

// Подмножество qBittorrent WebUI API v2.15/2.16 (qBittorrent 5.x): всё, что умеет librqbit.
// В swagger не документируем — это чужой фиксированный протокол.

const QBT_VERSION: &str = "v5.3.2";
const WEBAPI_VERSION: &str = "2.16.2";
static RID: AtomicU64 = AtomicU64::new(1);

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn is_finished(t: &TorrentInfo) -> bool {
    t.status == "seeding" || t.progress >= 1.0
}

/// qBittorrent-состояние из нашего статуса
fn qbt_state(t: &TorrentInfo) -> &'static str {
    match t.status.as_str() {
        "error" => "error",
        "checking" => {
            if is_finished(t) { "checkingUP" } else { "checkingDL" }
        }
        "queued" => {
            if is_finished(t) { "queuedUP" } else { "queuedDL" }
        }
        "paused" => {
            if is_finished(t) { "stoppedUP" } else { "stoppedDL" }
        }
        "seeding" => {
            if t.up_speed > 0 { "uploading" } else { "stalledUP" }
        }
        _ => {
            if t.down_speed > 0 { "downloading" } else { "stalledDL" }
        }
    }
}

fn matches_filter(st: &str, finished: bool, filter: &str) -> bool {
    match filter {
        "all" | "" => true,
        "downloading" => !finished && !st.starts_with("stopped") && st != "error",
        "seeding" => finished && !st.starts_with("stopped") && !st.starts_with("queued") && st != "error",
        "completed" => finished,
        "stopped" | "paused" => st.starts_with("stopped"),
        "running" | "active" => !st.starts_with("stopped") && !st.starts_with("queued") && st != "error",
        "stalled" => st.starts_with("stalled"),
        "errored" => st == "error" || st == "missingFiles",
        "uploading" => st == "uploading",
        "inactive" => st.starts_with("stopped") || st.starts_with("queued"),
        // остальные имена состояний — точное совпадение
        other => st == other,
    }
}

pub fn to_qbt(t: &TorrentInfo) -> Value {
    let finished = is_finished(t);
    let time_active = now().saturating_sub(t.added_at);
    let seeding_time = t.completed_at.map(|c| now().saturating_sub(c)).unwrap_or(0);
    let lim = &t.limits;
    let piece_size = t.piece_size as u64;
    json!({
        "hash": t.hash, "infohash_v1": t.hash, "infohash_v2": "", "magnet_uri": t.magnet_uri,
        "name": t.name, "size": t.size, "total_size": t.size, "progress": t.progress,
        "downloaded": t.downloaded, "downloaded_session": t.downloaded,
        "uploaded": t.uploaded, "uploaded_session": t.uploaded,
        "amount_left": t.size.saturating_sub(t.downloaded), "completed": t.downloaded,
        "dlspeed": t.down_speed, "upspeed": t.up_speed,
        "eta": if finished { 8640000 } else { t.eta_sec },
        "ratio": t.ratio, "popularity": 0.0,
        "num_seeds": t.seeders, "num_leechs": t.peers, "num_complete": -1, "num_incomplete": -1,
        "state": qbt_state(t), "category": t.category.clone().unwrap_or_default(), "tags": t.tags.join(", "),
        "added_on": t.added_at, "completion_on": t.completed_at.map(|c| c as i64).unwrap_or(-1),
        "last_activity": 0, "time_active": time_active, "seeding_time": seeding_time,
        "dl_limit": t.down_limit, "up_limit": t.up_limit,
        "ratio_limit": if lim.ratio > 0.0 { lim.ratio } else { -2.0 },
        "seeding_time_limit": if lim.minutes > 0 { lim.minutes as i64 } else { -2 },
        "inactive_seeding_time_limit": if lim.inactive_minutes > 0 { lim.inactive_minutes as i64 } else { -2 },
        "share_limit_action": if lim.action == "remove" { "Remove" } else { "Pause" },
        "share_limits_mode": "MatchAny",
        "max_ratio": if lim.ratio > 0.0 { lim.ratio } else { -1.0 },
        "max_seeding_time": if lim.minutes > 0 { lim.minutes as i64 } else { -1 },
        "max_inactive_seeding_time": if lim.inactive_minutes > 0 { lim.inactive_minutes as i64 } else { -1 },
        "priority": t.priority, "private": t.private,
        "save_path": t.save_path, "content_path": t.content_path, "download_path": "",
        "root_path": format!("{}{}", t.save_path, t.name),
        "tracker": t.tracker, "trackers_count": t.trackers.len(), "availability": -1.0,
        "connections_count": t.peers, "connections_limit": 0,
        "piece_size": t.piece_size,
        "pieces_num": if piece_size > 0 { t.size.div_ceil(piece_size) } else { 0 },
        "pieces_have": if piece_size > 0 { t.downloaded / piece_size } else { 0 },
        "reannounce": 0, "total_wasted": 0, "has_metadata": t.num_files > 0,
        "seq_dl": false, "f_l_piece_prio": false, "super_seeding": false, "force_start": false,
        "auto_tmm": false, "comment": "", "created_by": "", "creation_date": -1,
    })
}

fn user_hashes(app: &App, user: &str, raw: &str) -> Vec<String> {
    let p = app.persist.lock().unwrap();
    if raw == "all" {
        p.torrents
            .iter()
            .filter(|(_, r)| r.subscribers.iter().any(|s| s == user))
            .map(|(h, _)| h.clone())
            .collect()
    } else {
        raw.split('|').map(|s| s.trim().to_string()).filter(|h| !h.is_empty()).collect()
    }
}

fn ok() -> Response {
    "Ok.".into_response()
}

fn err(code: StatusCode, msg: &str) -> Response {
    (code, msg.to_string()).into_response()
}

// --- app ---

pub async fn app_version() -> &'static str {
    QBT_VERSION
}

pub async fn app_webapi_version() -> &'static str {
    WEBAPI_VERSION
}

pub async fn app_build_info() -> Json<Value> {
    Json(json!({"bitness": 64, "boost": "", "libtorrent": "librqbit 9.1", "openssl": "", "platform": "linux", "qt": "", "zlib": ""}))
}


pub async fn app_default_save_path(State(app): State<App>) -> String {
    app.downloads_dir.display().to_string()
}

pub async fn app_network_interfaces() -> Json<Value> {
    Json(json!([{"name": "Any", "value": ""}]))
}

/// qbt-форма категорий: name -> {name, savePath, лимиты (-2 = глобальные, -1 = без лимита)}
pub fn categories_json(app: &App, p: &state::Persisted, user: &str) -> Value {
    let lim = p.category_limits.get(user);
    let mut m = serde_json::Map::new();
    for name in p.categories.get(user).cloned().unwrap_or_default() {
        let l = lim.and_then(|x| x.get(&name));
        let f = |v: f64, set: bool| if !set { -2.0 } else if v > 0.0 { v } else { -1.0 };
        let fi = |v: i64, set: bool| if !set { -2 } else if v > 0 { v } else { -1 };
        m.insert(
            name.clone(),
            json!({
                "name": name, "savePath": crate::torrent::save_path(&app.downloads_dir, Some(&name)),
                "download_path": null,
                "ratio_limit": f(l.map(|l| l.ratio).unwrap_or(0.0), l.is_some()),
                "seeding_time_limit": fi(l.map(|l| l.minutes as i64).unwrap_or(0), l.is_some()),
                "inactive_seeding_time_limit": fi(l.map(|l| l.inactive_minutes as i64).unwrap_or(0), l.is_some()),
                "share_limit_action": if l.map(|l| l.action == "remove").unwrap_or(false) { "Remove" } else { "Default" },
                "share_limits_mode": "Default",
            }),
        );
    }
    Value::Object(m)
}

pub fn preferences_json(app: &App, p: &state::Persisted) -> Value {
    let s = &p.settings;
    let sl = &s.share_limits;
    json!({
        "add_stopped_enabled": s.start_paused,
        "add_trackers": s.add_trackers.join("\n"), "add_trackers_enabled": !s.add_trackers.is_empty(),
        "alt_dl_limit": s.alt_dl_limit_bps, "alt_up_limit": s.alt_up_limit_bps, "scheduler_enabled": false,
        "auto_tmm_enabled": false, "dht": true, "lsd": true, "pex": true,
        "dl_limit": s.dl_limit_bps, "up_limit": s.up_limit_bps,
        "max_active_downloads": s.max_active_downloads, "max_active_uploads": s.max_active_uploads,
        "max_active_torrents": s.max_active_downloads + s.max_active_uploads,
        "queueing_enabled": s.max_active_downloads > 0 || s.max_active_uploads > 0,
        "max_ratio": if sl.ratio > 0.0 { sl.ratio } else { -1.0 }, "max_ratio_enabled": sl.ratio > 0.0,
        "max_ratio_act": if sl.action == "remove" { 1 } else { 0 },
        "max_seeding_time": if sl.minutes > 0 { sl.minutes as i64 } else { -1 }, "max_seeding_time_enabled": sl.minutes > 0,
        "max_inactive_seeding_time": if sl.inactive_minutes > 0 { sl.inactive_minutes as i64 } else { -1 },
        "max_inactive_seeding_time_enabled": sl.inactive_minutes > 0,
        "share_limits_mode": "MatchAny",
        "save_path": app.downloads_dir.display().to_string(),
        "temp_path_enabled": false, "temp_path": "",
        "listen_port": app.session.listen_addr().map(|a| a.port()).unwrap_or(0),
        "locale": "ru", "web_ui_username": "", "bypass_auth_subnet_whitelist_enabled": false,
        "confirm_torrent_deletion": true, "confirm_torrent_recheck": true, "confirm_remove_all_tags": true,
        "current_interface_name": "", "current_network_interface": "",
    })
}

pub async fn app_preferences(_user: CurrentUser, State(app): State<App>) -> Json<Value> {
    let p = app.persist.lock().unwrap();
    Json(preferences_json(&app, &p))
}

/// POST /api/v2/app/setPreferences {json: "..."} — применяем то, что поддерживаем
pub async fn app_set_preferences(admin: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    if !state::is_admin(&app.persist.lock().unwrap(), &admin.0) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let form = form_from(&headers, &body);
    let Some(raw) = form.get_first("json") else { return err(StatusCode::BAD_REQUEST, "json required") };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else { return err(StatusCode::BAD_REQUEST, "bad json") };
    let num = |k: &str| v.get(k).and_then(|x| x.as_f64()).map(|f| f.max(0.0) as u64);
    let numf = |k: &str| v.get(k).and_then(|x| x.as_f64()).map(|f| f.max(0.0));
    let flag = |k: &str| v.get(k).and_then(|x| x.as_bool());
    {
        let mut p = app.persist.lock().unwrap();
        let s = &mut p.settings;
        if let Some(x) = num("dl_limit") { s.dl_limit_bps = x; }
        if let Some(x) = num("up_limit") { s.up_limit_bps = x; }
        if let Some(x) = num("alt_dl_limit") { s.alt_dl_limit_bps = x; }
        if let Some(x) = num("alt_up_limit") { s.alt_up_limit_bps = x; }
        if let Some(x) = num("max_active_downloads") { s.max_active_downloads = x as u32; }
        if let Some(x) = num("max_active_uploads") { s.max_active_uploads = x as u32; }
        if flag("max_ratio_enabled") == Some(true) { s.share_limits.ratio = numf("max_ratio").unwrap_or(0.0); }
        if flag("max_ratio_enabled") == Some(false) { s.share_limits.ratio = 0.0; }
        if flag("max_seeding_time_enabled") == Some(true) { s.share_limits.minutes = num("max_seeding_time").unwrap_or(0); }
        if flag("max_seeding_time_enabled") == Some(false) { s.share_limits.minutes = 0; }
        if flag("max_inactive_seeding_time_enabled") == Some(true) { s.share_limits.inactive_minutes = num("max_inactive_seeding_time").unwrap_or(0); }
        if flag("max_inactive_seeding_time_enabled") == Some(false) { s.share_limits.inactive_minutes = 0; }
        if let Some(a) = v.get("max_ratio_act").and_then(|x| x.as_i64()) { s.share_limits.action = if a == 0 { "stop" } else { "remove" }.into(); }
        if let Some(t) = v.get("add_trackers").and_then(|x| x.as_str()) {
            s.add_trackers = t.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect();
        }
        if flag("add_trackers_enabled") == Some(false) { s.add_trackers.clear(); }
        if let Some(b) = flag("add_stopped_enabled") { s.start_paused = b; }
        if let Err(e) = s.validate() { return err(StatusCode::BAD_REQUEST, &e); }
        app.save(&p);
    }
    crate::torrent::apply_session_limits(&app);
    ok()
}

// --- auth ---

/// POST /api/v2/auth/login — form username/password (как у настоящего qBittorrent).
pub async fn v2_auth(State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let fields = form_from(&headers, &body);
    let user = fields.get_first("username").unwrap_or_default();
    let pass = fields.get_first("password").unwrap_or_default();
    match login_check(&app.auth, &app.persist, &user, &pass).await {
        Ok(token) => {
            let cookie = format!("{COOKIE_NAME}={token}; Max-Age=604800; Path=/; HttpOnly; SameSite=Lax");
            let mut resp = "Ok.".into_response();
            resp.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
            resp
        }
        Err(code) => match code {
            StatusCode::UNAUTHORIZED => err(StatusCode::FORBIDDEN, "Fails."),
            c => c.into_response(),
        },
    }
}

pub async fn v2_logout() -> Response {
    let cookie = format!("{COOKIE_NAME}=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax");
    let mut resp = "Ok.".into_response();
    resp.headers_mut().insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    resp
}

// --- torrents ---

/// POST /api/v2/torrents/add — multipart (urls|torrents, category, tags, paused, limits...) или urlencoded
pub async fn torrents_add(
    user: CurrentUser,
    State(app): State<App>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let form = form_from(&headers, &body);
    let g = |k: &str| form.get_first(k);
    let urls: Vec<String> = g("urls")
        .unwrap_or_default()
        .lines()
        .map(|s| s.trim().to_string())
        .filter(|u| !u.is_empty())
        .collect();
    let mut opts = AddOpts {
        category: g("category").filter(|c| !c.is_empty()),
        paused: g("paused").map(|v| v == "true").unwrap_or(false),
        trackers: Vec::new(),
        dl_limit: g("downloadLimit").and_then(|v| v.parse().ok()).unwrap_or(0),
        up_limit: g("uploadLimit").and_then(|v| v.parse().ok()).unwrap_or(0),
        ignore_start_paused: false,
    };
    if opts.dl_limit == u64::MAX { opts.dl_limit = 0; }
    if opts.up_limit == u64::MAX { opts.up_limit = 0; }
    let tags: Vec<String> = g("tags")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let ratio = g("ratioLimit").and_then(|v| v.parse::<f64>().ok()).filter(|v| *v >= 0.0);
    let minutes = g("seedingTimeLimit").and_then(|v| v.parse::<u64>().ok());
    let top = g("addToTopOfQueue").map(|v| v == "true").unwrap_or(false);

    let mut sources: Vec<librqbit::AddTorrent> = urls
        .iter()
        .map(|u| librqbit::AddTorrent::from_url(u.clone()))
        .collect();
    for b in &form.files {
        sources.push(librqbit::AddTorrent::from_bytes(b.clone()));
    }
    let mut added: Vec<String> = Vec::new();
    for source in sources {
        match add_torrent(&app, &user.0, source, &opts, tags.clone()).await {
            Ok((hash, _)) => added.push(hash),
            Err(e) => tracing::warn!("compat add: {e}"),
        }
    }
    if added.is_empty() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    if ratio.is_some() || minutes.is_some() {
        let mut p = app.persist.lock().unwrap();
        for h in &added {
            if let Some(r) = p.torrents.get_mut(h) {
                r.limits = Some(ShareLimits {
                    ratio: ratio.unwrap_or(0.0),
                    minutes: minutes.unwrap_or(0),
                    inactive_minutes: 0,
                    action: "stop".into(),
                });
            }
        }
        app.save(&p);
    }
    if top {
        let mut p = app.persist.lock().unwrap();
        state::priority_shift(&mut p, &added, 0, true, false);
        app.save(&p);
    }
    ok()
}

#[derive(Deserialize, Default)]
pub struct InfoQuery {
    pub filter: Option<String>,
    pub category: Option<String>,
    pub tags: Option<String>,
    pub hashes: Option<String>,
    pub sort: Option<String>,
    #[serde(default)]
    pub reverse: bool,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

/// Список торрентов пользователя в qbt-форме с фильтрами
pub fn qbt_list(app: &App, user: &str, q: &InfoQuery) -> Vec<Value> {
    let p = app.persist.lock().unwrap();
    let infos: Vec<TorrentInfo> = crate::torrent::list_user(app, &p, user, None)
        .into_iter()
        .filter(|t| match (&q.category, &t.category) {
            (Some(c), _) if !c.is_empty() => state::category_matches(t.category.as_deref(), c),
            _ => true,
        })
        .filter(|t| match &q.tags {
            Some(tags) if !tags.is_empty() => {
                let want: Vec<&str> = tags.split('|').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
                want.iter().all(|w| t.tags.iter().any(|x| x == w))
            }
            _ => true,
        })
        .filter(|t| match &q.hashes {
            Some(h) if h != "all" && !h.is_empty() => h.split('|').any(|x| x == t.hash),
            _ => true,
        })
        .collect();
    drop(p);
    let mut rows: Vec<(Value, TorrentInfo)> = infos
        .into_iter()
        .map(|t| {
            let v = to_qbt(&t);
            (v, t)
        })
        .collect();
    if let Some(f) = &q.filter {
        let f = f.clone();
        rows.retain(|(v, t)| matches_filter(v["state"].as_str().unwrap_or(""), is_finished(t), &f));
    }
    if let Some(key) = &q.sort {
        let key = key.clone();
        rows.sort_by(|a, b| {
            let o = cmp_val(&a.0[&key], &b.0[&key]);
            if q.reverse { o.reverse() } else { o }
        });
    }
    let offset = q.offset.unwrap_or(0);
    let mut out: Vec<Value> = rows.into_iter().map(|(v, _)| v).collect();
    if offset > 0 { out = out.split_off(offset.min(out.len())); }
    if let Some(l) = q.limit { out.truncate(l); }
    out
}

fn cmp_val(a: &Value, b: &Value) -> std::cmp::Ordering {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => {
            x.as_f64().partial_cmp(&y.as_f64()).unwrap_or(std::cmp::Ordering::Equal)
        }
        (Value::String(x), Value::String(y)) => x.to_lowercase().cmp(&y.to_lowercase()),
        (Value::Bool(x), Value::Bool(y)) => x.cmp(y),
        _ => a.to_string().cmp(&b.to_string()),
    }
}

/// GET /api/v2/torrents/info
pub async fn torrents_info(
    user: CurrentUser,
    State(app): State<App>,
    Query(q): Query<InfoQuery>,
) -> Response {
    Json(qbt_list(&app, &user.0, &q)).into_response()
}

#[derive(Deserialize)]
pub struct CountQuery {
    #[serde(default)]
    pub hashes: String,
}

/// GET /api/v2/torrents/count
pub async fn torrents_count(user: CurrentUser, State(app): State<App>, Query(q): Query<CountQuery>) -> Json<Value> {
    let rows = qbt_list(&app, &user.0, &InfoQuery { hashes: Some(q.hashes), ..Default::default() });
    let state_of = |v: &Value| v["state"].as_str().unwrap_or("").to_string();
    let finished = |v: &Value| v["progress"].as_f64().unwrap_or(0.0) >= 1.0;
    let c = |f: &str| rows.iter().filter(|v| matches_filter(&state_of(v), finished(v), f)).count();
    Json(json!({
        "total": rows.len(), "downloading": c("downloading"), "seeding": c("seeding"), "completed": c("completed"),
        "stopped": c("stopped"), "active": c("running"), "inactive": c("inactive"), "errored": c("errored"),
        "stalled": c("stalled"),
    }))
}

/// POST /api/v2/torrents/delete — отписка; файлы переживут, пока не ушёл последний подписчик.
pub async fn torrents_delete(
    user: CurrentUser,
    State(app): State<App>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let form = form_from(&headers, &body);
    let hashes = user_hashes(&app, &user.0, &form.get_first("hashes").unwrap_or_default());
    let delete_files = form.get_first("deleteFiles").map(|v| v == "true").unwrap_or(false);
    for hash in hashes {
        let (id, still_used) = {
            let mut p = app.persist.lock().unwrap();
            let id = p.torrents.get(&hash).filter(|r| r.subscribers.iter().any(|s| s == &user.0)).map(|r| r.id);
            let still = id.map(|_| state::unsubscribe(&mut p, &hash, &user.0));
            app.save(&p);
            (id, still == Some(false))
        };
        if !still_used {
            if let Some(id) = id {
                app.queued.lock().unwrap().remove(&hash);
                crate::torrent::remove(&app.session, id, delete_files).await.ok();
            }
        }
    }
    ok()
}

async fn pause_resume(app: &App, username: &str, form: &Form, pause: bool) {
    let hashes = user_hashes(app, username, &form.get_first("hashes").unwrap_or_default());
    for hash in hashes {
        let (id, desired_running) = {
            let mut p = app.persist.lock().unwrap();
            let is_subscriber = p
                .torrents
                .get(&hash)
                .map(|rec| rec.subscribers.iter().any(|s| s == username))
                .unwrap_or(false);
            let d = if is_subscriber {
                Some(if pause {
                    state::user_pause(&mut p, &hash, username)
                } else {
                    state::user_resume(&mut p, &hash, username, false)
                })
            } else {
                None
            };
            let id = p.torrents.get(&hash).map(|rec| rec.id);
            app.save(&p);
            (id, d)
        };
        if let (Some(id), Some(desired)) = (id, desired_running) {
            let queued = app.queued.lock().unwrap().contains(&hash);
            let r = if desired && !(queued && !pause) {
                crate::torrent::resume(&app.session, id).await
            } else if !desired {
                crate::torrent::pause(&app.session, id).await
            } else {
                Ok(())
            };
            if let Err(e) = r {
                tracing::warn!("compat pause/resume {hash}: {e}");
            }
        }
    }
}

/// POST /api/v2/torrents/pause|stop и /resume|start
pub async fn torrents_pause(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    pause_resume(&app, &user.0, &form_from(&headers, &body), true).await;
    ok()
}

pub async fn torrents_resume(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    pause_resume(&app, &user.0, &form_from(&headers, &body), false).await;
    ok()
}

/// POST /api/v2/torrents/setCategory {hashes, category}
pub async fn torrents_set_category(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let form = form_from(&headers, &body);
    let hashes = user_hashes(&app, &user.0, &form.get_first("hashes").unwrap_or_default());
    let cat = form.get_first("category").filter(|c| !c.is_empty());
    let mut last: Option<String> = None;
    for h in hashes {
        if let Err(e) = set_category(&app, &user.0, &h, cat.clone()).await {
            last = Some(e);
        }
    }
    match last {
        Some(e) => err(StatusCode::CONFLICT, &e),
        None => ok(),
    }
}

/// POST /api/v2/torrents/setLocation {hashes, location} — только внутри downloads/ и для завершённых
pub async fn torrents_set_location(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let form = form_from(&headers, &body);
    let hashes = user_hashes(&app, &user.0, &form.get_first("hashes").unwrap_or_default());
    let Some(loc) = form.get_first("location") else { return err(StatusCode::BAD_REQUEST, "location required") };
    let rel = match loc.strip_prefix(&format!("{}", app.downloads_dir.display())) {
        Some(r) => r.trim_matches('/').to_string(),
        None => return err(StatusCode::BAD_REQUEST, "location must be inside downloads dir"),
    };
    let mut last: Option<String> = None;
    for h in hashes {
        if let Err(e) = set_category(&app, &user.0, &h, Some(rel.clone())).await {
            last = Some(e);
        }
    }
    match last {
        Some(e) => err(StatusCode::CONFLICT, &e),
        None => ok(),
    }
}

/// POST /api/v2/torrents/rename — librqbit не умеет переименовывать
pub async fn torrents_rename() -> Response {
    err(StatusCode::BAD_REQUEST, "rename is not supported by librqbit")
}

/// POST /api/v2/torrents/recheck|reannounce|setForceStart|setSuperSeeding|toggleSequentialDownload|toggleFirstLastPiecePrio
/// — librqbit этого не умеет; отвечаем Ok., чтобы клиенты не падали
pub async fn torrents_noop() -> Response {
    ok()
}

fn set_speed(app: &App, user: &str, form: &Form, dl: bool) {
    let hashes = user_hashes(app, user, &form.get_first("hashes").unwrap_or_default());
    let limit = form.get_first("limit").and_then(|v| v.parse::<i64>().ok()).unwrap_or(-1).max(0) as u64;
    let mut p = app.persist.lock().unwrap();
    for h in hashes {
        if let Some(r) = p.torrents.get_mut(&h) {
            if r.subscribers.iter().any(|s| s == user) {
                if dl { r.dl_limit = limit; } else { r.up_limit = limit; }
            }
        }
    }
    app.save(&p);
}

pub async fn torrents_set_download_limit(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    set_speed(&app, &user.0, &form_from(&headers, &body), true);
    ok()
}

pub async fn torrents_set_upload_limit(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    set_speed(&app, &user.0, &form_from(&headers, &body), false);
    ok()
}

/// POST /api/v2/torrents/setShareLimits {hashes, ratioLimit, seedingTimeMinutes, inactiveSeedingTimeMinutes, shareAction}
pub async fn torrents_set_share_limits(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let form = form_from(&headers, &body);
    let hashes = user_hashes(&app, &user.0, &form.get_first("hashes").unwrap_or_default());
    let num = |k: &str| form.get_first(k).and_then(|v| v.parse::<f64>().ok());
    let ratio = num("ratioLimit").unwrap_or(-2.0);
    let minutes = num("seedingTimeMinutes").unwrap_or(-2.0);
    let inactive = num("inactiveSeedingTimeMinutes").unwrap_or(-2.0);
    let action = form.get_first("shareAction").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let mut p = app.persist.lock().unwrap();
    for h in hashes {
        if let Some(r) = p.torrents.get_mut(&h) {
            if !r.subscribers.iter().any(|s| s == &user.0) { continue; }
            r.limits = if ratio <= -1.5 && minutes <= -1.5 && inactive <= -1.5 {
                None
            } else {
                Some(ShareLimits {
                    ratio: ratio.max(0.0),
                    minutes: minutes.max(0.0) as u64,
                    inactive_minutes: inactive.max(0.0) as u64,
                    action: if action == 0 { "stop" } else { "remove" }.into(),
                })
            };
            r.seeding_paused = None;
        }
    }
    app.save(&p);
    ok()
}

async fn shift_prio(app: &App, user: &str, form: &Form, delta: i32, top: bool, bottom: bool) {
    let hashes = user_hashes(app, user, &form.get_first("hashes").unwrap_or_default());
    let mut p = app.persist.lock().unwrap();
    state::priority_shift(&mut p, &hashes, delta, top, bottom);
    app.save(&p);
}

pub async fn torrents_top_prio(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    shift_prio(&app, &user.0, &form_from(&headers, &body), 0, true, false).await;
    ok()
}
pub async fn torrents_bottom_prio(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    shift_prio(&app, &user.0, &form_from(&headers, &body), 0, false, true).await;
    ok()
}
pub async fn torrents_increase_prio(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    shift_prio(&app, &user.0, &form_from(&headers, &body), -1, false, false).await;
    ok()
}
pub async fn torrents_decrease_prio(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    shift_prio(&app, &user.0, &form_from(&headers, &body), 1, false, false).await;
    ok()
}

/// POST /api/v2/torrents/filePrio {hash, id (index|all), priority (0 = skip, иначе качать)}
pub async fn torrents_file_prio(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let form = form_from(&headers, &body);
    let Some(hash) = form.get_first("hash") else { return err(StatusCode::BAD_REQUEST, "hash required") };
    let Some((_, t)) = own_torrent(&app, &user.0, &hash) else { return StatusCode::NOT_FOUND.into_response() };
    let prio = form.get_first("priority").and_then(|v| v.parse::<i32>().ok()).unwrap_or(1);
    let n = t.with_metadata(|m| m.file_infos.len()).unwrap_or(0);
    let wanted: std::collections::HashSet<usize> = match form.get_first("id").as_deref() {
        Some("all") => {
            if prio == 0 { std::collections::HashSet::new() } else { (0..n).collect() }
        }
        Some(id) => {
            let mut w = crate::torrent::wanted_files(&t).unwrap_or_else(|| (0..n).collect());
            if let Ok(i) = id.parse::<usize>() {
                if prio == 0 { w.remove(&i); } else if i < n { w.insert(i); }
            }
            w
        }
        None => return err(StatusCode::BAD_REQUEST, "id required"),
    };
    match crate::torrent::set_wanted_files(&app, &t, wanted).await {
        Ok(_) => ok(),
        Err(e) => err(StatusCode::CONFLICT, &e.to_string()),
    }
}

/// POST /api/v2/torrents/addPeers — librqbit не добавляет пиров на лету
pub async fn torrents_add_peers() -> Response {
    err(StatusCode::BAD_REQUEST, "addPeers is not supported by librqbit")
}

// --- категории / теги ---

pub async fn torrents_categories(user: CurrentUser, State(app): State<App>) -> Json<Value> {
    let p = app.persist.lock().unwrap();
    Json(categories_json(&app, &p, &user.0))
}

/// qbt-значение лимита -> (set, value): -2 = глобальные, -1 = без лимита, >=0 = значение
fn lim_f(v: Option<f64>) -> (bool, f64) {
    match v {
        Some(x) if x >= 0.0 => (true, x),
        Some(x) if x > -1.5 => (true, 0.0),
        _ => (false, 0.0),
    }
}

pub async fn torrents_create_category(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let form = form_from(&headers, &body);
    let Some(cats) = form.get_first("categories") else { return err(StatusCode::BAD_REQUEST, "categories required") };
    let num = |k: &str| form.get_first(k).and_then(|v| v.parse::<f64>().ok());
    let (rs, rv) = lim_f(num("ratioLimit"));
    let (ms, mv) = lim_f(num("seedingTimeLimit"));
    let (is, iv) = lim_f(num("inactiveSeedingTimeLimit"));
    let mut p = app.persist.lock().unwrap();
    for name in cats.lines().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        state::category_add(&mut p, &user.0, name);
        if rs || ms || is {
            state::category_set_limits(
                &mut p,
                &user.0,
                name,
                ShareLimits { ratio: rv, minutes: mv as u64, inactive_minutes: iv as u64, action: "stop".into() },
            );
        }
    }
    app.save(&p);
    ok()
}

pub async fn torrents_edit_category(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let form = form_from(&headers, &body);
    let Some(cats) = form.get_first("categories") else { return err(StatusCode::BAD_REQUEST, "categories required") };
    let num = |k: &str| form.get_first(k).and_then(|v| v.parse::<f64>().ok());
    let (rs, rv) = lim_f(num("ratioLimit"));
    let (ms, mv) = lim_f(num("seedingTimeLimit"));
    let (is, iv) = lim_f(num("inactiveSeedingTimeLimit"));
    let mut p = app.persist.lock().unwrap();
    for name in cats.lines().map(|s| s.trim()).filter(|s| !s.is_empty()) {
        if rs || ms || is {
            state::category_set_limits(
                &mut p,
                &user.0,
                name,
                ShareLimits { ratio: rv, minutes: mv as u64, inactive_minutes: iv as u64, action: "stop".into() },
            );
        } else if let Some(m) = p.category_limits.get_mut(&user.0) {
            m.remove(name);
        }
    }
    app.save(&p);
    ok()
}

pub async fn torrents_remove_categories(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    let form = form_from(&headers, &body);
    let mut p = app.persist.lock().unwrap();
    for name in form.get_first("categories").unwrap_or_default().split('\n').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        state::category_delete(&mut p, &user.0, name);
    }
    app.save(&p);
    ok()
}

pub async fn torrents_tags(user: CurrentUser, State(app): State<App>) -> Json<Value> {
    let p = app.persist.lock().unwrap();
    Json(json!(p.tags.get(&user.0).cloned().unwrap_or_default()))
}

async fn edit_tags(app: &App, user: &str, form: &Form, mode: u8) {
    // mode: 0 add, 1 remove, 2 set
    let hashes = user_hashes(app, user, &form.get_first("hashes").unwrap_or_default());
    let tags: Vec<String> = form
        .get_first("tags")
        .unwrap_or_default()
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let mut p = app.persist.lock().unwrap();
    for h in hashes {
        let Some(cur) = p.torrents.get(&h).map(|r| state::torrent_tags(r, user)) else { continue };
        let new: Vec<String> = match mode {
            0 => { let mut v = cur; for t in &tags { if !v.contains(t) { v.push(t.clone()); } } v }
            1 => {
                if tags.is_empty() { Vec::new() } else { cur.into_iter().filter(|t| !tags.contains(t)).collect() }
            }
            _ => tags.clone(),
        };
        state::set_torrent_tags(&mut p, &h, user, new);
    }
    app.save(&p);
}

pub async fn torrents_add_tags(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    edit_tags(&app, &user.0, &form_from(&headers, &body), 0).await;
    ok()
}
pub async fn torrents_remove_tags(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    edit_tags(&app, &user.0, &form_from(&headers, &body), 1).await;
    ok()
}
pub async fn torrents_set_tags(user: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    edit_tags(&app, &user.0, &form_from(&headers, &body), 2).await;
    ok()
}

// --- детали торрента ---

#[derive(Deserialize)]
pub struct HashQuery {
    pub hash: String,
}

pub async fn torrents_properties(user: CurrentUser, State(app): State<App>, Query(q): Query<HashQuery>) -> Response {
    let Some((rec, t)) = own_torrent(&app, &user.0, &q.hash) else { return StatusCode::NOT_FOUND.into_response() };
    let p = app.persist.lock().unwrap();
    let info = crate::torrent::build_info(&app, &p, &q.hash, &rec, &t, Some(&user.0));
    drop(p);
    let stats = t.stats();
    let time_elapsed = now().saturating_sub(rec.added_at);
    let seeding_time = rec.completed_at.map(|c| now().saturating_sub(c)).unwrap_or(0);
    let dl_avg = stats
        .live
        .as_ref()
        .map(|l| {
            if l.snapshot.total_piece_download_ms > 0 {
                l.snapshot.downloaded_and_checked_bytes.saturating_mul(1000) / l.snapshot.total_piece_download_ms
            } else {
                0
            }
        })
        .unwrap_or(0);
    Json(json!({
        "addition_date": rec.added_at, "availability": -1.0, "comment": "", "completion_date": rec.completed_at.map(|c| c as i64).unwrap_or(-1),
        "created_by": "", "creation_date": -1, "dl_limit": if info.down_limit > 0 { info.down_limit as i64 } else { -1 },
        "dl_speed": info.down_speed, "dl_speed_avg": dl_avg, "download_path": "", "eta": info.eta_sec,
        "has_metadata": info.num_files > 0, "hash": q.hash, "infohash_v1": q.hash, "infohash_v2": "",
        "is_private": info.private, "last_seen": rec.completed_at.map(|c| c as i64).unwrap_or(-1), "name": info.name,
        "nb_connections": info.peers, "nb_connections_limit": 0, "peers": info.peers, "peers_total": -1,
        "piece_size": info.piece_size, "pieces_have": info.downloaded / info.piece_size.max(1) as u64,
        "pieces_num": if info.piece_size > 0 { info.size.div_ceil(info.piece_size as u64) } else { 0 },
        "popularity": 0.0, "private": info.private, "progress": info.progress, "reannounce": 0,
        "save_path": info.save_path, "seeding_time": seeding_time, "seeds": info.seeders, "seeds_total": -1,
        "share_ratio": info.ratio, "time_elapsed": time_elapsed, "total_downloaded": info.downloaded,
        "total_downloaded_session": info.downloaded, "total_size": info.size, "total_uploaded": info.uploaded,
        "total_uploaded_session": info.uploaded, "total_wasted": 0,
        "up_limit": if info.up_limit > 0 { info.up_limit as i64 } else { -1 },
        "up_speed": info.up_speed, "up_speed_avg": if seeding_time > 0 { info.uploaded / seeding_time } else { 0 },
    }))
    .into_response()
}

pub async fn torrents_trackers(user: CurrentUser, State(app): State<App>, Query(q): Query<HashQuery>) -> Response {
    let Some((_, t)) = own_torrent(&app, &user.0, &q.hash) else { return StatusCode::NOT_FOUND.into_response() };
    Json(crate::detail::trackers_list(&app, &t)).into_response()
}

pub async fn torrents_webseeds() -> Json<Value> {
    Json(json!([]))
}

pub async fn torrents_files(user: CurrentUser, State(app): State<App>, Query(q): Query<HashQuery>) -> Response {
    let Some((_, t)) = own_torrent(&app, &user.0, &q.hash) else { return StatusCode::NOT_FOUND.into_response() };
    Json(crate::detail::files_list(&t)).into_response()
}

/// pieceStates: приближение по прогрессу (2 = есть, 0 = нет) — librqbit не отдаёт карту кусков
pub async fn torrents_piece_states(user: CurrentUser, State(app): State<App>, Query(q): Query<HashQuery>) -> Response {
    let Some((_, t)) = own_torrent(&app, &user.0, &q.hash) else { return StatusCode::NOT_FOUND.into_response() };
    let st = t.stats();
    let ps = t.with_metadata(|m| m.info.info().piece_length).unwrap_or(0).max(1) as u64;
    let total = st.total_bytes.div_ceil(ps) as usize;
    let have = (st.progress_bytes / ps) as usize;
    let mut v = vec![0i32; total];
    for (i, s) in v.iter_mut().enumerate() {
        if i < have { *s = 2; }
    }
    Json(json!(v)).into_response()
}

pub async fn torrents_piece_hashes(user: CurrentUser, State(app): State<App>, Query(q): Query<HashQuery>) -> Response {
    let Some((_, t)) = own_torrent(&app, &user.0, &q.hash) else { return StatusCode::NOT_FOUND.into_response() };
    Json(json!(crate::torrent::piece_hashes(&t))).into_response()
}

pub async fn torrents_export(user: CurrentUser, State(app): State<App>, Query(q): Query<HashQuery>) -> Response {
    crate::detail::export_torrent(user, State(app), axum::extract::Path(q.hash)).await
}

// --- transfer ---

pub async fn transfer_info(_user: CurrentUser, State(app): State<App>) -> Json<Value> {
    Json(crate::system::transfer_json(&app))
}

pub async fn transfer_set_download_limit(admin: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    if !state::is_admin(&app.persist.lock().unwrap(), &admin.0) { return StatusCode::FORBIDDEN.into_response(); }
    let form = form_from(&headers, &body);
    let limit = form.get_first("limit").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0).max(0) as u64;
    {
        let mut p = app.persist.lock().unwrap();
        p.settings.dl_limit_bps = limit;
        app.save(&p);
    }
    crate::torrent::apply_session_limits(&app);
    ok()
}

pub async fn transfer_set_upload_limit(admin: CurrentUser, State(app): State<App>, headers: HeaderMap, body: Bytes) -> Response {
    if !state::is_admin(&app.persist.lock().unwrap(), &admin.0) { return StatusCode::FORBIDDEN.into_response(); }
    let form = form_from(&headers, &body);
    let limit = form.get_first("limit").and_then(|v| v.parse::<i64>().ok()).unwrap_or(0).max(0) as u64;
    {
        let mut p = app.persist.lock().unwrap();
        p.settings.up_limit_bps = limit;
        app.save(&p);
    }
    crate::torrent::apply_session_limits(&app);
    ok()
}

async fn set_alt(app: &App, user: &str, on: Option<bool>) -> Response {
    if !state::is_admin(&app.persist.lock().unwrap(), user) { return StatusCode::FORBIDDEN.into_response(); }
    {
        let mut p = app.persist.lock().unwrap();
        p.settings.alt_enabled = on.unwrap_or(!p.settings.alt_enabled);
        app.save(&p);
    }
    crate::torrent::apply_session_limits(app);
    ok()
}

pub async fn transfer_toggle_alt(admin: CurrentUser, State(app): State<App>) -> Response {
    set_alt(&app, &admin.0, None).await
}

#[derive(Deserialize)]
pub struct ModeQuery {
    pub mode: Option<String>,
}

pub async fn transfer_set_alt_mode(admin: CurrentUser, State(app): State<App>, Query(q): Query<ModeQuery>) -> Response {
    let on = q.mode.as_deref() == Some("alternative");
    set_alt(&app, &admin.0, Some(on)).await
}

// --- sync ---

pub fn server_state(app: &App) -> Value {
    let tr = crate::system::transfer_json(app);
    let p = app.persist.lock().unwrap();
    let queueing = p.settings.max_active_downloads > 0 || p.settings.max_active_uploads > 0;
    drop(p);
    let g = |k: &str| tr[k].clone();
    json!({
        "alltime_dl": g("alltime_dl"), "alltime_ul": g("alltime_ul"), "average_time_queue": 0,
        "connection_status": g("connection_status"), "dht_nodes": g("dht_nodes"),
        "dl_info_data": g("dl_info_data"), "dl_info_speed": g("dl_info_speed"), "dl_rate_limit": g("dl_rate_limit"),
        "free_space_on_disk": g("free_space_on_disk"), "global_ratio": g("global_ratio"),
        "last_external_address_v4": "", "last_external_address_v6": "",
        "queued_io_jobs": 0, "queued_tracker_announces": 0, "queueing": queueing,
        "read_cache_hits": "0", "read_cache_overload": "0", "refresh_interval": 2000, "request_latency": 0,
        "session_state": false, "total_buffers_size": 0, "total_peer_connections": g("total_peer_connections"),
        "total_queued_size": app.queued.lock().unwrap().len(), "total_wasted_session": 0,
        "up_info_data": g("up_info_data"), "up_info_speed": g("up_info_speed"), "up_rate_limit": g("up_rate_limit"),
        "use_alt_speed_limits": g("use_alt_speed_limits"), "write_cache_overload": "0",
    })
}

#[derive(Deserialize, Default)]
pub struct SyncQuery {
    #[serde(default)]
    pub rid: u64,
}

/// GET /api/v2/sync/maindata?rid=N — инкрементальный снимок как в qBittorrent
pub async fn sync_maindata(user: CurrentUser, State(app): State<App>, Query(q): Query<SyncQuery>) -> Response {
    let p = app.persist.lock().unwrap();
    let torrents: HashMap<String, Value> = crate::torrent::list_user(&app, &p, &user.0, None)
        .into_iter()
        .map(|t| (t.hash.clone(), to_qbt(&t)))
        .collect();
    let categories = categories_json(&app, &p, &user.0);
    let tags = p.tags.get(&user.0).cloned().unwrap_or_default();
    let trackers = crate::torrent::trackers_map(&app, &p, &user.0);
    drop(p);
    let mut resp = json!({ "server_state": server_state(&app) });
    let mut sync = app.sync.lock().unwrap();
    let new_rid = RID.fetch_add(1, Ordering::Relaxed);
    resp["rid"] = json!(new_rid);
    let old = if q.rid > 0 { sync.remove(&q.rid) } else { None };
    match old {
        Some(old) => {
            resp["full_update"] = json!(false);
            let changed: serde_json::Map<String, Value> = torrents
                .iter()
                .filter(|(h, v)| old.torrents.get(*h) != Some(*v))
                .map(|(h, v)| (h.clone(), v.clone()))
                .collect();
            let removed: Vec<&String> = old.torrents.keys().filter(|h| !torrents.contains_key(*h)).collect();
            if !changed.is_empty() { resp["torrents"] = Value::Object(changed); }
            if !removed.is_empty() { resp["torrents_removed"] = json!(removed); }
            if old.categories != categories {
                let old_keys: Vec<&String> = old.categories.as_object().map(|m| m.keys().collect()).unwrap_or_default();
                let removed: Vec<&String> = old_keys.into_iter().filter(|k| categories.get(k).is_none()).collect();
                resp["categories"] = categories.clone();
                if !removed.is_empty() { resp["categories_removed"] = json!(removed); }
            }
            if old.tags != tags { resp["tags"] = json!(tags); }
            if old.trackers != trackers { resp["trackers"] = json!(trackers); }
        }
        None => {
            resp["full_update"] = json!(true);
            resp["torrents"] = json!(torrents);
            resp["categories"] = categories.clone();
            resp["tags"] = json!(tags);
            resp["trackers"] = json!(trackers);
        }
    }
    // ponytail: состояния sync копятся по rid; чистим всё раз в 500 клиентов (дома их единицы)
    if sync.len() > 500 {
        sync.clear();
    }
    sync.insert(new_rid, SyncState { torrents, categories, tags, trackers });
    Json(resp).into_response()
}

/// GET /api/v2/sync/torrentPeers?hash= — всегда полный снимок
pub async fn sync_torrent_peers(user: CurrentUser, State(app): State<App>, Query(q): Query<HashQuery>) -> Response {
    let Some((_, t)) = own_torrent(&app, &user.0, &q.hash) else { return StatusCode::NOT_FOUND.into_response() };
    Json(crate::detail::peers_snapshot(&t)).into_response()
}

// --- log ---

#[derive(Deserialize, Default)]
pub struct LogQuery {
    pub last_known_id: Option<i64>,
}

pub async fn log_main(_user: CurrentUser, State(app): State<App>, Query(q): Query<LogQuery>) -> Json<Value> {
    let out: Vec<Value> = app
        .log
        .entries(q.last_known_id.unwrap_or(-1).max(0) as u64)
        .into_iter()
        .map(|(id, line)| {
            let ty = match crate::logbuf::level_of(&line) {
                "ERROR" => 4,
                "WARN" => 2,
                _ => 1,
            };
            json!({ "id": id, "message": line, "timestamp": now(), "type": ty })
        })
        .collect();
    Json(json!(out))
}

pub async fn log_peers() -> Json<Value> {
    Json(json!([]))
}

// --- парсеры форм: urlencoded + бинарно-безопасный multipart, без новых крейтов ---

#[derive(Default)]
pub(crate) struct Form {
    fields: Vec<(String, String)>,
    /// все файлы (части с filename=) сырыми байтами
    pub files: Vec<Bytes>,
}

impl Form {
    fn get_first(&self, name: &str) -> Option<String> {
        self.fields.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone())
    }
}

fn parse_form(body: &Bytes) -> Form {
    let mut f = Form::default();
    for pair in std::str::from_utf8(body).unwrap_or("").split('&') {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        f.fields.push((percent_decode(k), percent_decode(v)));
    }
    f
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 3 <= b.len() {
            if let Ok(v) = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or(""), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(if b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn find(haystack: &[u8], needle: &[u8], from: usize) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() || from > haystack.len() - needle.len() {
        return None;
    }
    (from..=haystack.len() - needle.len()).find(|&i| &haystack[i..i + needle.len()] == needle)
}

fn boundary_of(content_type: &str) -> Option<Vec<u8>> {
    content_type
        .split(';')
        .map(|s| s.trim())
        .find_map(|s| s.strip_prefix("boundary="))
        .map(|b| format!("--{}", b.trim_matches('"')).into_bytes())
}

fn parse_multipart_with_boundary(body: &Bytes, boundary: &[u8]) -> Form {
    let mut form = Form::default();
    let mut pos = find(body, boundary, 0).unwrap_or(body.len());
    while pos < body.len() {
        let after = pos + boundary.len();
        if body.get(after..after + 2) == Some(b"--") {
            break;
        }
        let head_start = after + 2; // \r\n
        let Some(head_end) = find(body, b"\r\n\r\n", head_start) else { break };
        let head = String::from_utf8_lossy(&body[head_start..head_end]).to_string();
        let data_start = head_end + 4;
        let data_end = find(body, boundary, data_start).unwrap_or(body.len());
        let data_end = data_end.saturating_sub(2); // \r\n перед следующим boundary
        let name = head
            .split(';')
            .map(|s| s.trim())
            .find_map(|s| s.strip_prefix("name=\""))
            .map(|n| n.trim_end_matches('"').to_string())
            .unwrap_or_default();
        if head.contains("filename=") {
            form.files.push(Bytes::copy_from_slice(&body[data_start..data_end.min(body.len())]));
        } else if !name.is_empty() {
            let value = String::from_utf8_lossy(&body[data_start..data_end.min(body.len())]).into_owned();
            form.fields.push((name, value));
        }
        pos = find(body, boundary, data_end + 2).unwrap_or(body.len());
    }
    form
}

/// Единая точка: multipart (binary-safe) или urlencoded.
pub fn form_from(headers: &HeaderMap, body: &Bytes) -> Form {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if ct.contains("multipart") {
        match boundary_of(ct) {
            Some(b) => parse_multipart_with_boundary(body, &b),
            None => Form::default(),
        }
    } else {
        parse_form(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(status: &str, progress: f64, dl: u64, up: u64) -> TorrentInfo {
        let mut r = crate::state::TorrentRec::new(1, None, "u");
        r.added_at = 0;
        TorrentInfo {
            hash: "h".into(), id: 1, name: "n".into(), category: None, tags: vec![], subscribers: vec!["u".into()], mine: true,
            shared: false, folder: String::new(), progress, size: 100, downloaded: (progress * 100.0) as u64, uploaded: 0, ratio: 0.0,
            down_speed: dl, up_speed: up, eta_sec: 0, peers: 0, seeders: 0, status: status.into(), error: None,
            added_at: 0, completed_at: None, user_paused: false, queued: false, forced: false, seeding_paused: None,
            down_limit: 0, up_limit: 0, limits: Default::default(), priority: 0, trackers: vec![], tracker: String::new(),
            save_path: "/d/".into(), content_path: "/d/n".into(), piece_size: 0, num_files: 1, private: false,
            magnet_uri: String::new(),
        }
    }

    #[test]
    fn state_and_filter_mapping() {
        assert_eq!(qbt_state(&t("downloading", 0.5, 10, 0)), "downloading");
        assert_eq!(qbt_state(&t("downloading", 0.5, 0, 0)), "stalledDL");
        assert_eq!(qbt_state(&t("seeding", 1.0, 0, 10)), "uploading");
        assert_eq!(qbt_state(&t("seeding", 1.0, 0, 0)), "stalledUP");
        assert_eq!(qbt_state(&t("paused", 0.5, 0, 0)), "stoppedDL");
        assert_eq!(qbt_state(&t("queued", 1.0, 0, 0)), "queuedUP");
        assert_eq!(qbt_state(&t("error", 0.5, 0, 0)), "error");
        let f = |st: &str, fin: bool, filter: &str| matches_filter(st, fin, filter);
        assert!(f("stalledUP", true, "seeding") && f("stoppedUP", true, "completed") && !f("stoppedUP", true, "seeding"));
        assert!(f("stoppedDL", false, "stopped") && f("queuedDL", false, "downloading") && !f("queuedDL", false, "running"));
        assert!(f("stalledDL", false, "stalled") && f("error", false, "errored") && f("all", false, "all"));
    }

    #[test]
    fn multipart_parses_fields_and_files() {
        let body: Bytes = Bytes::from_static(
            b"--XX\r\nContent-Disposition: form-data; name=\"urls\"\r\n\r\nmagnet:?x\r\n--XX\r\nContent-Disposition: form-data; name=\"torrents\"; filename=\"a.torrent\"\r\nContent-Type: application/x-bittorrent\r\n\r\nd4:infod6:lengthi1eee\r\n--XX--\r\n",
        );
        let mut h = HeaderMap::new();
        h.insert(header::CONTENT_TYPE, HeaderValue::from_static("multipart/form-data; boundary=XX"));
        let form = form_from(&h, &body);
        assert_eq!(form.get_first("urls").as_deref(), Some("magnet:?x"));
        assert_eq!(form.files, vec![Bytes::from_static(b"d4:infod6:lengthi1eee")]);
        let h2 = HeaderMap::new();
        let form = form_from(&h2, &Bytes::from_static(b"hashes=all&deleteFiles=true&category=movies%2Fhd"));
        assert_eq!(form.get_first("hashes").as_deref(), Some("all"));
        assert_eq!(form.get_first("category").as_deref(), Some("movies/hd"));
    }

    #[test]
    fn limits_from_qbt_values() {
        assert_eq!(lim_f(Some(2.0)), (true, 2.0));
        assert_eq!(lim_f(Some(-1.0)), (true, 0.0)); // без лимита
        assert_eq!(lim_f(Some(-2.0)), (false, 0.0)); // глобальные
        assert_eq!(lim_f(None), (false, 0.0));
    }
}
