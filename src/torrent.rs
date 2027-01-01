use crate::api::App;
use crate::config::Config;
use crate::state::{self, Persisted, ShareLimits, TorrentRec};
use librqbit::{
    AddTorrent, AddTorrentOptions, AddTorrentResponse, ManagedTorrent, Magnet, Session,
    SessionOptions, SessionPersistenceConfig,
};
use serde::Serialize;
use std::collections::HashSet;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub type SharedSession = Arc<Session>;

pub async fn init(cfg: &Config) -> anyhow::Result<SharedSession> {
    let opts = SessionOptions {
        // торренты восстанавливаются при старте сами (json в persist_dir/session)
        persistence: Some(SessionPersistenceConfig::Json {
            folder: Some(cfg.persist_dir.join("session")),
        }),
        listen: Some(librqbit::ListenerOptions {
            listen_addr: SocketAddr::from(([0, 0, 0, 0], cfg.bt_port)),
            ..Default::default()
        }),
        // SOCKS5-прокси для исходящих соединений: socks5://host:port (только при старте)
        connect: std::env::var("PROXY_URL")
            .ok()
            .filter(|s| !s.is_empty())
            .map(|url| librqbit::ConnectionOptions { proxy_url: Some(url), ..Default::default() }),
        // DHT/LSD выключаются envy-флагами (только при старте)
        // DHT: тот же порт, что и BT (как в qBittorrent), таблица — в persist_dir (в контейнере HOME отсутствует)
        dht: if std::env::var("DHT_DISABLED").unwrap_or_default() == "true" {
            None
        } else {
            Some(librqbit::DhtSessionConfig {
                port: Some(cfg.bt_port),
                persistence: Some(librqbit::dht::DhtPersistenceConfig {
                    config_filename: Some(cfg.persist_dir.join("dht.json")),
                    ..Default::default()
                }),
                ..Default::default()
            })
        },
        disable_local_service_discovery: std::env::var("LSD_DISABLED").unwrap_or_default() == "true",
        ..Default::default()
    };
    let session = Session::new_with_opts(cfg.downloads_dir.clone(), opts).await?;
    Ok(session)
}

/// Опции добавления — общие для /torrents, /torrents/file и /api/v2/torrents/add.
#[derive(Default, Clone, Debug)]
pub struct AddOpts {
    pub category: Option<String>,
    pub paused: bool,
    /// доп. трекеры (magnet + настройка add_trackers)
    pub trackers: Vec<String>,
    /// байт/сек, 0 = без лимита
    pub dl_limit: u64,
    pub up_limit: u64,
    /// не применять настройку «добавлять на паузе» (импорт: пауза ровно как в источнике)
    pub ignore_start_paused: bool,
}

/// Корень данных пользователя: <downloads>/<user>/downloads (категории — подпапки в нём)
pub fn user_root(downloads_dir: &Path, user: &str) -> PathBuf {
    downloads_dir.join(user).join("downloads")
}

/// Где лежат файлы торрента: общий shared/, старая раскладка (<downloads>/<категория>)
/// или <downloads>/<владелец>/downloads/<категория>
pub fn data_root(app: &App, rec: &TorrentRec) -> PathBuf {
    if rec.shared {
        app.downloads_dir.join("shared")
    } else if rec.legacy {
        app.downloads_dir.clone()
    } else {
        user_root(&app.downloads_dir, state::owner(rec))
    }
}

pub fn output_dir(downloads_dir: &Path, category: Option<&str>) -> PathBuf {
    category
        .map(|c| downloads_dir.join(c))
        .unwrap_or_else(|| downloads_dir.to_path_buf())
}

/// Папка данных торрента — как в qBittorrent: многофайловый — <категория>/<имя торрента>/,
/// одофайловый — <категория>/<файл>. Имя из метаданных может содержать '/' — чистим.
pub fn torrent_dir(downloads_dir: &Path, category: Option<&str>, name: &str, multi: bool) -> PathBuf {
    let base = output_dir(downloads_dir, category);
    if !multi {
        return base;
    }
    let safe: String = name.chars().map(|c| if c == '/' || c == '\\' { '_' } else { c }).collect();
    base.join(if safe.is_empty() || safe == "." || safe == ".." { "_".to_string() } else { safe })
}

