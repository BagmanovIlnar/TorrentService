// Обновление из браузера — как в hls-dl: последний релиз GitHub (CI собирает статический бинарник на каждый
// push в main), скачать, сверить sha256, подменить свой файл и выйти — Docker поднимет новую версию (restart).
use crate::api::{admin_only, App};
use crate::auth::CurrentUser;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

// репозиторий «Обновления» — константа, а не настройка: «Обновить» ставит любой бинарник из репозитория,
// и правом раздавать эту ссылку через интерфейс никто не должен обладать
const UPDATE_URL: &str = "https://github.com/BagmanovIlnar/TorrentService";
const UPDATE_ASSET: &str = "torrent-service-x86_64-unknown-linux-musl"; // единственная архитектура CI
const UPDATE_API_REPO: &str = "BagmanovIlnar/TorrentService";

pub fn client() -> reqwest::Client {
    reqwest::Client::builder().user_agent("torrent-service").build().unwrap_or_default()
}

fn version_json() -> Value {
    json!({ "built": env!("BUILD_TIME").parse::<u64>().unwrap_or(0), "sha": env!("BUILD_SHA"), "url": UPDATE_URL, "asset": UPDATE_ASSET })
}

/// GET /api/version — без входа: там только sha/время сборки (не секрет), а его опрашивает UI после
/// «Обновить», когда процесс уже перезапустился и сессии в памяти погасли
pub async fn version() -> Json<Value> {
    Json(version_json())
}

// Display у reqwest обрезает цепочку причин (dns error / connection reset / tls handshake eof) — идём по source()
pub fn why(e: &reqwest::Error) -> String {
    let mut s = e.to_string();
    for c in std::iter::successors(std::error::Error::source(e), |x| std::error::Error::source(*x)) {
        s.push_str(": ");
        s.push_str(&c.to_string());
    }
    s
}

async fn latest_release(app: &App) -> Result<Value, Response> {
    let res = app
        .client
        .get(format!("https://api.github.com/repos/{UPDATE_API_REPO}/releases/latest"))
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| (StatusCode::BAD_GATEWAY, format!("GitHub недоступен: {}", why(&e))).into_response())?;
    let st = res.status();
    if !st.is_success() {
        if st == StatusCode::NOT_FOUND {
            return Err((StatusCode::BAD_GATEWAY, "в репозитории нет релизов").into_response());
        }
        let t: String = res.text().await.unwrap_or_default().chars().take(300).collect();
        return Err((StatusCode::BAD_GATEWAY, format!("GitHub {st}: {t}")).into_response());
    }
    let body = res.bytes().await.map_err(|e| (StatusCode::BAD_GATEWAY, format!("GitHub: {e}")).into_response())?;
    Ok(serde_json::from_slice(&body).unwrap_or_default())
}

/// GET /api/update/check — есть ли релиз новее этой сборки
pub async fn update_check(user: CurrentUser, State(app): State<App>) -> Response {
    if let Some(r) = admin_only(&app, &user.0) {
        return r;
    }
    match latest_release(&app).await {
        Ok(j) => Json(json!({ "url": UPDATE_URL, "version": version_json(), "release": {
            "tag": j["tag_name"], "name": j["name"], "published_at": j["published_at"], "page": j["html_url"],
            "assets": j["assets"].as_array().map(|a| a.iter().map(|x| json!({ "name": x["name"], "size": x["size"], "url": x["browser_download_url"] })).collect::<Vec<_>>()).unwrap_or_default() } }))
        .into_response(),
        Err(r) => r,
    }
}

