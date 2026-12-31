// Системное: настройки, скорость/статус-бар, журнал, статистика, создание .torrent.

use crate::api::{admin_only, App};
use crate::auth::CurrentUser;
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::Json;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{json, Value};

/// Свободное место на диске (statvfs; libc уже в дереве зависимостей)
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    let c = std::ffi::CString::new(path.as_os_str().to_str()?).ok()?;
    // SAFETY: statvfs заполняет структуру по указателю; zeroed — валидное начальное значение
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c.as_ptr(), &mut st) };
    if rc != 0 {
        return None;
    }
    Some(st.f_bavail as u64 * st.f_frsize as u64)
}

/// GET /settings — читать могут все (фронт показывает лимиты), менять — админ.
pub async fn get_settings(_user: CurrentUser, State(app): State<App>) -> Json<crate::state::Settings> {
    let s = app.persist.lock().unwrap().settings.clone();
    Json(s)
}

fn apply(app: &App) {
    crate::torrent::apply_session_limits(app);
}

/// POST /settings — заменить настройки целиком (админ)
pub async fn post_settings(admin: CurrentUser, State(app): State<App>, Json(req): Json<crate::state::Settings>) -> Response {
    if let Some(r) = admin_only(&app, &admin.0) { return r; }
    if let Err(e) = req.validate() {
        return (StatusCode::BAD_REQUEST, e).into_response();
    }
    {
        let mut p = app.persist.lock().unwrap();
        p.settings = req;
        app.save(&p);
    }
    apply(&app);
    StatusCode::OK.into_response()
}

impl crate::state::Settings {
    pub fn validate(&self) -> Result<(), String> {
        self.share_limits.validate()?;
        if self.max_active_downloads > 10_000 || self.max_active_uploads > 10_000 {
            return Err("max_active_* слишком большое".into());
        }
        for t in &self.add_trackers {
            if !(t.starts_with("http://") || t.starts_with("https://") || t.starts_with("udp://")) {
                return Err(format!("bad tracker url: {t}"));
            }
        }
        Ok(())
    }
}

#[derive(Deserialize)]
pub struct AltReq {
    pub on: bool,
}

/// POST /transfer/alt {on} — «черепаха» (админ)
pub async fn post_alt(admin: CurrentUser, State(app): State<App>, Json(req): Json<AltReq>) -> Response {
    if let Some(r) = admin_only(&app, &admin.0) { return r; }
    {
        let mut p = app.persist.lock().unwrap();
        p.settings.alt_enabled = req.on;
        app.save(&p);
    }
    apply(&app);
    StatusCode::OK.into_response()
}

#[derive(Deserialize)]
pub struct LimitsReq {
    pub dl: Option<u64>,
    pub up: Option<u64>,
    pub alt_dl: Option<u64>,
    pub alt_up: Option<u64>,
}

/// POST /transfer/limits {dl, up, alt_dl, alt_up} — глобальные лимиты, байт/сек (админ)
pub async fn post_limits(admin: CurrentUser, State(app): State<App>, Json(req): Json<LimitsReq>) -> Response {
    if let Some(r) = admin_only(&app, &admin.0) { return r; }
    {
        let mut p = app.persist.lock().unwrap();
        let s = &mut p.settings;
        if let Some(v) = req.dl { s.dl_limit_bps = v; }
        if let Some(v) = req.up { s.up_limit_bps = v; }
        if let Some(v) = req.alt_dl { s.alt_dl_limit_bps = v; }
        if let Some(v) = req.alt_up { s.alt_up_limit_bps = v; }
        app.save(&p);
    }
    apply(&app);
    StatusCode::OK.into_response()
}

/// Суммы по сессии: скорости и объёмы по всем торрентам сессии
pub fn session_totals(app: &App) -> (u64, u64, u64, u64, u32) {
    app.session.with_torrents(|ts| {
        let (mut dl_speed, mut up_speed, mut dl, mut ul, mut peers) = (0u64, 0u64, 0u64, 0u64, 0u32);
        while let Some((_, t)) = ts.next() {
            let st = t.stats();
            dl += st.progress_bytes;
            ul += st.uploaded_bytes;
            if let Some(l) = st.live {
                dl_speed += l.download_speed.as_bytes();
                up_speed += l.upload_speed.as_bytes();
                peers += l.snapshot.peer_stats.live;
            }
        }
        (dl_speed, up_speed, dl, ul, peers)
    })
}

pub fn dht_nodes(app: &App) -> usize {
    app.session.get_dht().map(|d| d.stats().routing_table_size).unwrap_or(0)
}

/// GET /transfer — всё для статус-бара (формат transfer/info + свои поля)
pub async fn get_transfer(_user: CurrentUser, State(app): State<App>) -> Json<Value> {
    Json(transfer_json(&app))
}