/// Путь сохранения как в qBittorrent: с завершающим '/'
pub fn save_path(downloads_dir: &Path, category: Option<&str>) -> String {
    let mut s = output_dir(downloads_dir, category).display().to_string();
    if !s.ends_with('/') {
        s.push('/');
    }
    s
}

/// Папка данных торрента относительно downloads/ (категория внутри корня данных)
fn folder_rel(app: &App, rec: &TorrentRec) -> String {
    let root = data_root(app, rec);
    let dir = output_dir(&root, rec.category.as_deref());
    dir.strip_prefix(&app.downloads_dir).map(|p| p.to_string_lossy().to_string()).unwrap_or_default()
}

/// Путь данных торрента: однофайловый — <категория>/<файл>, многофайловый — <категория>/<имя>;
/// magnet без метаданных — по имени. Нужен и «Файлам» (чье это в каталоге).
pub fn content_path(app: &App, rec: &TorrentRec, t: &ManagedTorrent, name: &str) -> String {
    let root = t
        .with_metadata(|m| if m.file_infos.len() == 1 { m.file_infos[0].relative_filename.display().to_string() } else { name.to_string() })
        .unwrap_or_else(|_| name.to_string());
    format!("{}{root}", save_path(&data_root(app, rec), rec.category.as_deref()))
}

/// вся цепочка причин через ": " — иначе отображается только верхний контекст ("error opening …tmp")
/// без причины ("Permission denied"), и по сообщению не понять, что чинить
fn flat(e: anyhow::Error) -> anyhow::Error { anyhow::anyhow!("{e:#}") }

/// Добавить magnet или .torrent-байты в <root>/<категория>/<имя> (root — user_root или data_root).
/// Один infohash = один экземпляр в сессии: если торрент уже есть, возвращаем его id,
/// а вызывающий (state::subscribe) отказывает с именем владельца.
pub async fn add(
    session: &SharedSession,
    source: AddTorrent<'_>,
    root: &Path,
    opts: &AddOpts,
) -> anyhow::Result<(String, usize)> {
    let make_opts = || AddTorrentOptions {
        overwrite: true, // нужно для докачки/сидирования существующих файлов
        paused: opts.paused,
        trackers: (!opts.trackers.is_empty()).then(|| opts.trackers.clone()),
        ratelimits: librqbit::limits::LimitsConfig {
            upload_bps: std::num::NonZeroU32::new(opts.up_limit.min(u32::MAX as u64) as u32),
            download_bps: std::num::NonZeroU32::new(opts.dl_limit.min(u32::MAX as u64) as u32),
        },
        ..Default::default()
    };
    // торрент уже в сессии — не ждём метаданных из сети, отдаём готовый экземпляр
    if let AddTorrent::Url(magnet) = &source {
        if let Some(id20) = Magnet::parse(magnet).ok().and_then(|m| m.as_id20()) {
            if let Some(t) = session.get(id20.into()) {
                return Ok((hex::encode(id20.0), t.id()));
            }
        }
    }
    let resp = session.add_torrent(source, Some(AddTorrentOptions { list_only: true, ..make_opts() })).await.map_err(flat)?;
    let AddTorrentResponse::ListOnly(meta) = resp else {
        anyhow::bail!("expected list-only response");
    };
    let multi = meta.info.iter_file_details().count() > 1;
    let name = meta.info.name().map(|s| s.into_owned()).unwrap_or_else(|| hex::encode(meta.info_hash.0));
    let add_opts = AddTorrentOptions {
        output_folder: Some(torrent_dir(root, opts.category.as_deref(), &name, multi).display().to_string()),
        initial_peers: (!meta.seen_peers.is_empty()).then(|| meta.seen_peers.clone()),
        ..make_opts()
    };
    let resp = session.add_torrent(AddTorrent::from_bytes(meta.torrent_bytes), Some(add_opts)).await.map_err(flat)?;
    let (id, torrent) = match resp {
        AddTorrentResponse::AlreadyManaged(id, t) | AddTorrentResponse::Added(id, t) => (id, t),
        AddTorrentResponse::ListOnly(r) => {
            anyhow::bail!("list-only response, unexpected: {}", hex::encode(r.info_hash.0))
        }
    };
    let hash = hex::encode(torrent.info_hash().0);
    Ok((hash, id))
}

