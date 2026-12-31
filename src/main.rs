#![recursion_limit = "1024"]
mod api;
mod auth;
mod compat;
mod config;
mod detail;
mod files;
mod logbuf;
mod qbt_import;
mod sso;
mod state;
mod system;
mod torrent;
mod update;

use axum::middleware;
use axum::routing::{delete, get, post};
use axum::http::header;
use axum::Router;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use sha2::Digest;
use utoipa::OpenApi;

// Статика — внутри бинарника: «Настройки → Обновление» подменяет только бинарник, и с COPY static
// в контейнере оказывался новый API со старым JS (вкладка «Пользователи» в AD-режиме и пр.).
// В debug-сборке rust-embed читает файлы с диска — правки JS видны без пересборки.
#[derive(rust_embed::RustEmbed)]
#[folder = "static"]
struct Static;

/// файл из статики: "/" → index.html; ETag по содержимому, If-None-Match → 304
fn static_file(path: &str, if_none_match: Option<&str>) -> Response {
    let path = path.trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    let Some(f) = Static::get(path) else { return (StatusCode::NOT_FOUND, "not found").into_response() };
    let data = f.data;
    let etag = format!("\"{}\"", &format!("{:x}", sha2::Sha256::digest(data.as_ref()))[..32]);
    let mime = mime_guess::from_path(path).first_raw().unwrap_or("application/octet-stream");
    let headers = [(header::CONTENT_TYPE, HeaderValue::from_str(mime).unwrap()), (header::ETAG, HeaderValue::from_str(&etag).unwrap())];
    if if_none_match.is_some_and(|v| v == etag || v == "*") {
        return (StatusCode::NOT_MODIFIED, headers).into_response();
    }
    (StatusCode::OK, headers, data).into_response()
}

async fn static_handler(uri: Uri, headers: HeaderMap) -> Response {
    static_file(uri.path(), headers.get(header::IF_NONE_MATCH).and_then(|v| v.to_str().ok()))
}

/// index.html из бинарника: страница «/» собирается в auth::index (Negotiate/куки), а не через static_handler.
/// Раньше читали static/index.html с диска — после переноса статики в бинарник в образе не было каталога,
/// и «/» отдавался пустым (200, 0 байт).
pub(crate) fn index_html() -> std::borrow::Cow<'static, [u8]> {
    Static::get("index.html").map_or_else(|| std::borrow::Cow::Borrowed::<[u8]>(&[]), |f| f.data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_embedded_index_etag_404() {
        let ok = static_file("/", None);
        assert_eq!(ok.status(), StatusCode::OK);
        assert!(ok.headers()[header::CONTENT_TYPE].to_str().unwrap().starts_with("text/html"));
        let etag = ok.headers()[header::ETAG].to_str().unwrap().to_string();
        assert_eq!(static_file("/index.html", Some(&etag)).status(), StatusCode::NOT_MODIFIED);
        assert_eq!(static_file("/js/app-header.js", None).status(), StatusCode::OK);
        assert_eq!(static_file("/nope.js", None).status(), StatusCode::NOT_FOUND);
        // «/» отдаёт auth::index из того же встроенного index.html — не пустой (баг: 200 с 0 байт)
        assert!(index_html().starts_with(b"<!DOCTYPE html>"));
    }
}
use utoipa_swagger_ui::SwaggerUi;

#[derive(OpenApi)]
#[openapi(
    paths(
        auth::login,
        api::post_torrent_file,
        auth::logout,
        api::get_torrents,
        api::post_torrents,
        api::delete_torrent,
        api::post_pause,
        api::post_resume,
        api::post_category,
        api::post_tags,
        api::post_limits,
        api::post_speed,
        api::post_priority,
        api::post_categories,
        api::get_categories,
        api::delete_categories,
        api::post_category_limits,
        api::get_tags,
        api::post_tags_create,
        api::delete_tag,
        api::get_trackers,
        files::get_files,
        files::delete_file,
        files::get_file,
        api::get_me,
        api::get_users,
        api::post_users,
        api::delete_user,
        api::post_password,
    ),
    components(schemas(
        auth::LoginReq,
        torrent::TorrentInfo,
        api::AddTorrentReq,
        api::SetCategoryReq,
        api::NameReq,
        api::CategoryInfo,
        api::SetTagsReq,
        api::SetLimitsReq,
        api::SetSpeedReq,
        api::PriorityReq,
        files::EntryInfo,
        api::UserInfo,
        api::NewUser,
        api::SetPasswordReq,
    )),
    info(title = "TorrentService", description = "Мультипользовательский веб-клиент торрентов (librqbit). Категории с вложенностью через '/', теги, лимиты раздачи, очередь, дедуп торрентов между пользователями, изоляция, qBittorrent-совместимый слой для *arr и мобильных клиентов на /api/v2.")
)]
struct ApiDoc;

