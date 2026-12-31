// Детали торрента: вкладки «Общие», «Пиры», «Трекеры», «Файлы», экспорт .torrent.
// Формы ответов — как в qBittorrent WebAPI, чтобы переиспользовать их в /api/v2.

use crate::api::{own_torrent, visible_torrent, App};
use crate::auth::CurrentUser;
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use librqbit::ManagedTorrent;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::SeekFrom;
use tokio::io::{AsyncReadExt, AsyncSeekExt};

fn not_found() -> Response {
    (StatusCode::NOT_FOUND, "torrent not found").into_response()
}

/// GET /torrents/{hash} — «Общие»: TorrentInfo + метаданные, времена, средние скорости.
pub async fn get_detail(user: CurrentUser, State(app): State<App>, Path(hash): Path<String>) -> Response {
    let Some((rec, t)) = visible_torrent(&app, &user.0, &hash) else { return not_found() };
    let p = app.persist.lock().unwrap();
    let info = crate::torrent::build_info(&app, &p, &hash, &rec, &t, Some(&user.0));
    drop(p);
    let Ok(mut v) = serde_json::to_value(&info) else { return StatusCode::INTERNAL_SERVER_ERROR.into_response() };
    let stats = t.stats();
    let now = crate::state::now();
    let time_active = now.saturating_sub(rec.added_at);
    let seeding_time = rec.completed_at.map(|c| now.saturating_sub(c)).unwrap_or(0);
    let (wasted, dl_avg) = stats
        .live
        .as_ref()
        .map(|l| {
            let wasted = l.snapshot.fetched_bytes.saturating_sub(l.snapshot.downloaded_and_checked_bytes);
            let avg = if l.snapshot.total_piece_download_ms > 0 {
                l.snapshot.downloaded_and_checked_bytes
                    .saturating_mul(1000)
                    / l.snapshot.total_piece_download_ms
            } else {
                0
            };
            (wasted, avg)
        })
        .unwrap_or((0, 0));
    let piece_size = info.piece_size as u64;
    let (comment, created_by, creation_date) = t
        .with_metadata(|m| -> (Option<String>, Option<String>, Option<u64>) {
            if m.torrent_bytes.is_empty() {
                return (None, None, None);
            }
            match librqbit::torrent_from_bytes(&m.torrent_bytes) {
                Ok(meta) => (
                    meta.comment.as_ref().map(|b| String::from_utf8_lossy(b.as_ref()).into_owned()),
                    meta.created_by.as_ref().map(|b| String::from_utf8_lossy(b.as_ref()).into_owned()),
                    meta.creation_date.map(|d| d as u64),
                ),
                Err(_) => (None, None, None),
            }
        })
        .unwrap_or((None, None, None));
    v["time_active"] = json!(time_active);
    v["seeding_time"] = json!(seeding_time);
    v["downloaded_session"] = json!(stats.progress_bytes);
    v["uploaded_session"] = json!(stats.uploaded_bytes);
    v["dl_speed_avg"] = json!(dl_avg);
    v["up_speed_avg"] = json!(if seeding_time > 0 { stats.uploaded_bytes / seeding_time } else { 0 });
    v["wasted"] = json!(wasted);
    v["pieces_num"] = json!(if piece_size > 0 { info.size.div_ceil(piece_size) } else { 0 });
    v["pieces_have"] = json!(if piece_size > 0 { stats.progress_bytes / piece_size } else { 0 });
    v["comment"] = json!(comment);
    v["created_by"] = json!(created_by);
    v["creation_date"] = json!(creation_date);
    v["infohash_v1"] = json!(hash);
    v["infohash_v2"] = json!("");
    v["magnet_uri"] = json!(crate::torrent::magnet_uri(&hash, &info.name, &info.trackers));
    v["availability"] = json!(-1);
    v["connections"] = json!(info.peers);
    v["connections_limit"] = json!(0);
    v["reannounce"] = json!(0);
    v["only_files"] = json!(t.only_files());
    Json(v).into_response()
}