/// POST /api/update/apply — скачать бинарник последнего релиза, сверить sha256, подменить свой файл
/// и через полторы секунды выйти: рестарт-политика контейнера поднимет новую версию
pub async fn update_apply(user: CurrentUser, State(app): State<App>) -> Response {
    if let Some(r) = admin_only(&app, &user.0) {
        return r;
    }
    // релиз CI — только x86_64: на другой архитектуре кнопка поставила бы нерабочий бинарник
    if !cfg!(target_arch = "x86_64") {
        return (StatusCode::BAD_REQUEST, format!("самообновление только для x86_64, а здесь {} — обновите образ/бинарник вручную", std::env::consts::ARCH)).into_response();
    }
    let j = match latest_release(&app).await {
        Ok(j) => j,
        Err(r) => return r,
    };
    let asset = |name: &str| {
        j["assets"].as_array().and_then(|a| a.iter().find(|x| x["name"] == name)).map(|x| (x["browser_download_url"].as_str().unwrap_or("").to_string(), x["size"].as_u64().unwrap_or(0)))
    };
    let Some((bin_url, bin_size)) = asset(UPDATE_ASSET) else {
        return (StatusCode::BAD_GATEWAY, format!("в последнем релизе нет {UPDATE_ASSET}")).into_response();
    };
    let Some((sum_url, _)) = asset(&format!("{UPDATE_ASSET}.sha256")) else {
        return (StatusCode::BAD_GATEWAY, format!("в последнем релизе нет {UPDATE_ASSET}.sha256")).into_response();
    };
    let bad = |what: &str, e: String| (StatusCode::BAD_GATEWAY, format!("{what}: {e}")).into_response();
    let bin = match app.client.get(&bin_url).timeout(std::time::Duration::from_secs(600)).send().await {
        Ok(r) if r.status().is_success() => r.bytes().await.unwrap_or_default(),
        Ok(r) => return bad(&format!("файл {UPDATE_ASSET}"), format!("GitHub {}", r.status())),
        Err(e) => return bad(&format!("файл {UPDATE_ASSET}"), why(&e)),
    };
    if bin.len() as u64 != bin_size {
        return (StatusCode::BAD_GATEWAY, format!("файл {UPDATE_ASSET}: скачалось {} байт вместо {bin_size}", bin.len())).into_response();
    }
    let want = match app.client.get(&sum_url).timeout(std::time::Duration::from_secs(60)).send().await {
        Ok(r) if r.status().is_success() => r.text().await.unwrap_or_default(),
        _ => return (StatusCode::BAD_GATEWAY, "не получил sha256").into_response(),
    };
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, format!("путь к своему бинарнику: {e}")).into_response(),
    };
    if let Err(e) = install(&bin, &want, &exe) {
        return (StatusCode::INTERNAL_SERVER_ERROR, e).into_response();
    }
    tracing::info!("update: установлен релиз {} ({} байт) — перезапуск", j["tag_name"].as_str().unwrap_or("?"), bin_size);
    tokio::spawn(async {
        tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
        std::process::exit(0);
    });
    Json(json!({ "ok": true, "tag": j["tag_name"] })).into_response()
}

// пишет <бинарник>.new, проверяет sha256 (файл вида «<hex>  <имя>»), переименовывает поверх работающего файла
fn install(bin: &[u8], sha256_line: &str, exe: &std::path::Path) -> Result<(), String> {
    let sum: String = Sha256::digest(bin).iter().map(|b| format!("{b:02x}")).collect();
    let want = sha256_line.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if want != sum {
        return Err(format!("sha256 не совпал: ожидался {want}, получен {sum}"));
    }
    let tmp = exe.with_extension("new");
    std::fs::write(&tmp, bin).map_err(|e| format!("запись {}: {e}", tmp.display()))?;
    let mut p = std::fs::metadata(&tmp).map_err(|e| e.to_string())?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.set_mode(0o755);
    }
    std::fs::set_permissions(&tmp, p).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, exe).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("заменить {}: {e}", exe.display())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn install_replaces_binary_only_with_matching_sha256() {
        let dir = std::env::temp_dir().join(format!("ts_upd_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("bin");
        std::fs::write(&exe, b"old").unwrap();
        let bin = b"new binary";
        let sum: String = Sha256::digest(bin).iter().map(|b| format!("{b:02x}")).collect();
        assert!(install(bin, "deadbeef  x", &exe).is_err());
        assert_eq!(std::fs::read(&exe).unwrap(), b"old");
        install(bin, &format!("{sum}  bin"), &exe).unwrap();
        assert_eq!(std::fs::read(&exe).unwrap(), bin);
        assert!(!dir.join("bin.new").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