pub async fn pause(session: &SharedSession, id: usize) -> anyhow::Result<()> {
    let t = get_by_id(session, id)?;
    session.pause(&t).await
}

pub async fn resume(session: &SharedSession, id: usize) -> anyhow::Result<()> {
    let t = get_by_id(session, id)?;
    session.unpause(&t).await
}

/// Удалить из сессии; files=true — стереть файлы с диска.
pub async fn remove(session: &SharedSession, id: usize, files: bool) -> anyhow::Result<()> {
    session.delete(id.into(), files).await
}

fn get_by_id(session: &SharedSession, id: usize) -> anyhow::Result<Arc<ManagedTorrent>> {
    session
        .get(id.into())
        .ok_or_else(|| anyhow::anyhow!("torrent {id} not in session"))
}

/// Глобальные лимиты скорости (обычные или «черепашьи») -> в сессию.
pub fn apply_session_limits(app: &App) {
    let (dl, up) = app.persist.lock().unwrap().settings.active_limits();
    app.session
        .ratelimits
        .set_download_bps(std::num::NonZeroU32::new(dl.min(u32::MAX as u64) as u32));
    app.session
        .ratelimits
        .set_upload_bps(std::num::NonZeroU32::new(up.min(u32::MAX as u64) as u32));
}

#[derive(Serialize, Clone, utoipa::ToSchema)]
pub struct TorrentInfo {
    pub hash: String,
    pub id: usize,
    pub name: String,
    pub category: Option<String>,
    /// теги с точки зрения текущего юзера
    pub tags: Vec<String>,
    pub subscribers: Vec<String>,
    /// текущий юзер — подписчик; админ видит и чужие, но менять их не может
    pub mine: bool,
    /// расшарен всем (владелец может снять); чужие расшаренные видны только для чтения
    pub shared: bool,
    /// папка данных торрента, как путь в «Файлах» (для «Открыть папку»)
    pub folder: String,
    /// 0..1
    pub progress: f64,
    pub size: u64,
    pub downloaded: u64,
    pub uploaded: u64,
    pub ratio: f64,
    /// байт/сек
    pub down_speed: u64,
    pub up_speed: u64,
    /// сек, 0 = неизвестно/готово
    pub eta_sec: u64,
    /// подключённые пиры / сиды
    pub peers: u32,
    pub seeders: u32,
    /// downloading|seeding|paused|queued|checking|error
    pub status: String,
    pub error: Option<String>,
    pub added_at: u64,
    pub completed_at: Option<u64>,
    /// текущий юзер поставил персональную паузу (движок при этом может работать для других)
    pub user_paused: bool,
    /// стоит в эмулируемой очереди (ждёт слота)
    pub queued: bool,
    /// запущен принудительно: очередь его не трогает, пока не остановят или не запустят обычным стартом
    pub forced: bool,
    /// сработал лимит раздачи: "ratio" | "time" | "inactive"
    pub seeding_paused: Option<String>,
    /// байт/сек, 0 = без лимита
    pub down_limit: u64,
    pub up_limit: u64,
    /// действующие лимиты раздачи
    pub limits: ShareLimits,
    pub priority: u32,
    pub trackers: Vec<String>,
    /// первый трекер (как в qBittorrent)
    pub tracker: String,
    pub save_path: String,
    pub content_path: String,
    pub piece_size: u32,
    pub num_files: usize,
    pub private: bool,
    pub magnet_uri: String,
}

/// Список торрентов пользователя (там, где он в subscribers).
/// Если торрент закончился, а completed_at ещё пуст — проставляем (возвращает хеши к обновлению).
pub fn list_user(
    app: &App,
    p: &Persisted,
    user: &str,
    category_filter: Option<&str>,
) -> Vec<TorrentInfo> {
    let mut out = Vec::new();
    // админ видит торренты всех пользователей, расшаренные видны всем (только смотрят)
    let all = state::is_admin(p, user);
    for (hash, rec) in &p.torrents {
        if !state::visible(rec, user, all) {
            continue;
        }
        if let Some(f) = category_filter {
            if !state::category_matches(rec.category.as_deref(), f) {
                continue;
            }
        }
        let Some(t) = app.session.get(rec.id.into()) else { continue };
        out.push(build_info(app, p, hash, rec, &t, Some(user)));
    }
    out.sort_by(|a, b| {
        a.priority.cmp(&b.priority).then(b.added_at.cmp(&a.added_at)) // новые сверху
    });
    out
}