/// GET /torrents/{hash}/peers — формат sync/torrentPeers (rid игнорируем: всегда полный снимок).
pub async fn get_peers(user: CurrentUser, State(app): State<App>, Path(hash): Path<String>) -> Response {
    let Some((_, t)) = visible_torrent(&app, &user.0, &hash) else { return not_found() };
    Json(peers_snapshot(&t)).into_response()
}

pub fn peers_snapshot(t: &ManagedTorrent) -> Value {
    // PeerStatsFilter::default() = только живые подключения (тип фильтра вне публичного API librqbit)
    let mut peers: HashMap<String, Value> = HashMap::new();
    if let Some(live) = t.live() {
        let snap = live.per_peer_stats_snapshot(Default::default());
        for (addr, st) in snap.peers {
            let (ip, port) = match addr.rsplit_once(':') {
                Some((ip, p)) => (ip.to_string(), p.parse::<u32>().unwrap_or(0)),
                None => (addr.clone(), 0),
            };
            peers.insert(
                addr,
                json!({
                    "ip": ip, "port": port, "connection": st.conn_kind.map(|k| k.to_string()).unwrap_or_default(),
                    "client": st.client_name.unwrap_or_default(), "state": st.state,
                    "dl_speed": 0, "up_speed": 0,
                    "downloaded": st.counters.fetched_bytes, "uploaded": st.counters.uploaded_bytes,
                    "progress": 0, "relevance": 0, "files": "", "flags": "", "flags_desc": "",
                    "country": "", "country_code": "",
                }),
            );
        }
    }
    json!({ "full_update": true, "rid": 0, "show_flags": false, "peers": peers })
}

/// GET /torrents/{hash}/trackers — список + псевдо-трекеры DHT/PeX/LSD (как в qBittorrent).
pub async fn get_trackers(user: CurrentUser, State(app): State<App>, Path(hash): Path<String>) -> Response {
    let Some((_, t)) = visible_torrent(&app, &user.0, &hash) else { return not_found() };
    Json(trackers_list(&app, &t)).into_response()
}

pub fn trackers_list(app: &App, t: &ManagedTorrent) -> Vec<Value> {
    let dht = if app.session.get_dht().is_some() { 2 } else { 0 };
    let empty = |url: &str, status: i32| {
        json!({ "url": url, "status": status, "tier": -1, "num_seeds": 0, "num_leeches": 0, "num_peers": 0,
                "num_downloaded": 0, "msg": "", "next_announce": 0, "min_announce": 0, "endpoints": [] })
    };
    let mut out = vec![
        empty("** [DHT] **", dht),
        empty("** [PeX] **", 2),
        empty("** [LSD] **", 2),
    ];
    for u in &t.shared().trackers {
        out.push(json!({
            "url": u.to_string(), "status": 2, "tier": 0, "num_seeds": 0, "num_leeches": 0, "num_peers": 0,
            "num_downloaded": 0, "msg": "librqbit не сообщает статус анонса", "next_announce": 0,
            "min_announce": 0, "endpoints": [],
        }));
    }
    out
}

#[derive(Deserialize)]
pub struct TrackersReq {
    #[serde(default)]
    pub urls: Vec<String>,
}

/// POST /torrents/{hash}/trackers {urls} — добавить трекеры (перезапуск торрента)
pub async fn post_trackers(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
    Json(req): Json<TrackersReq>,
) -> Response {
    let Some((rec, t)) = own_torrent(&app, &user.0, &hash) else { return not_found() };
    let mut trackers: Vec<String> = t.shared().trackers.iter().map(|u| u.to_string()).collect();
    for u in req.urls.into_iter().filter(|u| u.starts_with("http://") || u.starts_with("https://") || u.starts_with("udp://")) {
        if !trackers.contains(&u) {
            trackers.push(u);
        }
    }
    trackers.sort();
    match crate::torrent::restart(&app, &hash, &rec, trackers, rec.dl_limit, rec.up_limit, None).await {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::CONFLICT, e.to_string()).into_response(),
    }
}