pub fn transfer_json(app: &App) -> Value {
    let (dl_speed, up_speed, dl, ul, peers) = session_totals(app);
    let p = app.persist.lock().unwrap();
    let (dl_lim, up_lim) = p.settings.active_limits();
    let alltime_dl = p.alltime_dl;
    let alltime_ul = p.alltime_ul;
    let alt = p.settings.alt_enabled;
    drop(p);
    let dht = dht_nodes(app);
    let status = if peers > 0 || dht > 0 { "connected" } else { "disconnected" };
    json!({
        "dl_info_speed": dl_speed, "up_info_speed": up_speed,
        "dl_info_data": dl, "up_info_data": ul,
        "alltime_dl": alltime_dl, "alltime_ul": alltime_ul,
        "global_ratio": if alltime_dl > 0 { format!("{:.2}", alltime_ul as f64 / alltime_dl as f64) } else { "0".into() },
        "dl_rate_limit": dl_lim, "up_rate_limit": up_lim,
        "use_alt_speed_limits": alt,
        "dht_nodes": dht,
        "free_space_on_disk": free_space(&app.downloads_dir).unwrap_or(0),
        "connection_status": status,
        "total_peer_connections": peers,
        "refresh_interval": 2000,
    })
}

#[derive(Deserialize, Default)]
pub struct LogQuery {
    /// вернуть записи с id > last_id
    pub last_id: Option<u64>,
}

/// GET /log?last_id= — журнал (кольцевой буфер tracing)
pub async fn get_log(_user: CurrentUser, State(app): State<App>, Query(q): Query<LogQuery>) -> Json<Value> {
    let after = q.last_id.unwrap_or(0);
    let entries: Vec<Value> = app
        .log
        .entries(after)
        .into_iter()
        .map(|(id, line)| json!({ "id": id, "line": line, "level": crate::logbuf::level_of(&line) }))
        .collect();
    Json(json!(entries))
}

/// GET /stats — статистика
pub async fn get_stats(_user: CurrentUser, State(app): State<App>) -> Json<Value> {
    let (dl_speed, up_speed, dl, ul, peers) = session_totals(&app);
    let queued = app.queued.lock().unwrap().clone();
    let p = app.persist.lock().unwrap();
    let (mut downloading, mut seeding, mut paused, mut nq) = (0, 0, 0, 0);
    let (mut files, mut bytes) = (0u64, 0u64);
    for (hash, rec) in p.torrents.iter() {
        let Some(t) = app.session.get(rec.id.into()) else { continue };
        let st = t.stats();
        bytes += st.progress_bytes;
        files += t.with_metadata(|m| m.file_infos.len()).unwrap_or(0) as u64;
        match st.state {
            librqbit::TorrentStatsState::Paused => {
                if queued.contains(hash) { nq += 1 } else { paused += 1 }
            }
            librqbit::TorrentStatsState::Live if st.finished => seeding += 1,
            librqbit::TorrentStatsState::Live => downloading += 1,
            _ => {}
        }
    }
    let out = json!({
        "alltime_dl": p.alltime_dl, "alltime_ul": p.alltime_ul,
        "session_dl": dl, "session_ul": ul, "dl_speed": dl_speed, "up_speed": up_speed,
        "total_torrents": p.torrents.len(), "downloading": downloading, "seeding": seeding,
        "paused": paused, "queued": nq, "total_files": files, "total_size": bytes,
        "connected_peers": peers, "dht_nodes": dht_nodes(&app),
        "uptime_seconds": crate::state::now().saturating_sub(app.started_at),
        "free_space": free_space(&app.downloads_dir).unwrap_or(0),
    });
    Json(out)
}

#[derive(Deserialize)]
pub struct CreateReq {
    /// файл или каталог внутри downloads/
    pub path: String,
    pub name: Option<String>,
    #[serde(default)]
    pub trackers: Vec<String>,
    pub piece_length: Option<u32>,
}

/// POST /torrents/create — собрать .torrent из файла/каталога в downloads/ и отдать его.
pub async fn create_torrent(user: CurrentUser, State(app): State<App>, Json(req): Json<CreateReq>) -> Response {
    if !crate::state::is_admin(&app.persist.lock().unwrap(), &user.0) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let root = match app.downloads_dir.canonicalize() {
        Ok(r) => r,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let target = match crate::files::resolve_safe(&root, &app.downloads_dir, req.path.trim()) {
        Ok(p) => p,
        Err(_) => return (StatusCode::FORBIDDEN, "path outside downloads").into_response(),
    };
    let opts = librqbit::CreateTorrentOptions {
        name: req.name.as_deref().map(|s| s.trim()).filter(|s| !s.is_empty()),
        trackers: req.trackers,
        piece_length: req.piece_length,
    };
    let spawner = librqbit::spawn_utils::BlockingSpawner::new(1);
    let res = match librqbit::create_torrent(&target, opts, &spawner).await {
        Ok(r) => r,
        Err(e) => return (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    };
    let name = res
        .as_info()
        .info
        .data
        .name
        .as_ref()
        .map(|n| String::from_utf8_lossy(n.as_ref()).into_owned())
        .unwrap_or_else(|| "torrent".into());
    match res.as_bytes() {
        Ok(bytes) => {
            let mut resp = axum::body::Body::from(bytes).into_response();
            resp.headers_mut().insert(header::CONTENT_TYPE, "application/x-bittorrent".parse().unwrap());
            if let Ok(v) = header::HeaderValue::from_str(&format!("attachment; filename=\"{name}.torrent\"")) {
                resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
            }
            resp
        }
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}
