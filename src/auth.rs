use crate::config::{AuthMode, Config};
use argon2::password_hash::PasswordVerifier;
use argon2::Argon2;
use axum::extract::State;
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use hmac::{Hmac, Mac};
use serde::Deserialize;
use sha2::Sha256;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::state::Persisted;

pub const COOKIE_NAME: &str = "SID";
const TTL_SECS: u64 = 7 * 24 * 3600;

/// Всё, что нужно для аутентификации: секрет кук, режим, параметры AD.
#[derive(Clone)]
pub struct AuthState {
    pub secret: Vec<u8>,
    pub mode: AuthMode,
    pub ad_url: String,
    pub ad_domain: String,
    pub sso_spn: Option<String>,
    /// SSO включено (SSO_ENABLED): только тогда предлагаем браузеру Negotiate
    pub sso_enabled: bool,
    /// AD-режим: доменные логины с правами админа (env ADMINS)
    pub admins: Vec<String>,
    /// AD-группа, члены которой — админы (ADMIN_GROUP, по умолчанию «Domain Admins»)
    pub admin_group: String,
    pub persist_dir: std::path::PathBuf,
}

/// Имя пользователя из куки. Вставляется middleware, хендлеры берут экстрактором.
#[derive(Clone)]
pub struct CurrentUser(pub String);