pub fn build_info(
    app: &App,
    p: &Persisted,
    hash: &str,
    rec: &TorrentRec,
    t: &ManagedTorrent,
    viewer: Option<&str>,
) -> TorrentInfo {
    let stats = t.stats();
    let name = t.name().unwrap_or_else(|| hash[..hash.len().min(12)].to_string());
    let total = stats.total_bytes;
    let progress = if total > 0 { stats.progress_bytes as f64 / total as f64 } else { 0.0 };
    let (down, up, peers, seeders) = stats
        .live
        .as_ref()
        .map(|l| {
            (
                l.download_speed.as_bytes(),
                l.upload_speed.as_bytes(),
                l.snapshot.peer_stats.live,
                l.snapshot.peer_stats.live_seeders,
            )
        })
        .unwrap_or((0, 0, 0, 0));
    let queued = app.queued.lock().unwrap().contains(hash);
    let finished = stats.finished || progress >= 1.0;
    let status = match stats.state {
        librqbit::TorrentStatsState::Error => "error",
        librqbit::TorrentStatsState::Initializing { .. } => "checking",
        librqbit::TorrentStatsState::Paused => {
            if queued {
                "queued"
            } else {
                "paused"
            }
        }
        librqbit::TorrentStatsState::Live => {
            if finished {
                "seeding"
            } else {
                "downloading"
            }
        }
    };
    let eta_sec = if !finished && down > 0 { total.saturating_sub(stats.progress_bytes) / down } else { 0 };
    let mut trackers: Vec<String> = t.shared().trackers.iter().map(|u| u.to_string()).collect();
    trackers.sort();
    let meta = t.with_metadata(|m| (m.info.info().piece_length, m.file_infos.len(), m.info.info().private));
    let (piece_size, num_files, private) = meta.unwrap_or((0, 0, false));
    // (with_metadata возвращает Result: метаданные ещё не получены для magnet-торрента)
    let sp = save_path(&data_root(app, rec), rec.category.as_deref());
    let cp = content_path(app, rec, t, &name);
    TorrentInfo {
        hash: hash.to_string(),
        id: rec.id,
        name,
        category: rec.category.clone(),
        tags: viewer.map(|u| state::torrent_tags(rec, u)).unwrap_or_default(),
        subscribers: rec.subscribers.clone(),
        shared: rec.shared,
        folder: viewer.map(|u| crate::files::to_virtual(u, &folder_rel(app, rec))).unwrap_or_default(),
        mine: viewer.is_some_and(|u| rec.subscribers.iter().any(|s| s == u)),
        progress,
        size: total,
        downloaded: stats.progress_bytes,
        uploaded: stats.uploaded_bytes,
        ratio: stats.uploaded_bytes as f64 / total.max(1) as f64,
        down_speed: down,
        up_speed: up,
        eta_sec,
        peers,
        seeders,
        status: status.to_string(),
        error: stats.error,
        added_at: rec.added_at,
        completed_at: rec.completed_at,
        user_paused: viewer
            .map(|u| rec.user_states.get(u).map(|v| v == state::USER_PAUSED).unwrap_or(false))
            .unwrap_or(false),
        queued,
        forced: rec.forced,
        seeding_paused: rec.seeding_paused.clone(),
        down_limit: rec.dl_limit,
        up_limit: rec.up_limit,
        limits: state::effective_limits(p, rec),
        priority: rec.priority,
        tracker: trackers.first().cloned().unwrap_or_default(),
        trackers,
        save_path: sp.clone(),
        content_path: cp,
        piece_size,
        num_files,
        private,
        magnet_uri: magnet_uri(hash, &t.name().unwrap_or_default(), &[]),
    }
}

// --- magnet / urls ---

/// percent-encoding для query-параметров magnet-ссылки
pub fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn magnet_uri(hash: &str, name: &str, trackers: &[String]) -> String {
    let mut s = format!("magnet:?xt=urn:btih:{hash}");
    if !name.is_empty() {
        s.push_str(&format!("&dn={}", urlencode(name)));
    }
    for t in trackers {
        s.push_str(&format!("&tr={}", urlencode(t)));
    }
    s
}