fn v2() -> Router<api::App> {
    use compat as c;
    Router::new()
        .route("/api/v2/app/version", get(c::app_version))
        .route("/api/v2/app/webapiVersion", get(c::app_webapi_version))
        .route("/api/v2/app/buildInfo", get(c::app_build_info))
        .route("/api/v2/app/defaultSavePath", get(c::app_default_save_path))
        .route("/api/v2/app/preferences", get(c::app_preferences).post(c::app_set_preferences))
        .route("/api/v2/app/setPreferences", post(c::app_set_preferences))
        .route("/api/v2/app/networkInterfaceList", get(c::app_network_interfaces))
        // торренты
        .route("/api/v2/torrents/info", get(c::torrents_info))
        .route("/api/v2/torrents/count", get(c::torrents_count))
        .route("/api/v2/torrents/add", post(c::torrents_add))
        .route("/api/v2/torrents/delete", post(c::torrents_delete))
        .route("/api/v2/torrents/pause", post(c::torrents_pause))
        .route("/api/v2/torrents/stop", post(c::torrents_pause))
        .route("/api/v2/torrents/resume", post(c::torrents_resume))
        .route("/api/v2/torrents/start", post(c::torrents_resume))
        .route("/api/v2/torrents/setCategory", post(c::torrents_set_category))
        .route("/api/v2/torrents/setLocation", post(c::torrents_set_location))
        .route("/api/v2/torrents/rename", post(c::torrents_rename))
        .route("/api/v2/torrents/setDownloadLimit", post(c::torrents_set_download_limit))
        .route("/api/v2/torrents/setUploadLimit", post(c::torrents_set_upload_limit))
        .route("/api/v2/torrents/setShareLimits", post(c::torrents_set_share_limits))
        .route("/api/v2/torrents/filePrio", post(c::torrents_file_prio))
        .route("/api/v2/torrents/topPrio", post(c::torrents_top_prio))
        .route("/api/v2/torrents/bottomPrio", post(c::torrents_bottom_prio))
        .route("/api/v2/torrents/increasePrio", post(c::torrents_increase_prio))
        .route("/api/v2/torrents/decreasePrio", post(c::torrents_decrease_prio))
        .route("/api/v2/torrents/addPeers", post(c::torrents_add_peers))
        .route("/api/v2/torrents/properties", get(c::torrents_properties))
        .route("/api/v2/torrents/trackers", get(c::torrents_trackers))
        .route("/api/v2/torrents/webseeds", get(c::torrents_webseeds))
        .route("/api/v2/torrents/files", get(c::torrents_files))
        .route("/api/v2/torrents/pieceStates", get(c::torrents_piece_states))
        .route("/api/v2/torrents/pieceHashes", get(c::torrents_piece_hashes))
        .route("/api/v2/torrents/export", get(c::torrents_export))
        // то, что librqbit не умеет: честный Ok. без действия
        .route("/api/v2/torrents/recheck", post(c::torrents_noop))
        .route("/api/v2/torrents/reannounce", post(c::torrents_noop))
        .route("/api/v2/torrents/setForceStart", post(c::torrents_noop))
        .route("/api/v2/torrents/setSuperSeeding", post(c::torrents_noop))
        .route("/api/v2/torrents/toggleSequentialDownload", post(c::torrents_noop))
        .route("/api/v2/torrents/toggleFirstLastPiecePrio", post(c::torrents_noop))
        // категории и теги
        .route("/api/v2/torrents/categories", get(c::torrents_categories))
        .route("/api/v2/torrents/createCategory", post(c::torrents_create_category))
        .route("/api/v2/torrents/editCategory", post(c::torrents_edit_category))
        .route("/api/v2/torrents/removeCategories", post(c::torrents_remove_categories))
        .route("/api/v2/torrents/tags", get(c::torrents_tags))
        .route("/api/v2/torrents/addTags", post(c::torrents_add_tags))
        .route("/api/v2/torrents/removeTags", post(c::torrents_remove_tags))
        .route("/api/v2/torrents/setTags", post(c::torrents_set_tags))
        // скорость
        .route("/api/v2/transfer/info", get(c::transfer_info))
        .route("/api/v2/transfer/setDownloadLimit", post(c::transfer_set_download_limit))
        .route("/api/v2/transfer/setUploadLimit", post(c::transfer_set_upload_limit))
        .route("/api/v2/transfer/toggleSpeedLimitsMode", post(c::transfer_toggle_alt))
        .route("/api/v2/transfer/setSpeedLimitsMode", post(c::transfer_set_alt_mode))
        // sync и журнал
        .route("/api/v2/sync/maindata", get(c::sync_maindata))
        .route("/api/v2/sync/torrentPeers", get(c::sync_torrent_peers))
        .route("/api/v2/log/main", get(c::log_main))
        .route("/api/v2/log/peers", get(c::log_peers))
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cfg = config::Config::from_env()?;
    std::fs::create_dir_all(&cfg.persist_dir)?;
    let log = logbuf::LogBuf::default();
    logbuf::init(&log);
    let persist = state::init(&cfg)?;
    let session = torrent::init(&cfg).await?;
    // librqbit пишет в <persist>/session (session.json.tmp, .bitv): если каталог достался от другого uid
    // (смена PUID, старый entry.sh без chown -R) — добавление торрента падает с "error opening …session.json.tmp"
    let probe = cfg.persist_dir.join("session/.write-test");
    if let Err(e) = std::fs::write(&probe, b"") {
        tracing::error!(
            "нет прав на запись в {}: {e} (uid={} gid={}); исправить на хосте: docker compose exec -u 0 service_torrent_service chown -R {}:{} /state",
            probe.parent().unwrap().display(), unsafe { libc::getuid() }, unsafe { libc::getgid() }, unsafe { libc::getuid() }, unsafe { libc::getgid() }
        );
    } else {
        let _ = std::fs::remove_file(&probe);
    }
    let auth_state = auth::AuthState {
        secret: auth::secret_from(&cfg, &persist),
        mode: cfg.auth_mode.clone(),
        ad_url: cfg.ad_url.clone(),
        ad_domain: cfg.ad_domain.clone(),
        sso_spn: cfg.sso_spn.clone(),
        sso_enabled: cfg.sso_enabled,
        admin_group: cfg.admin_group.clone(),
        admins: std::env::var("ADMINS")
            .unwrap_or_default()
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        persist_dir: cfg.persist_dir.clone(),
    };
    let app_state = api::App {
        session,
        persist: Arc::new(std::sync::Mutex::new(persist)),
        downloads_dir: cfg.downloads_dir.clone(),
        persist_dir: cfg.persist_dir.clone(),
        auth: auth_state.clone(),
        queued: Arc::new(std::sync::Mutex::new(HashSet::new())),
        log,
        last_counters: Arc::new(std::sync::Mutex::new(HashMap::new())),
        inactive: Arc::new(std::sync::Mutex::new(HashMap::new())),
        sync: Arc::new(std::sync::Mutex::new(HashMap::new())),
        started_at: state::now(),
        client: update::client(),
    };
    torrent::apply_session_limits(&app_state);
    if cfg.sso_enabled {
        sso::setup_krb5(&cfg.ad_domain, &cfg.ad_url, &cfg.persist_dir);
    }
    // фоновый тик: completed_at, счётчики, лимиты раздачи, очередь
    {
        let app = app_state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(60));
            tick.tick().await; // первый сразу
            loop {
                torrent::tick(&app).await;
                tick.tick().await;
            }
        });
    }

    let protected = Router::new()
        .route("/torrents", get(api::get_torrents).post(api::post_torrents))
        .route("/torrents/file", post(api::post_torrent_file))
        .route("/torrents/create", post(system::create_torrent))
        .route("/torrents/{hash}", delete(api::delete_torrent))
        .route("/torrents/{hash}/pause", post(api::post_pause))
        .route("/torrents/{hash}/resume", post(api::post_resume))
        .route("/torrents/{hash}/category", post(api::post_category))
        .route("/torrents/{hash}/share", post(api::post_share))
        .route("/torrents/{hash}/tags", post(api::post_tags))
        .route("/torrents/{hash}/limits", post(api::post_limits))
        .route("/torrents/{hash}/speed", post(api::post_speed))
        .route("/torrents/{hash}/priority", post(api::post_priority))
        // вкладки деталей
        .route("/torrents/{hash}", get(detail::get_detail))
        .route("/torrents/{hash}/peers", get(detail::get_peers))
        .route("/torrents/{hash}/trackers", get(detail::get_trackers).post(detail::post_trackers).delete(detail::delete_trackers))
        .route("/torrents/{hash}/files", get(detail::get_files).post(detail::post_files))
        .route("/torrents/{hash}/torrent", get(detail::export_torrent))
        .route("/torrents/{hash}/stream/{file}", get(detail::stream_file))
        .route("/categories", get(api::get_categories).post(api::post_categories))
        .route("/categories/{name}", delete(api::delete_categories))
        .route("/categories/{name}/limits", post(api::post_category_limits))
        .route("/tags", get(api::get_tags).post(api::post_tags_create))
        .route("/tags/{name}", delete(api::delete_tag))
        .route("/trackers", get(api::get_trackers))
        .route("/transfer", get(system::get_transfer))
        .route("/transfer/alt", post(system::post_alt))
        .route("/transfer/limits", post(system::post_limits))
        .route("/settings", get(system::get_settings).post(system::post_settings))
        .route("/log", get(system::get_log))
        .route("/stats", get(system::get_stats))
        .route("/files", get(files::get_files).delete(files::delete_file))
        .route("/file", get(files::get_file))
        .route("/import/qbittorrent", get(qbt_import::status).post(qbt_import::import))
        .route("/api/update/check", get(update::update_check))
        .route("/api/update/apply", post(update::update_apply))
        .route("/me", get(api::get_me))
        // админка /users — проверка роли внутри хендлеров (require_admin_user)
        .route("/users", get(api::get_users).post(api::post_users))
        .route("/users/{name}", delete(api::delete_user))
        .route("/users/{name}/password", post(api::post_password))
        .merge(v2())
        // route_layer действует только на маршруты выше
        .route_layer(middleware::from_fn_with_state(
            auth_state.clone(),
            auth::require_auth,
        ))
        .with_state(app_state.clone());

    let app = Router::new()
        .merge(protected)
        // дальше — публичные
        .route("/health", get(|| async { "ok" }))
        // страница: без куки доменной машине предлагается Negotiate (SSO), см. auth::index
        .route("/", get(auth::index))
        // версия сборки — без входа: её опрашивает UI после «Обновить», когда сессии в памяти погасли
        .route("/api/version", get(update::version))
        .route("/login", post(auth::login))
        .route("/logout", post(auth::logout))
        // логин qBittorrent-клиентов — публичный, как у оригинала
        .route("/api/v2/auth/login", post(compat::v2_auth))
        .route("/api/v2/auth", post(compat::v2_auth))
        .route("/api/v2/auth/logout", post(compat::v2_logout))
        .merge(SwaggerUi::new("/swagger-ui").url("/api-docs/openapi.json", ApiDoc::openapi()))
        .fallback(static_handler)
        // ничего не кэшируем: после обновления браузер не должен держать старые модули
        .layer(tower_http::set_header::SetResponseHeaderLayer::overriding(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("no-cache"),
        ))
        .with_state(app_state);

    let addr = std::net::SocketAddr::from(([0, 0, 0, 0], cfg.port));
    tracing::info!(
        "listening on http://{addr} (auth={:?}, downloads={}, persist={})",
        cfg.auth_mode,
        cfg.downloads_dir.display(),
        cfg.persist_dir.display()
    );
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}