impl<S> axum::extract::FromRequestParts<S> for CurrentUser
where
    S: Send + Sync,
{
    type Rejection = StatusCode;
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        _state: &S,
    ) -> Result<Self, Self::Rejection> {
        parts
            .extensions
            .get::<CurrentUser>()
            .cloned()
            .ok_or(StatusCode::UNAUTHORIZED)
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Имя: буквы/цифры/._- , до 64 символов — иначе сломается разбор "user|expiry" в куке.
pub fn valid_username(user: &str) -> bool {
    !user.is_empty()
        && user.len() <= 64
        && user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        && user.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
}

pub fn make_token(secret: &[u8], user: &str) -> String {
    let expiry = now() + TTL_SECS;
    let payload = format!("{user}|{expiry}");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac key");
    mac.update(payload.as_bytes());
    let sig = hex::encode(mac.finalize().into_bytes());
    format!("{payload}.{sig}")
}

/// -> Some(user), если подпись валидна и не протухла
pub fn verify_token(secret: &[u8], cookie: &str) -> Option<String> {
    let (payload, sig) = cookie.rsplit_once('.')?;
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("hmac key");
    mac.update(payload.as_bytes());
    mac.verify_slice(&hex::decode(sig).ok()?).ok()?;
    let (user, expiry) = payload.split_once('|')?;
    if expiry.parse::<u64>().ok()? < now() {
        return None;
    }
    Some(user.to_string())
}

fn cookie_value(headers: &axum::http::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(header::COOKIE)?
        .to_str()
        .ok()?
        .split(';')
        .filter_map(|c| c.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.to_string())
}

/// middleware: Kerberos Negotiate (если сработал) -> кука; иначе кука SID; иначе 401.
pub async fn require_auth(
    State(auth): State<AuthState>,
    req: axum::http::Request<axum::body::Body>,
    next: Next,
) -> Response {
    // 1) SPNEGO: браузер, уже прошедший Negotiate на странице, шлёт тикет и на API-запросы
    if let Some(user) = negotiate_user(&auth, req.headers()) {
        let token = make_token(&auth.secret, &user);
        let cookie = format!(
            "{COOKIE_NAME}={token}; Max-Age={TTL_SECS}; Path=/; HttpOnly; SameSite=Lax"
        );
        let mut req = req;
        req.extensions_mut().insert(CurrentUser(user));
        let mut resp = next.run(req).await;
        if let Ok(v) = HeaderValue::from_str(&cookie) {
            resp.headers_mut().insert(header::SET_COOKIE, v);
        }
        return resp;
    }
    // 2) обычная кука
    let user = cookie_value(req.headers(), COOKIE_NAME).and_then(|v| verify_token(&auth.secret, &v));
    match user {
        Some(u) => {
            let mut req = req;
            req.extensions_mut().insert(CurrentUser(u));
            next.run(req).await
        }
        // Без Negotiate в ответе: браузер на доменной машине на такой 401 отвечает родным диалогом
        // «введите логин и пароль», который пройти нельзя (NTLM MIT krb5 не берёт). Handshake — только
        // на странице, см. index()
        None => StatusCode::UNAUTHORIZED.into_response(),
    }
}

/// Authorization: Negotiate <token> -> имя пользователя (если тикет проверен по keytab).
fn negotiate_user(auth: &AuthState, headers: &axum::http::HeaderMap) -> Option<String> {
    negotiate_token(headers).and_then(|t| crate::sso::accept(&t, auth.sso_spn.as_deref()))
}

/// Host — IP-адрес (без порта): Kerberos по IP невозможен, SPN для IP не бывает.
fn host_is_ip(h: &str) -> bool {
    h.rsplit_once(':').map_or(h, |(h, _)| h).parse::<std::net::IpAddr>().is_ok()
}

/// GET / — страница. Доменной машине без куки предлагаем Negotiate: браузер молча подставит тикет,
/// кука выставится, страница отдастся с 200. Если тикета нет (или WIA отменили), браузер покажет свой
/// диалог, а после Cancel отрисуется тело этого же 401 — приложение со своей формой входа.
/// По IP-адресу Kerberos невозможен — там диалог был бы всегда, поэтому не предлагаем.
pub async fn index(State(app): State<crate::api::App>, headers: axum::http::HeaderMap) -> Response {
    let auth = &app.auth;
    let body = tokio::fs::read("static/index.html").await.unwrap_or_default();
    let sso_user = negotiate_user(auth, &headers);
    let logged_in = sso_user.is_some()
        || cookie_value(&headers, COOKIE_NAME).and_then(|v| verify_token(&auth.secret, &v)).is_some();
    let ip_host = headers.get(header::HOST).and_then(|h| h.to_str().ok()).is_some_and(|h| host_is_ip(h));
    let challenge = !logged_in && auth.sso_enabled && cfg!(feature = "sso") && !ip_host;
    let mut resp = (
        if challenge { StatusCode::UNAUTHORIZED } else { StatusCode::OK },
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        body,
    )
        .into_response();
    if let Some(u) = sso_user {
        if let Ok(v) = HeaderValue::from_str(&auth_cookie(&make_token(&auth.secret, &u))) {
            resp.headers_mut().insert(header::SET_COOKIE, v);
        }
    }
    if challenge {
        resp.headers_mut().insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Negotiate"));
    }
    resp
}

fn negotiate_token(headers: &axum::http::HeaderMap) -> Option<String> {
    headers
        .get(header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Negotiate ")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[derive(Deserialize, utoipa::ToSchema)]
pub struct LoginReq {
    pub user: String,
    pub pass: String,
}

/// Общая проверка для /login и /api/v2/auth -> токен куки.
pub async fn login_check(
    auth: &AuthState,
    persist: &Mutex<Persisted>,
    user: &str,
    pass: &str,
) -> Result<String, StatusCode> {
    if !valid_username(user) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let (verified, group_admin) = match auth.mode {
        AuthMode::Ad => ldap_bind(&auth.ad_url, &auth.ad_domain, user, pass, &auth.admin_group)
            .await
            .map(|g| (true, g))
            .unwrap_or((false, false)),
        AuthMode::Local => {
            let rec = persist.lock().unwrap().users.get(user).cloned();
            (rec.and_then(|u| u.hash).map(|h| local_verify(&h, pass)).unwrap_or(false), false)
        }
    };
    if !verified {
        return Err(StatusCode::UNAUTHORIZED);
    }
    // фиксируем роль: для AD-юзеров админ — член ADMIN_GROUP («Domain Admins», как в hls_dl) или запись в ADMINS
    {
        let mut admins = auth.admins.clone();
        if group_admin && !admins.iter().any(|a| a == user) {
            admins.push(user.to_string());
        }
        let mut p = persist.lock().unwrap();
        crate::state::role_on_login(&mut p, user, &admins);
        crate::state::save(&auth.persist_dir, &p).ok();
    }
    Ok(make_token(&auth.secret, user))
}

fn auth_cookie(token: &str) -> String {
    format!(
        "{COOKIE_NAME}={token}; Max-Age={TTL_SECS}; Path=/; HttpOnly; SameSite=Lax"
    )
}

/// POST /login — работает в обоих режимах, источник проверяет по AUTH_MODE.
#[utoipa::path(post, path = "/login", request_body = LoginReq,
    responses((status = 200, description = "кука выставлена"), (status = 401)))]
pub async fn login(
    State(app): State<crate::api::App>,
    Json(req): Json<LoginReq>,
) -> Response {
    match login_check(&app.auth, &app.persist, &req.user, &req.pass).await {
        Ok(token) => {
            let mut resp = (StatusCode::OK, "Ok.").into_response();
            resp.headers_mut()
                .insert(header::SET_COOKIE, HeaderValue::from_str(&auth_cookie(&token)).unwrap());
            resp
        }
        Err(code) => code.into_response(),
    }
}

/// POST /logout
#[utoipa::path(post, path = "/logout", responses((status = 200)))]
pub async fn logout() -> Response {
    let cookie = format!("{COOKIE_NAME}=; Max-Age=0; Path=/; HttpOnly; SameSite=Lax");
    let mut resp = (StatusCode::OK, "Ok.").into_response();
    resp.headers_mut()
        .insert(header::SET_COOKIE, HeaderValue::from_str(&cookie).unwrap());
    resp
}

fn local_verify(phc_hash: &str, pass: &str) -> bool {
    argon2::PasswordHash::new(phc_hash)
        .map(|ph| Argon2::default().verify_password(pass.as_bytes(), &ph).is_ok())
        .unwrap_or(false)
}

/// LDAP bind-as-user против Samba AD: bind удался = пользователь настоящий.
/// «home.arpa» -> «DC=home,DC=arpa»
fn domain_base(domain: &str) -> String {
    domain.split('.').filter(|l| !l.is_empty()).map(|l| format!("DC={l}")).collect::<Vec<_>>().join(",")
}

/// член ли записи (её memberOf) группы: сравниваем первый RDN («CN=Domain Admins,CN=Users,…»), без учёта регистра
fn in_group(member_of: &[String], group: &str) -> bool {
    let cn = format!("cn={}", group.trim().to_ascii_lowercase());
    member_of.iter().any(|g| g.split(',').next().unwrap_or("").trim().to_ascii_lowercase() == cn)
}

/// Bind от лица пользователя. -> None (не пустило) | Some(член ли ADMIN_GROUP).
async fn ldap_bind(url: &str, domain: &str, user: &str, pass: &str, admin_group: &str) -> Option<bool> {
    use ldap3::{Scope, SearchEntry};
    let (conn, mut ldap) = match ldap3::LdapConnAsync::new(url).await {
        Ok(x) => x,
        Err(e) => {
            tracing::warn!("ldap connect {url}: {e}");
            return None;
        }
    };
    ldap3::drive!(conn);
    let bind = ldap
        .simple_bind(&format!("{user}@{domain}"), pass)
        .await
        .map(|r| r.success().is_ok())
        .unwrap_or(false);
    if !bind {
        let _ = ldap.unbind().await;
        return None;
    }
    // группы — из своей записи по sAMAccountName (имя уже проверено valid_username, инъекции в фильтре нет);
    // записи может не быть или memberOf пуст — это «не админ», а не сбой
    let member_of = ldap
        .search(&domain_base(domain), Scope::Subtree, &format!("(sAMAccountName={user})"), vec!["memberOf"])
        .await
        .ok()
        .and_then(|rs| rs.success().ok())
        .map(|(es, _)| es.into_iter().next().map(|e| SearchEntry::construct(e).attrs.remove("memberOf").unwrap_or_default()).unwrap_or_default())
        .unwrap_or_default();
    let _ = ldap.unbind().await;
    Some(in_group(&member_of, admin_group))
}

pub fn secret_from(cfg: &Config, p: &Persisted) -> Vec<u8> {
    cfg.secret
        .clone()
        .or_else(|| p.secret_hex.as_ref().and_then(|s| hex::decode(s).ok()))
        .unwrap_or_else(|| b"insecure-default-secret".to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn admin_group_membership() {
        let m = vec![
            "CN=Domain Users,CN=Users,DC=home,DC=arpa".to_string(),
            "cn=domain admins,CN=Users,DC=home,DC=arpa".to_string(),
        ];
        assert!(in_group(&m, "Domain Admins") && in_group(&m, " Domain Admins "));
        assert!(!in_group(&m[..1], "Domain Admins") && !in_group(&[], "Domain Admins") && !in_group(&m, ""));
        assert_eq!(domain_base("home.arpa"), "DC=home,DC=arpa");
    }

    #[test]
    fn ip_literal_host() {
        assert!(host_is_ip("192.168.1.37:8280") && host_is_ip("10.0.0.1"));
        assert!(!host_is_ip("torrent.home.arpa:8280") && !host_is_ip("[fd00::1]:8280"));
    }

    #[test]
    fn token_roundtrip_and_expiry() {
        let s = b"secret";
        let t = make_token(s, "ilnar");
        assert_eq!(verify_token(s, &t).as_deref(), Some("ilnar"));
        assert_eq!(verify_token(b"other", &t), None);
        assert_eq!(verify_token(s, &format!("{t}x")), None);
        let old = format!("ilnar|0.{}", {
            let mut mac = Hmac::<Sha256>::new_from_slice(s).unwrap();
            mac.update(b"ilnar|0");
            hex::encode(mac.finalize().into_bytes())
        });
        assert_eq!(verify_token(s, &old), None);
    }

    #[test]
    fn usernames() {
        assert!(valid_username("ilnar"));
        assert!(valid_username("a-b_c2"));
        assert!(!valid_username("a|b"));
        assert!(!valid_username(""));
        assert!(!valid_username("u".repeat(65).as_str()));
        assert!(!valid_username(".dot"));
    }
}