/// DELETE /torrents/{hash}/trackers {urls} — убрать трекеры (перезапуск торрента)
pub async fn delete_trackers(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
    Json(req): Json<TrackersReq>,
) -> Response {
    let Some((rec, t)) = own_torrent(&app, &user.0, &hash) else { return not_found() };
    let trackers: Vec<String> = t
        .shared()
        .trackers
        .iter()
        .map(|u| u.to_string())
        .filter(|u| !req.urls.contains(u))
        .collect();
    match crate::torrent::restart(&app, &hash, &rec, trackers, rec.dl_limit, rec.up_limit, None).await {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::CONFLICT, e.to_string()).into_response(),
    }
}

/// GET /torrents/{hash}/files — qbt-форма: index, name, size, progress, priority, piece_range
pub async fn get_files(user: CurrentUser, State(app): State<App>, Path(hash): Path<String>) -> Response {
    let Some((_, t)) = visible_torrent(&app, &user.0, &hash) else { return not_found() };
    Json(files_list(&t)).into_response()
}

pub fn files_list(t: &ManagedTorrent) -> Vec<Value> {
    let stats = t.stats();
    let wanted = crate::torrent::wanted_files(t);
    t.with_metadata(|m| {
        m.file_infos
            .iter()
            .enumerate()
            .map(|(i, f)| {
                let have = stats.file_progress.get(i).copied().unwrap_or(0);
                let len = f.len;
                json!({
                    "index": i, "name": f.relative_filename.display().to_string(), "size": len,
                    "progress": if len > 0 { have as f64 / len as f64 } else { 0.0 },
                    "priority": wanted.as_ref().map(|w| w.contains(&i)).unwrap_or(true) as i32,
                    "availability": -1, "is_seed": stats.finished,
                    "piece_range": [f.piece_range.start, f.piece_range.end],
                })
            })
            .collect()
    })
    .unwrap_or_default()
}

#[derive(Deserialize, Default)]
pub struct FilesReq {
    /// полный список индексов, которые НЕ качать
    pub skip: Option<Vec<usize>>,
    /// либо однофайловое изменение: index + priority (0 = пропустить, 1 = качать)
    pub index: Option<usize>,
    pub priority: Option<i32>,
    pub wanted: Option<Vec<usize>>,
}

/// POST /torrents/{hash}/files — какие файлы качать: {skip:[..]} | {wanted:[..]} | {index, priority}
pub async fn post_files(
    user: CurrentUser,
    State(app): State<App>,
    Path(hash): Path<String>,
    Json(req): Json<FilesReq>,
) -> Response {
    let Some((_, t)) = own_torrent(&app, &user.0, &hash) else { return not_found() };
    let n = t.with_metadata(|m| m.file_infos.len()).unwrap_or(0);
    let cur = crate::torrent::wanted_files(&t).unwrap_or_else(|| (0..n).collect());
    let wanted: HashSet<usize> = if let Some(w) = req.wanted {
        w.into_iter().filter(|i| *i < n).collect()
    } else if let Some(skip) = req.skip {
        (0..n).filter(|i| !skip.contains(i)).collect()
    } else if let Some(i) = req.index {
        let mut w = cur;
        if req.priority.unwrap_or(1) == 0 { w.remove(&i); } else if i < n { w.insert(i); }
        w
    } else {
        return (StatusCode::BAD_REQUEST, "skip | wanted | index+priority required").into_response();
    };
    match crate::torrent::set_wanted_files(&app, &t, wanted).await {
        Ok(_) => StatusCode::OK.into_response(),
        Err(e) => (StatusCode::CONFLICT, e.to_string()).into_response(),
    }
}