/// Хост трекера для фильтра в сайдбаре ("http://tracker.example.com:8080/announce" -> "tracker.example.com")
pub fn tracker_host(url: &str) -> String {
    url.split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(url)
        .split(['/', ':'])
        .next()
        .unwrap_or(url)
        .to_string()
}

/// Список хостов -> hash'и (для блока «Трекеры» в сайдбаре, формат sync/maindata)
pub fn trackers_map(app: &App, p: &Persisted, user: &str) -> std::collections::HashMap<String, Vec<String>> {
    let mut map: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    let all = state::is_admin(p, user); // админ видит трекеры всех торрентов
    for (hash, rec) in &p.torrents {
        if !state::visible(rec, user, all) {
            continue;
        }
        let Some(t) = app.session.get(rec.id.into()) else { continue };
        let mut hosts: Vec<String> = t
            .shared()
            .trackers
            .iter()
            .map(|u| tracker_host(u.as_str()))
            .collect();
        hosts.sort();
        hosts.dedup();
        for h in hosts {
            map.entry(h).or_default().push(hash.clone());
        }
    }
    map
}

/// Отдать .torrent: исходные байты, либо минимальный bencode из info-дикта (magnet-торренты).
pub fn torrent_bytes(t: &ManagedTorrent) -> Option<Vec<u8>> {
    t.with_metadata(|m| {
        if !m.torrent_bytes.is_empty() {
            return m.torrent_bytes.to_vec();
        }
        let trackers: Vec<String> = {
            let mut v: Vec<String> = t.shared().trackers.iter().map(|u| u.to_string()).collect();
            v.sort();
            v
        };
        let mut out = vec![b'd'];
        fn bstr(out: &mut Vec<u8>, s: &[u8]) {
            out.extend_from_slice(format!("{}:", s.len()).as_bytes());
            out.extend_from_slice(s);
        }
        if let Some(first) = trackers.first() {
            out.extend_from_slice(b"8:announce");
            bstr(&mut out, first.as_bytes());
        }
        if !trackers.is_empty() {
            out.extend_from_slice(b"13:announce-listl");
            for u in &trackers {
                out.push(b'l');
                bstr(&mut out, u.as_bytes());
                out.push(b'e');
            }
            out.push(b'e');
        }
        out.extend_from_slice(b"4:info");
        bstr(&mut out, m.info_bytes.as_ref());
        out.push(b'e');
        out
    })
    .ok()
}

/// SHA1 кусков из metadata (40 hex на кусок)
pub fn piece_hashes(t: &ManagedTorrent) -> Vec<String> {
    t.with_metadata(|m| {
        let raw: &[u8] = m.info.info().pieces.as_ref();
        raw.chunks_exact(20).map(hex::encode).collect()
    })
    .unwrap_or_default()
}

/// Какие файлы нужны (None = все)
pub fn wanted_files(t: &ManagedTorrent) -> Option<HashSet<usize>> {
    t.only_files().map(|v| v.into_iter().collect())
}

/// Задать набор нужных файлов (пустой набор = ничего не качать; librqbit сам решает)
pub async fn set_wanted_files(app: &App, t: &Arc<ManagedTorrent>, wanted: HashSet<usize>) -> anyhow::Result<()> {
    app.session.update_only_files(t, &wanted).await
}

