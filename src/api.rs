use crate::auth::CurrentUser;
use crate::state::{self, ShareLimits, TorrentRec};
use crate::torrent::{AddOpts, SharedSession, TorrentInfo};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use librqbit::ManagedTorrent;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Снимок для /api/v2/sync/maindata (rid -> что уже отправляли этому клиенту)
pub struct SyncState {
    pub torrents: HashMap<String, serde_json::Value>,
    pub categories: serde_json::Value,
    pub tags: Vec<String>,
    pub trackers: HashMap<String, Vec<String>>,
}

#[derive(Clone)]
pub struct App {
    pub session: SharedSession,
    pub persist: Arc<Mutex<state::Persisted>>,
    pub downloads_dir: PathBuf,
    pub persist_dir: PathBuf,
    pub auth: crate::auth::AuthState,
    /// торренты, стоящие на паузе из-за эмулируемой очереди (ждут слота)
    pub queued: Arc<Mutex<HashSet<String>>>,
    pub log: crate::logbuf::LogBuf,
    /// hash -> последние (downloaded, uploaded): прирост идёт в alltime-счётчики
    pub last_counters: Arc<Mutex<HashMap<String, (u64, u64)>>>,
    /// hash -> минут без исходящего трафика (для inactive-seed лимита)
    pub inactive: Arc<Mutex<HashMap<String, u64>>>,
    pub sync: Arc<Mutex<HashMap<u64, SyncState>>>,
    pub started_at: u64,
    /// исходящие HTTP (GitHub Releases, qBittorrent)
    pub client: reqwest::Client,
}

impl App {
    /// Сохранить state.json (лок persist должна держать вызывающий)
    pub fn save(&self, p: &state::Persisted) {
        state::save(&self.persist_dir, p).ok();
    }
}

/// Свой торрент по хешу: (запись, хендлер сессии). Чужой -> None (=> 404, не светим).
pub fn own_torrent(app: &App, user: &str, hash: &str) -> Option<(TorrentRec, Arc<ManagedTorrent>)> {
    let p = app.persist.lock().unwrap();
    let rec = p.torrents.get(hash)?.clone();
    if !rec.subscribers.iter().any(|s| s == user) {
        return None;
    }
    let t = app.session.get(rec.id.into())?;
    Some((rec, t))
}

/// Свой торрент, расшаренный (только смотреть) или — админу — любой (тоже только смотреть).
/// Чужое меняет только владелец.
pub fn visible_torrent(app: &App, user: &str, hash: &str) -> Option<(TorrentRec, Arc<ManagedTorrent>)> {
    if let Some(x) = own_torrent(app, user, hash) {
        return Some(x);
    }
    let p = app.persist.lock().unwrap();
    let rec = p.torrents.get(hash)?;
    if !(rec.shared || state::is_admin(&p, user)) {
        return None;
    }
    let rec = rec.clone();
    drop(p);
    let t = app.session.get(rec.id.into())?;
    Some((rec, t))
}

/// Единственная точка добавления: категория на лету, доп. трекеры из настроек,
/// подписка, теги, лимиты. Используется /torrents, /torrents/file и /api/v2/torrents/add.
pub async fn add_torrent(
    app: &App,
    user: &str,
    source: librqbit::AddTorrent<'_>,
    opts: &AddOpts,
    tags: Vec<String>,
) -> anyhow::Result<(String, usize)> {
    let settings = app.persist.lock().unwrap().settings.clone();
    let mut opts = opts.clone();
    if let Some(c) = &opts.category {
        let c = c.trim().to_string();
        if c.is_empty() || c.len() > 256 {
            anyhow::bail!("bad category");
        }
        let mut p = app.persist.lock().unwrap();
        if !p.categories.get(user).map(|l| l.contains(&c)).unwrap_or(false) {
            state::category_add(&mut p, user, &c);
            app.save(&p);
        }
        opts.category = Some(c);
    }
    for t in &settings.add_trackers {
        if !opts.trackers.contains(t) {
            opts.trackers.push(t.clone());
        }
    }
    opts.paused |= settings.start_paused && !opts.ignore_start_paused;
    // свои файлы: <downloads>/<user>/downloads/<категория>/…
    let root = crate::torrent::user_root(&app.downloads_dir, user);
    std::fs::create_dir_all(&root)?;
    let (hash, id) = crate::torrent::add(&app.session, source, &root, &opts).await?;
    let t = app.session.get(id.into());
    {
        let mut p = app.persist.lock().unwrap();
        // один infohash = один экземпляр в сессии librqbit: вторую копию не заводим
        if let Err(owner) = state::subscribe(&mut p, &hash, TorrentRec::new(id, opts.category.clone(), user)) {
            anyhow::bail!(
                if owner == user { "этот торрент уже есть у вас".to_string() } else { format!("этот торрент уже добавил {owner} — попросите его расшарить (ПКМ → Расшарить)") }
            );
        }
        if !tags.is_empty() {
            let registry = p.tags.entry(user.to_string()).or_default();
            for t in &tags {
                if !registry.contains(t) {
                    registry.push(t.clone());
                }
            }
            registry.sort();
        }
        let rec = p.torrents.get_mut(&hash).unwrap();
        rec.dl_limit = opts.dl_limit;
        rec.up_limit = opts.up_limit;
        if !tags.is_empty() {
            rec.tags.insert(user.to_string(), tags);
        }
        app.save(&p);
    }
    // сам .torrent — пользователю: <downloads>/<user>/torrents/<имя>.torrent
    if let Some(t) = t {
        save_torrent_file(app, user, &hash, &t);
    }
    Ok((hash, id))
}