/// GET /torrents/{hash}/stream/{file} — файл прямо из торрента (HTTP Range), без скачивания на диск:
/// недостающие куски запрашиваются у пиров в приоритете, так что можно смотреть недокачанное.
pub async fn stream_file(
    user: CurrentUser,
    State(app): State<App>,
    Path((hash, file)): Path<(String, usize)>,
    headers: axum::http::HeaderMap,
) -> Response {
    let Some((_, t)) = visible_torrent(&app, &user.0, &hash) else { return not_found() };
    let stats = t.stats();
    let (len, name) = t.with_metadata(|m| m.file_infos.get(file).map(|f| (f.len, f.relative_filename.display().to_string())).unwrap_or_default()).unwrap_or_default();
    if len == 0 {
        return not_found();
    }
    // на паузе недостающие куски никто не запросит — поток висел бы вечно; честно отказываем
    let have = stats.file_progress.get(file).copied().unwrap_or(0);
    if t.is_paused() && have < len {
        return (StatusCode::CONFLICT, "файл не скачан, а торрент на паузе — запустите его").into_response();
    }
    let mut stream = match t.stream(file).await {
        Ok(s) => s,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    let total = stream.len();
    let mut h = axum::http::HeaderMap::new();
    h.insert(header::ACCEPT_RANGES, "bytes".parse().unwrap());
    if let Some(m) = mime_type(&name) {
        h.insert(header::CONTENT_TYPE, m.parse().unwrap());
    }
    // Range: bytes=start-end (как в librqbit http_api)
    let range = headers
        .get(header::RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("bytes="))
        .and_then(|v| v.split_once('-'))
        .and_then(|(s, e)| Some((s.parse::<u64>().ok()?, if e.is_empty() { None } else { Some(e.parse::<u64>().ok()?.saturating_add(1)) })));
    let (status, body): (StatusCode, Body) = if let Some((start, end)) = range {
        if start >= total || end.is_some_and(|e| e <= start || e > total) {
            return (StatusCode::RANGE_NOT_SATISFIABLE, [(header::CONTENT_RANGE, format!("bytes */{total}"))]).into_response();
        }
        let end = end.unwrap_or(total);
        if let Err(e) = stream.seek(SeekFrom::Start(start)).await {
            return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
        }
        h.insert(header::CONTENT_LENGTH, (end - start).to_string().parse().unwrap());
        h.insert(header::CONTENT_RANGE, format!("bytes {}-{}/{}", start, end - 1, total).parse().unwrap());
        (StatusCode::PARTIAL_CONTENT, Body::from_stream(tokio_util::io::ReaderStream::with_capacity(stream.take(end - start), 65536)))
    } else {
        h.insert(header::CONTENT_LENGTH, total.to_string().parse().unwrap());
        (StatusCode::OK, Body::from_stream(tokio_util::io::ReaderStream::with_capacity(stream, 65536)))
    };
    (status, h, body).into_response()
}

/// Тип по расширению — для <video>/<audio> в браузере
fn mime_type(name: &str) -> Option<&'static str> {
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "mp4" | "m4v" | "mov" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "ts" | "m2ts" => "video/mp2t",
        "mp3" => "audio/mpeg",
        "m4a" | "m4b" => "audio/mp4",
        "aac" => "audio/aac",
        "flac" => "audio/flac",
        "wav" => "audio/wav",
        "ogg" | "opus" => "audio/ogg",
        "pdf" => "application/pdf",
        _ => return None,
    })
}

/// GET /torrents/{hash}/torrent — экспорт .torrent
pub async fn export_torrent(user: CurrentUser, State(app): State<App>, Path(hash): Path<String>) -> Response {
    let Some((_, t)) = visible_torrent(&app, &user.0, &hash) else { return not_found() };
    let Some(bytes) = crate::torrent::torrent_bytes(&t) else { return not_found() };
    let name = t.name().unwrap_or_else(|| hash.clone());
    let mut resp = Body::from(bytes).into_response();
    resp.headers_mut().insert(header::CONTENT_TYPE, "application/x-bittorrent".parse().unwrap());
    if let Ok(v) = header::HeaderValue::from_str(&format!("attachment; filename=\"{name}.torrent\"")) {
        resp.headers_mut().insert(header::CONTENT_DISPOSITION, v);
    }
    resp
}