/// Перезапустить торрент (те же файлы): новые трекеры и/или лимиты скорости.
/// librqbit не умеет менять их на лету — перезапуск = проверка существующих файлов в фоне.
/// Перезапуск торрента (новый id): смена трекеров/лимитов/пути. `move_from` = (старый корень данных, старая
/// категория) — перенести файлы оттуда в data_root(rec)/<категория>: СНАЧАЛА останавливаем (удаляем из сессии),
/// и только потом переносим — проверка файлов работающего торрента держит их открытыми.
pub async fn restart(
    app: &App,
    hash: &str,
    rec: &TorrentRec,
    trackers: Vec<String>,
    dl_limit: u64,
    up_limit: u64,
    move_from: Option<(&Path, Option<&str>)>,
) -> anyhow::Result<usize> {
    let t = app.session.get(rec.id.into()).ok_or_else(|| anyhow::anyhow!("not in session"))?;
    let bytes = t.with_metadata(|m| m.torrent_bytes.clone()).unwrap_or_default();
    let name = t.name().unwrap_or_default();
    let only_files = t.only_files();
    let paused = t.is_paused();
    let rels: Vec<std::path::PathBuf> = t.with_metadata(|m| m.file_infos.iter().map(|f| f.relative_filename.clone()).collect()).unwrap_or_default();
    app.session.delete(rec.id.into(), false).await?;
    if let Some((old_root, old_category)) = move_from {
        // папка данных: многофайловый — <корень>/<категория>/<имя>/, однофайловый — <корень>/<категория>/
        let multi = rels.len() > 1;
        move_files(&rels, &torrent_dir(old_root, old_category, &name, multi), &torrent_dir(&data_root(app, rec), rec.category.as_deref(), &name, multi), old_root)?;
    }
    let source = if !bytes.is_empty() {
        AddTorrent::from_bytes(bytes)
    } else {
        AddTorrent::from_url(magnet_uri(hash, &name, &trackers))
    };
    let (_, id) = add(
        &app.session,
        source,
        &data_root(app, rec),
        &AddOpts {
            category: rec.category.clone(),
            paused,
            trackers,
            dl_limit,
            up_limit,
            ignore_start_paused: false,
        },
    )
    .await?;
    if let Some(files) = only_files {
        if let Some(t2) = app.session.get(id.into()) {
            app.session.update_only_files(&t2, &files.into_iter().collect()).await.ok();
        }
    }
    let mut p = app.persist.lock().unwrap();
    if let Some(r) = p.torrents.get_mut(hash) {
        r.id = id;
        r.dl_limit = dl_limit;
        r.up_limit = up_limit;
    }
    state::save(&app.persist_dir, &p)?;
    Ok(id)
}