/// Копия .torrent-файла у пользователя (байты — из метаданных торрента). Ошибка не критична — только в журнал.
fn save_torrent_file(app: &App, user: &str, hash: &str, t: &Arc<ManagedTorrent>) {
    let name = t.name().unwrap_or_default();
    let safe: String = name.chars().map(|c| if c == '/' || c == '\\' { '_' } else { c }).take(200).collect();
    let stem = if safe.is_empty() || safe == "." || safe == ".." { hash } else { &safe };
    let file = app.downloads_dir.join(user).join("torrents").join(format!("{stem}.torrent"));
    let Some(bytes) = crate::torrent::torrent_bytes(t) else { return };
    if let Err(e) = std::fs::create_dir_all(file.parent().unwrap()).and_then(|_| std::fs::write(&file, bytes)) {
        tracing::warn!("не сохранился .torrent {}: {e}", file.display());
    }
}

/// После переноса файлов на диске: librqbit держит путь при добавлении (и сохраняет его в своей сессии),
/// поэтому перезапускаем торрент с новым путём — состояние записи уже обновлено. Пауза и выбор файлов
/// сохраняются, идёт проверка файлов.
async fn relocate(app: &App, hash: &str, t: &ManagedTorrent, move_from: Option<(&std::path::Path, Option<&str>)>) -> Result<(), String> {
    // начальная проверка держит файлы открытыми (session.delete лишь просит её остановиться, и она успевает
    // пересоздать файлы по старым путям): ждём её конца, недолго — иначе просим повторить
    if move_from.is_some() {
        let waited = std::time::Instant::now();
        while matches!(t.stats().state, librqbit::TorrentStatsState::Initializing { .. }) {
            if waited.elapsed() > std::time::Duration::from_secs(10) {
                return Err("идёт проверка файлов — повторите через минуту".into());
            }
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
        }
    }
    let (rec, trackers) = {
        let p = app.persist.lock().unwrap();
        let rec = p.torrents.get(hash).cloned().ok_or("not found")?;
        let trackers = t.shared().trackers.iter().map(|u| u.to_string()).collect::<Vec<_>>();
        (rec, trackers)
    };
    crate::torrent::restart(app, hash, &rec, trackers, rec.dl_limit, rec.up_limit, move_from).await.map(|_| ()).map_err(|e| e.to_string())
}

fn info_of(app: &App, hash: &str, user: &str) -> Option<TorrentInfo> {
    let p = app.persist.lock().unwrap();
    let rec = p.torrents.get(hash)?;
    let t = app.session.get(rec.id.into())?;
    Some(crate::torrent::build_info(app, &p, hash, rec, &t, Some(user)))
}

// --- торренты ---

#[derive(Deserialize, utoipa::IntoParams)]
pub struct ListQuery {
    /// фильтр по категории (включая подкатегории)
    pub category: Option<String>,
}

/// GET /torrents — только те, на которые подписан текущий юзер.
#[utoipa::path(get, path = "/torrents", params(ListQuery),
    responses((status = 200, body = [TorrentInfo])))]
pub async fn get_torrents(
    user: CurrentUser,
    State(app): State<App>,
    Query(q): Query<ListQuery>,
) -> Json<Vec<TorrentInfo>> {
    let p = app.persist.lock().unwrap();
    let infos = crate::torrent::list_user(&app, &p, &user.0, q.category.as_deref());
    Json(infos)
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct AddTorrentReq {
    /// magnet-ссылка или infohash
    pub magnet: String,
    /// своя категория: файлы лягут в downloads/<category>/
    pub category: Option<String>,
    /// теги
    #[serde(default)]
    pub tags: Vec<String>,
    /// добавить на паузе
    #[serde(default)]
    pub paused: bool,
    /// байт/сек, 0 = без лимита
    #[serde(default)]
    pub dl_limit: u64,
    #[serde(default)]
    pub up_limit: u64,
}

impl AddTorrentReq {
    fn opts(&self) -> AddOpts {
        AddOpts {
            category: self.category.clone().filter(|c| !c.trim().is_empty()),
            paused: self.paused,
            trackers: Vec::new(),
            dl_limit: self.dl_limit,
            up_limit: self.up_limit,
            ignore_start_paused: false,
        }
    }
}

/// POST /torrents — дедуп по хешу: если торрент уже качает другой юзер,
/// новый подписывается на тот же экземпляр, повторной загрузки нет.
#[utoipa::path(post, path = "/torrents", request_body = AddTorrentReq,
    responses((status = 200, body = TorrentInfo), (status = 400), (status = 403)))]
pub async fn post_torrents(
    user: CurrentUser,
    State(app): State<App>,
    Json(req): Json<AddTorrentReq>,
) -> Response {
    let magnet = req.magnet.trim().to_string();
    if magnet.is_empty() {
        return (StatusCode::BAD_REQUEST, "magnet is required").into_response();
    }
    let opts = req.opts();
    match add_torrent(&app, &user.0, librqbit::AddTorrent::from_url(magnet), &opts, req.tags).await {
        Ok((hash, _)) => match info_of(&app, &hash, &user.0) {
            Some(i) => Json(i).into_response(),
            None => (StatusCode::ACCEPTED, hash).into_response(),
        },
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

/// POST /torrents/file — загрузка .torrent-файла (multipart: file, category, tags, paused, dl_limit, up_limit)
#[utoipa::path(post, path = "/torrents/file", request_body = [String],
    responses((status = 200, body = TorrentInfo), (status = 400), (status = 403)))]