/// Фоновый тик (раз в минуту): completed_at, счётчики трафика, лимиты раздачи, очередь.
pub async fn tick(app: &App) {
    let now = state::now();
    let settings = app.persist.lock().unwrap().settings.clone();
    let mut to_pause: Vec<usize> = Vec::new();
    let mut to_resume: Vec<usize> = Vec::new();
    let mut to_remove: Vec<(String, usize)> = Vec::new();
    let (mut alltime_dl, mut alltime_ul) = (0u64, 0u64);
    let old_queue: HashSet<String> = std::mem::take(&mut *app.queued.lock().unwrap());
    let mut new_queue: HashSet<String> = HashSet::new();
    {
        let mut p = app.persist.lock().unwrap();
        let mut last = app.last_counters.lock().unwrap();
        let mut inactive = app.inactive.lock().unwrap();
        // (hash, rec, stats, is_paused)
        let mut snap: Vec<(String, TorrentRec, librqbit::TorrentStats, bool)> = Vec::new();
        for (hash, rec) in p.torrents.iter() {
            if let Some(t) = app.session.get(rec.id.into()) {
                snap.push((hash.clone(), rec.clone(), t.stats(), t.is_paused()));
            }
        }
        let mut dirty = false;
        for (hash, rec, stats, is_paused) in &snap {
            let (dl, ul) = (stats.progress_bytes, stats.uploaded_bytes);
            let prev = *last.entry(hash.clone()).or_insert((dl, ul));
            alltime_dl += dl.saturating_sub(prev.0);
            alltime_ul += ul.saturating_sub(prev.1);
            last.insert(hash.clone(), (dl, ul));
            if stats.finished && rec.completed_at.is_none() {
                if let Some(r) = p.torrents.get_mut(hash) {
                    r.completed_at = Some(now);
                    dirty = true;
                }
            }
            // лимиты раздачи: только для завершённых и не остановленных
            if stats.finished && rec.seeding_paused.is_none() {
                let lim = state::effective_limits(&p, rec);
                let ratio = stats.uploaded_bytes as f64 / stats.total_bytes.max(1) as f64;
                let seeded_min = rec.completed_at.map(|c| now.saturating_sub(c) / 60).unwrap_or(0);
                let e = inactive.entry(hash.clone()).or_insert(0);
                if !*is_paused {
                    if ul > prev.1 {
                        *e = 0;
                    } else {
                        *e += 1;
                    }
                }
                let reason = if lim.ratio > 0.0 && ratio >= lim.ratio {
                    Some("ratio")
                } else if lim.minutes > 0 && seeded_min >= lim.minutes {
                    Some("time")
                } else if lim.inactive_minutes > 0 && *e >= lim.inactive_minutes {
                    Some("inactive")
                } else {
                    None
                };
                if let Some(r) = reason {
                    tracing::info!("share limit ({r}) hit: {hash}");
                    if lim.action == "remove" {
                        to_remove.push((hash.clone(), rec.id));
                        continue;
                    }
                    if let Some(r2) = p.torrents.get_mut(hash) {
                        r2.seeding_paused = Some(r.to_string());
                    }
                    dirty = true;
                    if !*is_paused {
                        to_pause.push(rec.id);
                    }
                }
            }
        }
        p.alltime_dl += alltime_dl;
        p.alltime_ul += alltime_ul;
        if alltime_dl + alltime_ul > 0 {
            dirty = true;
        }
        // эмуляция очереди: активных не больше max_active_*, остальные — на паузу
        let mut dl: Vec<(u32, u64, &str, usize, bool)> = Vec::new();
        let mut ul: Vec<(u32, u64, &str, usize, bool)> = Vec::new();
        for (hash, rec, stats, is_paused) in &snap {
            if !state::want_running(rec)
                || rec.forced // принудительный — вне очереди
                || matches!(
                    stats.state,
                    librqbit::TorrentStatsState::Error | librqbit::TorrentStatsState::Initializing { .. }
                )
            {
                continue;
            }
            let e = (rec.priority, rec.added_at, hash.as_str(), rec.id, *is_paused);
            if stats.finished {
                if settings.max_active_uploads > 0 {
                    ul.push(e);
                }
            } else if settings.max_active_downloads > 0 {
                dl.push(e);
            }
        }
        for (mut list, max) in [(dl, settings.max_active_downloads), (ul, settings.max_active_uploads)] {
            list.sort();
            for (i, (_, _, hash, id, is_paused)) in list.iter().enumerate() {
                if (i as u32) < max {
                    if old_queue.contains(*hash) && *is_paused {
                        to_resume.push(*id);
                    }
                } else {
                    new_queue.insert(hash.to_string());
                    if !*is_paused {
                        to_pause.push(*id);
                    }
                }
            }
        }
        // очередь выключена или слот освободился — отпускаем то, что стояли на паузе мы
        for (hash, rec, _, is_paused) in &snap {
            if old_queue.contains(hash)
                && !new_queue.contains(hash)
                && *is_paused
                && state::want_running(rec)
            {
                to_resume.push(rec.id);
            }
        }
        if dirty {
            state::save(&app.persist_dir, &p).ok();
        }
    }
    *app.queued.lock().unwrap() = new_queue;
    for id in to_pause {
        pause(&app.session, id).await.ok();
    }
    for id in to_resume {
        resume(&app.session, id).await.ok();
    }
    for (hash, id) in to_remove {
        if remove(&app.session, id, true).await.is_ok() {
            let mut p = app.persist.lock().unwrap();
            p.torrents.remove(&hash);
            state::save(&app.persist_dir, &p).ok();
        }
    }
}