pub async fn post_torrent_file(
    user: CurrentUser,
    State(app): State<App>,
    mut multipart: axum::extract::Multipart,
) -> Response {
    let mut opts = AddOpts::default();
    let mut tags: Vec<String> = Vec::new();
    let mut bytes: Option<axum::body::Bytes> = None;
    while let Ok(Some(field)) = multipart.next_field().await {
        let name = field.name().unwrap_or_default().to_string();
        match name.as_str() {
            "file" => bytes = field.bytes().await.ok(),
            "category" => {
                let t = field.text().await.unwrap_or_default();
                opts.category = Some(t.trim().to_string()).filter(|s| !s.is_empty());
            }
            "tags" => {
                let t = field.text().await.unwrap_or_default();
                tags = t.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
            }
            "paused" => opts.paused = field.text().await.unwrap_or_default().trim() == "true",
            "dl_limit" => opts.dl_limit = field.text().await.unwrap_or_default().trim().parse().unwrap_or(0),
            "up_limit" => opts.up_limit = field.text().await.unwrap_or_default().trim().parse().unwrap_or(0),
            _ => {}
        }
    }
    let Some(bytes) = bytes else {
        return (StatusCode::BAD_REQUEST, "no file").into_response();
    };
    match add_torrent(&app, &user.0, librqbit::AddTorrent::from_bytes(bytes), &opts, tags).await {
        Ok((hash, _)) => match info_of(&app, &hash, &user.0) {
            Some(i) => Json(i).into_response(),
            None => (StatusCode::ACCEPTED, hash).into_response(),
        },
        Err(e) => (StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

#[derive(Deserialize, utoipa::IntoParams)]
pub struct DeleteQuery {
    /// true — стереть файлы с диска (только если подписчик последний)
    #[serde(default)]
    pub delete_files: bool,
}

/// DELETE /torrents/{hash} — отписка; файлы и закачка сносятся,
/// только если подписчиков не осталось.
#[utoipa::path(delete, path = "/torrents/{hash}", params(("hash" = String, Path, description = "infohash"), DeleteQuery),
    responses((status = 200), (status = 404)))]
pub async fn delete_torrent(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
    Query(q): Query<DeleteQuery>,
) -> Response {
    let Some((rec, _)) = own_torrent(&app, &user.0, &hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let still_used = {
        let mut p = app.persist.lock().unwrap();
        let used = state::unsubscribe(&mut p, &hash, &user.0);
        app.save(&p);
        used
    };
    if !still_used {
        app.queued.lock().unwrap().remove(&hash);
        crate::torrent::remove(&app.session, rec.id, q.delete_files).await.ok();
    }
    StatusCode::OK.into_response()
}

/// POST /torrents/{hash}/pause — персональная пауза: движок встаёт на паузу,
/// только если паузу захотели ВСЕ подписчики.
#[utoipa::path(post, path = "/torrents/{hash}/pause", responses((status = 200), (status = 404)))]
pub async fn post_pause(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
) -> Response {
    let Some((rec, _)) = own_torrent(&app, &user.0, &hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let desired_running = {
        let mut p = app.persist.lock().unwrap();
        let d = state::user_pause(&mut p, &hash, &user.0);
        app.save(&p);
        d
    };
    if !desired_running {
        crate::torrent::pause(&app.session, rec.id).await.ok();
    }
    StatusCode::OK.into_response()
}

#[derive(Deserialize, Default)]
pub struct ResumeQuery {
    pub force: Option<bool>,
}

/// POST /torrents/{hash}/resume — снимает вашу паузу и сработавший лимит;
/// движок оживает, если есть хоть один желающий (и не мешает очередь).
/// ?force=true — принудительно: сразу и вне очереди, пока не остановят или не запустят обычным стартом.
#[utoipa::path(post, path = "/torrents/{hash}/resume", responses((status = 200), (status = 404)))]
pub async fn post_resume(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
    Query(q): Query<ResumeQuery>,
) -> Response {
    let Some((rec, _)) = own_torrent(&app, &user.0, &hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let force = q.force.unwrap_or(false);
    let desired_running = {
        let mut p = app.persist.lock().unwrap();
        let d = state::user_resume(&mut p, &hash, &user.0, force);
        app.save(&p);
        d
    };
    if force {
        app.queued.lock().unwrap().remove(&hash);
    }
    // принудительный старт не ждёт слота; обычный — стоящий в очереди разблокирует tick, когда слот освободится
    if desired_running && (force || !app.queued.lock().unwrap().contains(&hash)) {
        crate::torrent::resume(&app.session, rec.id).await.ok();
    }
    StatusCode::OK.into_response()
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SetCategoryReq {
    /// null = убрать метку. Файлы не перемещаются.
    pub category: Option<String>,
}

/**
 * Смена категории с перемещением файлов (для завершённых). Err = текст ошибки.
 * Общая для /torrents/{hash}/category и /api/v2/torrents/setCategory|setLocation.
 */
pub async fn set_category(app: &App, user: &str, hash: &str, cat: Option<String>) -> Result<(), String> {
    let cat = cat.map(|c| c.trim().to_string()).filter(|c| !c.is_empty());
    let Some((rec, t)) = own_torrent(app, user, hash) else { return Err("not found".into()) };
    if let Some(c) = &cat {
        if c.len() > 256 || c.contains("\\") || c.split('/').any(|p| p == "..") {
            return Err("bad category".into());
        }
        // нет категории — создаём на лету (как в qBittorrent)
        let mut p = app.persist.lock().unwrap();
        if !p.categories.get(user).map(|list| list.contains(c)).unwrap_or(false) {
            state::category_add(&mut p, user, c);
            app.save(&p);
        }
    }
    // перенос файлов — только для завершённых: качающийся пишет в старые пути
    let stats = t.stats();
    if !stats.finished && stats.progress_bytes < stats.total_bytes {
        return Err("торрент ещё качается: перенос файлов возможен после завершения".into());
    }
    let old = (crate::torrent::data_root(app, &rec), rec.category.as_deref());
    let moved = rec.category != cat;
    {
        let mut p = app.persist.lock().unwrap();
        if let Some(r) = p.torrents.get_mut(hash) {
            r.category = cat;
            r.seeding_paused = None; // у новой категории могут быть свои лимиты
        }
        app.save(&p);
    }
    relocate(app, hash, &t, moved.then_some((&old.0, old.1))).await
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct ShareReq {
    pub shared: bool,
}

/// POST /torrents/{hash}/share — расшарить всем (файлы переезжают в общий shared/) или убрать из общих
/// (обратно владельцу). Только владелец. Торрент перезапускается на новом месте: идёт проверка файлов.
#[utoipa::path(post, path = "/torrents/{hash}/share", request_body = ShareReq, responses((status = 200), (status = 404), (status = 409)))]
pub async fn post_share(user: CurrentUser, State(app): State<App>, Path(hash): Path<String>, Json(req): Json<ShareReq>) -> Response {
    let Some((rec, t)) = own_torrent(&app, &user.0, &hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if rec.shared == req.shared {
        return StatusCode::OK.into_response();
    }
    {
        let mut p = app.persist.lock().unwrap();
        if let Some(r) = p.torrents.get_mut(&hash) {
            r.shared = req.shared;
        }
        app.save(&p);
    }
    // метаданных ещё нет (magnet только добавлен) — переносить нечего, торрент перезапустится уже в новом месте
    let old_root = crate::torrent::data_root(&app, &rec);
    let mv = t.with_metadata(|_| ()).is_ok().then_some((old_root.as_path(), rec.category.as_deref()));
    match relocate(&app, &hash, &t, mv).await {
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::CONFLICT, e).into_response(),
    }
}

/// POST /torrents/{hash}/category — смена категории с перемещением файлов.
/// Завершённые: файлы переносятся физически. Качающиеся: 409.
#[utoipa::path(post, path = "/torrents/{hash}/category", request_body = SetCategoryReq,
    responses((status = 200), (status = 403), (status = 404), (status = 409)))]
pub async fn post_category(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
    Json(req): Json<SetCategoryReq>,
) -> Response {
    match set_category(&app, &user.0, &hash, req.category).await {
        Ok(()) => StatusCode::OK.into_response(),
        Err(e) if e == "not found" => StatusCode::NOT_FOUND.into_response(),
        Err(e) => (StatusCode::CONFLICT, e).into_response(),
    }
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SetTagsReq {
    pub tags: Vec<String>,
}

/// POST /torrents/{hash}/tags — заменить свои теги на торренте
#[utoipa::path(post, path = "/torrents/{hash}/tags", request_body = SetTagsReq, responses((status = 200), (status = 404)))]
pub async fn post_tags(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
    Json(req): Json<SetTagsReq>,
) -> Response {
    let mut p = app.persist.lock().unwrap();
    if !state::set_torrent_tags(&mut p, &hash, &user.0, req.tags) {
        return StatusCode::NOT_FOUND.into_response();
    }
    app.save(&p);
    StatusCode::OK.into_response()
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SetLimitsReq {
    /// null — сбросить (наследовать категорию/глобальные)
    pub limits: Option<ShareLimits>,
}

/// POST /torrents/{hash}/limits — лимиты раздачи этого торрента
#[utoipa::path(post, path = "/torrents/{hash}/limits", request_body = SetLimitsReq, responses((status = 200), (status = 400), (status = 404)))]
pub async fn post_limits(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
    Json(req): Json<SetLimitsReq>,
) -> Response {
    let Some((rec, _)) = own_torrent(&app, &user.0, &hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if let Some(l) = &req.limits {
        if let Err(e) = l.validate() {
            return (StatusCode::BAD_REQUEST, e).into_response();
        }
    }
    let resume = {
        let mut p = app.persist.lock().unwrap();
        let Some(r) = p.torrents.get_mut(&hash) else { return StatusCode::NOT_FOUND.into_response() };
        r.limits = req.limits;
        r.seeding_paused = None; // новые лимиты переоцениваются с нуля
        let w = state::want_running(&r);
        app.save(&p);
        w
    };
    if resume {
        crate::torrent::resume(&app.session, rec.id).await.ok();
    }
    StatusCode::OK.into_response()
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SetSpeedReq {
    /// байт/сек, 0 = без лимита
    pub dl_limit: Option<u64>,
    pub up_limit: Option<u64>,
    /// применить сразу (перезапуск торрента с проверкой файлов); иначе — при следующем старте
    #[serde(default)]
    pub restart: bool,
}

/// POST /torrents/{hash}/speed — лимиты скорости торрента
#[utoipa::path(post, path = "/torrents/{hash}/speed", request_body = SetSpeedReq, responses((status = 200), (status = 404), (status = 409)))]
pub async fn post_speed(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
    Json(req): Json<SetSpeedReq>,
) -> Response {
    let Some((rec, t)) = own_torrent(&app, &user.0, &hash) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let (dl, up) = (req.dl_limit.unwrap_or(rec.dl_limit), req.up_limit.unwrap_or(rec.up_limit));
    if req.restart {
        let trackers: Vec<String> = t.shared().trackers.iter().map(|u| u.to_string()).collect();
        match crate::torrent::restart(&app, &hash, &rec, trackers, dl, up, None).await {
            Ok(_) => {}
            Err(e) => return (StatusCode::CONFLICT, e.to_string()).into_response(),
        }
    } else {
        let mut p = app.persist.lock().unwrap();
        if let Some(r) = p.torrents.get_mut(&hash) {
            r.dl_limit = dl;
            r.up_limit = up;
        }
        app.save(&p);
    }
    StatusCode::OK.into_response()
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct PriorityReq {
    /// top | up | down | bottom
    pub action: String,
}

/// POST /torrents/{hash}/priority — позиция в очереди
#[utoipa::path(post, path = "/torrents/{hash}/priority", request_body = PriorityReq, responses((status = 200), (status = 404)))]
pub async fn post_priority(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
    Json(req): Json<PriorityReq>,
) -> Response {
    if own_torrent(&app, &user.0, &hash).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut p = app.persist.lock().unwrap();
    match req.action.as_str() {
        "top" => state::priority_shift(&mut p, &[hash.clone()], 0, true, false),
        "bottom" => state::priority_shift(&mut p, &[hash.clone()], 0, false, true),
        "up" => state::priority_shift(&mut p, &[hash.clone()], -1, false, false),
        "down" => state::priority_shift(&mut p, &[hash.clone()], 1, false, false),
        _ => return (StatusCode::BAD_REQUEST, "action must be top|up|down|bottom").into_response(),
    }
    app.save(&p);
    StatusCode::OK.into_response()
}

// --- пользователи (админка) ---

/// 403 если юзер не админ
pub fn admin_only(app: &App, user: &str) -> Option<Response> {
    if state::is_admin(&app.persist.lock().unwrap(), user) {
        None
    } else {
        Some(axum::http::StatusCode::FORBIDDEN.into_response())
    }
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct UserInfo {
    pub name: String,
    pub role: String,
    /// true = пароль в АД, поменять здесь нельзя
    pub from_ad: bool,
    /// режим сервиса: "local" | "ad". Во втором вкладка «Пользователи» скрыта — заводят только в AD
    pub auth_mode: &'static str,
}

/// GET /me — кто я и какая роль (фронт по роли показывает админку)
#[utoipa::path(get, path = "/me", responses((status = 200, body = UserInfo)))]
pub async fn get_me(user: CurrentUser, State(app): State<App>) -> Json<UserInfo> {
    let p = app.persist.lock().unwrap();
    let rec = p.users.get(&user.0);
    Json(UserInfo {
        name: user.0.clone(),
        role: rec.map(|u| u.role.clone()).unwrap_or_else(|| "user".into()),
        from_ad: rec.map(|u| u.hash.is_none()).unwrap_or(false),
        auth_mode: auth_mode(&app),
    })
}

/// GET /users — список (только админ)
#[utoipa::path(get, path = "/users", responses((status = 200, body = [UserInfo])))]
pub async fn get_users(admin: CurrentUser, State(app): State<App>) -> Response {
    if let Some(r) = admin_only(&app, &admin.0) { return r; }
    // в AD весь /users выключен, не только запись: заводят, удаляют и роли смотрят в домене
    if app.auth.mode == crate::config::AuthMode::Ad {
        return (StatusCode::CONFLICT, "пользователи управляются в AD (samba-tool user list)").into_response();
    }
    let p = app.persist.lock().unwrap();
    let list: Vec<UserInfo> = p
        .users
        .iter()
        .map(|(name, u)| UserInfo {
            name: name.clone(),
            role: u.role.clone(),
            from_ad: u.hash.is_none(),
            auth_mode: auth_mode(&app),
        })
        .collect();
    Json(list).into_response()
}

fn auth_mode(app: &App) -> &'static str {
    if app.auth.mode == crate::config::AuthMode::Ad { "ad" } else { "local" }
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct NewUser {
    pub user: String,
    pub pass: String,
    /// "admin" | "user" (default user)
    pub role: Option<String>,
}

/// POST /users — создать (только local-режим; в AD пользователи в АД)
#[utoipa::path(post, path = "/users", request_body = NewUser,
    responses((status = 200), (status = 400), (status = 409)))]
pub async fn post_users(
    admin: CurrentUser,
    State(app): State<App>,
    Json(req): Json<NewUser>,
) -> Response {
    if let Some(r) = admin_only(&app, &admin.0) { return r; }
    if app.auth.mode == crate::config::AuthMode::Ad {
        return (StatusCode::CONFLICT, "пользователи управляются в AD (samba-tool user create)").into_response();
    }
    let role = req.role.as_deref().unwrap_or("user");
    let mut p = app.persist.lock().unwrap();
    if p.users.contains_key(&req.user) {
        return (StatusCode::CONFLICT, "уже существует").into_response();
    }
    match state::user_add(&mut p, &req.user, &req.pass, role) {
        Ok(_) => {
            app.save(&p);
            StatusCode::OK.into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

/// DELETE /users/{name} — удалить; его торренты, оставшиеся без подписчиков,
/// удаляются вместе с файлами. Себя и последнего админа удалить нельзя.
#[utoipa::path(delete, path = "/users/{name}", responses((status = 200), (status = 409)))]
pub async fn delete_user(
    admin: CurrentUser,
    State(app): State<App>,
    Path(name): Path<String>,
) -> Response {
    if let Some(r) = admin_only(&app, &admin.0) { return r; }
    if app.auth.mode == crate::config::AuthMode::Ad {
        return (StatusCode::CONFLICT, "пользователи управляются в AD").into_response();
    }
    let orphaned = {
        let mut p = app.persist.lock().unwrap();
        match state::user_delete(&mut p, &admin.0, &name) {
            Ok(v) => {
                app.save(&p);
                v
            }
            Err("self") => return (StatusCode::CONFLICT, "нельзя удалить себя").into_response(),
            Err("last admin") => {
                return (StatusCode::CONFLICT, "нельзя удалить последнего админа").into_response()
            }
            Err(e) => return (StatusCode::CONFLICT, e).into_response(),
        }
    };
    for id in orphaned {
        crate::torrent::remove(&app.session, id, true).await.ok();
    }
    StatusCode::OK.into_response()
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct SetPasswordReq {
    pub pass: String,
}

/// POST /users/{name}/password — сменить пароль (админ или сам себе)
#[utoipa::path(post, path = "/users/{name}/password", request_body = SetPasswordReq,
    responses((status = 200), (status = 400), (status = 403), (status = 409)))]
pub async fn post_password(
    actor: CurrentUser,
    State(app): State<App>,
    Path(name): Path<String>,
    Json(req): Json<SetPasswordReq>,
) -> Response {
    let is_admin = state::is_admin(&app.persist.lock().unwrap(), &actor.0);
    if !is_admin && actor.0 != name {
        return StatusCode::FORBIDDEN.into_response();
    }
    if app.auth.mode == crate::config::AuthMode::Ad {
        let from_ad = app
            .persist
            .lock()
            .unwrap()
            .users
            .get(&name)
            .map(|u| u.hash.is_none())
            .unwrap_or(true);
        if from_ad {
            return (StatusCode::CONFLICT, "пароль доменного пользователя меняется в AD").into_response();
        }
    }
    let mut p = app.persist.lock().unwrap();
    match state::user_set_password(&mut p, &name, &req.pass) {
        Ok(_) => {
            app.save(&p);
            StatusCode::OK.into_response()
        }
        Err(e) => (StatusCode::BAD_REQUEST, e).into_response(),
    }
}

// --- категории ---

#[derive(Serialize, utoipa::ToSchema)]
pub struct CategoryInfo {
    pub name: String,
    /// лимиты раздачи на категорию (null = наследует глобальные)
    pub limits: Option<ShareLimits>,
}

/// GET /categories — свои категории
#[utoipa::path(get, path = "/categories", responses((status = 200, body = [CategoryInfo])))]
pub async fn get_categories(user: CurrentUser, State(app): State<App>) -> Json<Vec<CategoryInfo>> {
    let p = app.persist.lock().unwrap();
    let lim = p.category_limits.get(&user.0);
    // админ видит и категории пользователей — фильтры в сайдбаре; лимиты — только у своих
    let mut names: Vec<String> = if state::is_admin(&p, &user.0) {
        p.categories.values().flatten().cloned().collect()
    } else {
        p.categories.get(&user.0).cloned().unwrap_or_default()
    };
    names.sort();
    names.dedup();
    let list = names
        .into_iter()
        .map(|name| CategoryInfo {
            limits: lim.and_then(|m| m.get(&name)).cloned(),
            name,
        })
        .collect();
    Json(list)
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct NameReq {
    /// вложенность = "/" в имени ("movies/action")
    pub name: String,
}

/// POST /categories — ancestors создаются автоматически
#[utoipa::path(post, path = "/categories", request_body = NameReq, responses((status = 200)))]
pub async fn post_categories(
    user: CurrentUser,
    State(app): State<App>,
    Json(req): Json<NameReq>,
) -> Response {
    let name = req.name.trim().to_string();
    if name.is_empty() || name.len() > 256 {
        return (StatusCode::BAD_REQUEST, "bad name").into_response();
    }
    let mut p = app.persist.lock().unwrap();
    state::category_add(&mut p, &user.0, &name);
    app.save(&p);
    StatusCode::OK.into_response()
}

/// DELETE /categories/{name} — торренты отвязываются, файлы не трогаются
#[utoipa::path(delete, path = "/categories/{name}", responses((status = 200)))]
pub async fn delete_categories(
    user: CurrentUser,
    State(app): State<App>,
    Path(name): Path<String>,
) -> Response {
    let mut p = app.persist.lock().unwrap();
    state::category_delete(&mut p, &user.0, &name);
    app.save(&p);
    StatusCode::OK.into_response()
}

/// POST /categories/{name}/limits — лимиты раздачи на категорию (null = сброс)
#[utoipa::path(post, path = "/categories/{name}/limits", request_body = SetLimitsReq, responses((status = 200), (status = 404)))]
pub async fn post_category_limits(
    user: CurrentUser,
    State(app): State<App>,
    Path(name): Path<String>,
    Json(req): Json<SetLimitsReq>,
) -> Response {
    if let Some(l) = &req.limits {
        if let Err(e) = l.validate() {
            return (StatusCode::BAD_REQUEST, e).into_response();
        }
    }
    let mut p = app.persist.lock().unwrap();
    if req.limits.is_none() {
        if let Some(m) = p.category_limits.get_mut(&user.0) {
            m.remove(&name);
        }
    } else if !state::category_set_limits(&mut p, &user.0, &name, req.limits.clone().unwrap()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    app.save(&p);
    StatusCode::OK.into_response()
}

// --- теги ---

/// GET /tags — свои теги
#[utoipa::path(get, path = "/tags", responses((status = 200, body = [String])))]
pub async fn get_tags(user: CurrentUser, State(app): State<App>) -> Json<Vec<String>> {
    let p = app.persist.lock().unwrap();
    // админ видит теги всех пользователей
    let mut tags = if state::is_admin(&p, &user.0) {
        p.tags.values().flatten().cloned().collect::<Vec<_>>()
    } else {
        p.tags.get(&user.0).cloned().unwrap_or_default()
    };
    tags.sort();
    tags.dedup();
    Json(tags)
}

/// POST /tags — создать тег
#[utoipa::path(post, path = "/tags", request_body = NameReq, responses((status = 200), (status = 400)))]
pub async fn post_tags_create(
    user: CurrentUser,
    State(app): State<App>,
    Json(req): Json<NameReq>,
) -> Response {
    let mut p = app.persist.lock().unwrap();
    if !state::tag_add(&mut p, &user.0, req.name.trim()) {
        return (StatusCode::BAD_REQUEST, "bad tag name (или уже есть)").into_response();
    }
    app.save(&p);
    StatusCode::OK.into_response()
}

/// DELETE /tags/{name} — удалить тег (у торрентов он пропадает)
#[utoipa::path(delete, path = "/tags/{name}", responses((status = 200)))]
pub async fn delete_tag(
    user: CurrentUser,
    State(app): State<App>,
    Path(name): Path<String>,
) -> Response {
    let mut p = app.persist.lock().unwrap();
    state::tag_delete(&mut p, &user.0, &name);
    app.save(&p);
    StatusCode::OK.into_response()
}

/// GET /trackers — хост -> hash'и (блок «Трекеры» в сайдбаре)
#[utoipa::path(get, path = "/trackers", responses((status = 200)))]
pub async fn get_trackers(user: CurrentUser, State(app): State<App>) -> Response {
    let p = app.persist.lock().unwrap();
    Json(crate::torrent::trackers_map(&app, &p, &user.0)).into_response()
}