/// Перенос файлов торрента в новую категорию (только для завершённых:
/// качающийся торрент пишет в старые пути, двигать его нельзя).
/// Возвращает перенесённые файлы; пустые каталоги в старом месте подчищаются.
/// Перенести файлы торрента (rels — относительно его папки данных). `stop_at` — старый корень данных: опустевшие
/// папки в старом месте подчищаем вместе с папкой (под)категории, сам корень и выше — нет. -> сколько перенесли.
pub fn move_files(rels: &[std::path::PathBuf], old_dir: &Path, new_dir: &Path, stop_at: &Path) -> anyhow::Result<usize> {
    tracing::info!("move: {} files {} -> {}", rels.len(), old_dir.display(), new_dir.display());
    anyhow::ensure!(!rels.is_empty(), "no file info yet");
    std::fs::create_dir_all(new_dir)?;
    let mut moved = 0;
    for rel in rels {
        let from = old_dir.join(rel);
        let to = new_dir.join(rel);
        if !from.exists() {
            continue;
        }
        if let Some(parent) = to.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if std::fs::rename(&from, &to).is_err() {
            // на всякий случай копия+удаление (разные тома)
            std::fs::copy(&from, &to)?;
            std::fs::remove_file(&from)?;
        }
        moved += 1;
    }
    // подчистить опустевшие папки в старом месте: remove_dir удаляет только пустые, так что мусор и файлы
    // других торрентов не тронет. Берём предков всех файлов, а не только первого: внутри <имя>/ бывают
    // сиблинги A/ и B/. BTreeSet с конца = от длинных путей к коротким, ребёнок всегда раньше родителя
    if old_dir.starts_with(stop_at) {
        let mut dirs = std::collections::BTreeSet::new();
        for rel in rels {
            dirs.extend(old_dir.join(rel).ancestors().skip(1).take_while(|d| *d != stop_at).map(Path::to_path_buf));
        }
        for dir in dirs.iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
    }
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_shows_whole_chain() {
        let e = flat(anyhow::Error::new(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "os error 13")).context("error opening \"/state/session/session.json.tmp\""));
        assert_eq!(e.to_string(), "error opening \"/state/session/session.json.tmp\": os error 13");
    }

    #[test]
    fn magnet_and_tracker_host() {
        let m = magnet_uri("abc", "My Torrent (2024)", &["http://t.example.com/a?x=1".into()]);
        assert_eq!(m, "magnet:?xt=urn:btih:abc&dn=My%20Torrent%20%282024%29&tr=http%3A%2F%2Ft.example.com%2Fa%3Fx%3D1");
        assert_eq!(tracker_host("http://bt.piratbit.club:8080/announce"), "bt.piratbit.club");
        assert_eq!(tracker_host("udp://9.rarbg.com:2710/announce"), "9.rarbg.com");
        assert_eq!(tracker_host("garbage"), "garbage");
    }

    #[test]
    fn move_files_cleans_empty_dirs() {
        let tmp = std::env::temp_dir().join(format!("ts_mv_{}", std::process::id()));
        let root = tmp.join("downloads");
        let rels = [std::path::PathBuf::from("A/x.bin"), std::path::PathBuf::from("B/y.bin")];
        let put = |dir: &Path, rel: &str| {
            let f = dir.join(rel);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, b"data").unwrap();
        };
        // многофайловый с подпапками-сиблингами: уходят <имя>/ и опустевшая (под)категория целиком
        let old = torrent_dir(&root, Some("фильмы/новое"), "Торрент", true);
        put(&old, "A/x.bin");
        put(&old, "B/y.bin");
        std::fs::create_dir_all(root.join("фильмы").join("другой")).unwrap();
        let new = torrent_dir(&root, Some("сериалы"), "Торрент", true);
        assert_eq!(move_files(&rels, &old, &new, &root).unwrap(), 2);
        assert!(new.join("A/x.bin").exists() && new.join("B/y.bin").exists());
        assert!(!root.join("фильмы/новое").exists(), "опустевшая подкатегория удалена");
        assert!(root.join("фильмы/другой").exists(), "чужие папки не тронуты");
        assert!(root.exists(), "корень на месте");
        // мусор в старой папке → она остаётся, файлы в ней тоже
        put(&new, "B/junk.txt");
        let new2 = torrent_dir(&tmp, None, "x", true);
        assert_eq!(move_files(&rels, &new, &new2, &root).unwrap(), 2);
        assert!(new.join("B/junk.txt").exists() && new.exists());
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn torrent_dir_like_qbittorrent() {
        let dl = Path::new("/dl");
        assert_eq!(torrent_dir(dl, Some("movies"), "Film", false), PathBuf::from("/dl/movies"));
        assert_eq!(torrent_dir(dl, Some("movies"), "Film", true), PathBuf::from("/dl/movies/Film"));
        assert_eq!(torrent_dir(dl, None, "../a/b", true), PathBuf::from("/dl/.._a_b"));
        assert_eq!(torrent_dir(dl, None, "..", true), PathBuf::from("/dl/_"));
    }

    #[test]
    fn save_path_has_trailing_slash() {
        assert_eq!(save_path(Path::new("/dl"), Some("movies")), "/dl/movies/");
        assert_eq!(save_path(Path::new("/dl"), None), "/dl/");
    }
}
