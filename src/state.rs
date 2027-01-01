use crate::config::Config;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::Path;

pub const USER_RUNNING: &str = "running";
pub const USER_PAUSED: &str = "paused";

/// Лимиты раздачи (общая структура: глобально / на категорию / на торрент).
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, utoipa::ToSchema)]
pub struct ShareLimits {
    /// 0 = без лимита
    pub ratio: f64,
    /// минут сидирования после завершения (0 = без лимита)
    pub minutes: u64,
    /// минут без исходящего трафика (0 = без лимита)
    pub inactive_minutes: u64,
    /// "stop" — пауза, "remove" — удалить с файлами (для всех подписчиков)
    pub action: String,
}

impl Default for ShareLimits {
    fn default() -> Self {
        Self { ratio: 0.0, minutes: 0, inactive_minutes: 0, action: "stop".into() }
    }
}

impl ShareLimits {
    pub fn validate(&self) -> Result<(), String> {
        if !self.ratio.is_finite() || self.ratio < 0.0 {
            return Err("ratio must be a finite number >= 0".into());
        }
        if self.action != "stop" && self.action != "remove" {
            return Err("action must be stop|remove".into());
        }
        Ok(())
    }
}

/// Настройки сервиса (редактируются админом в UI; env-значения — дефолты).
#[derive(Serialize, Deserialize, Clone, Debug, utoipa::ToSchema)]
#[serde(default)]
pub struct Settings {
    /// байт/сек, 0 = без лимита
    pub dl_limit_bps: u64,
    pub up_limit_bps: u64,
    /// «черепаха»: альтернативные лимиты
    pub alt_dl_limit_bps: u64,
    pub alt_up_limit_bps: u64,
    pub alt_enabled: bool,
    /// лимиты раздачи по умолчанию
    pub share_limits: ShareLimits,
    /// эмуляция очереди: 0 = без лимита
    pub max_active_downloads: u32,
    pub max_active_uploads: u32,
    /// трекеры, добавляемые к каждому новому торренту
    pub add_trackers: Vec<String>,
    pub start_paused: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            dl_limit_bps: 0,
            up_limit_bps: 0,
            alt_dl_limit_bps: 10 * 1024 * 1024,
            alt_up_limit_bps: 10 * 1024 * 1024,
            alt_enabled: false,
            share_limits: ShareLimits::default(),
            max_active_downloads: 0,
            max_active_uploads: 0,
            add_trackers: Vec::new(),
            start_paused: false,
        }
    }
}

impl Settings {
    /// Активные в данный момент лимиты (обычные или «черепашьи»)
    pub fn active_limits(&self) -> (u64, u64) {
        if self.alt_enabled {
            (self.alt_dl_limit_bps, self.alt_up_limit_bps)
        } else {
            (self.dl_limit_bps, self.up_limit_bps)
        }
    }
}

/// Всё наше сохранённое состояние. librqbit сам восстанавливает торренты
/// (SessionPersistenceConfig::Json), здесь только то, чего он не знает:
/// владельцы (подписчики), категории, теги, лимиты, настройки, пользователи.
#[derive(Serialize, Deserialize, Default)]
pub struct Persisted {
    /// учётки: argon2-хеш + роль ("admin"|"user"). Для AD-юзеров hash = None.
    #[serde(default)]
    pub users: HashMap<String, UserRec>,
    /// HMAC-секрет, если не задан через SECRET env (сессии переживают рестарт)
    #[serde(default)]
    pub secret_hex: Option<String>,
    /// per-user категории
    #[serde(default)]
    pub categories: HashMap<String, Vec<String>>,
    /// per-user лимиты раздачи на категорию: user -> категория -> лимиты
    #[serde(default)]
    pub category_limits: HashMap<String, HashMap<String, ShareLimits>>,
    /// per-user теги
    #[serde(default)]
    pub tags: HashMap<String, Vec<String>>,
    /// hash -> запись о торренте
    #[serde(default)]
    pub torrents: HashMap<String, TorrentRec>,
    #[serde(default)]
    pub settings: Settings,
    /// env-дефолты применены (иначе каждый старт перезапишет то, что админ настроил в UI)
    #[serde(default)]
    pub settings_initialized: bool,
    /// суммарно скачано/отдано за всю жизнь сервиса
    #[serde(default)]
    pub alltime_dl: u64,
    #[serde(default)]
    pub alltime_ul: u64,
}

#[derive(Serialize, Clone)]
pub struct UserRec {
    /// argon2 PHC-хеш; None = доменный пользователь (пароль в АД)
    pub hash: Option<String>,
    pub role: String, // "admin" | "user"
}

// Старые state.json хранили users как {name: "hash"} — принимаем оба формата,
// чтобы не терять торренты при обновлении.
impl<'de> Deserialize<'de> for UserRec {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct New {
            hash: Option<String>,
            #[serde(default = "default_role")]
            role: String,
        }
        fn default_role() -> String {
            "user".into()
        }
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Any {
            New(New),
            OldHash(String),
        }
        Ok(match Any::deserialize(d)? {
            Any::New(n) => UserRec { hash: n.hash, role: n.role },
            Any::OldHash(h) => UserRec { hash: Some(h), role: "user".into() },
        })
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct TorrentRec {
    /// внутренний id librqbit (в API наружу не торчит)
    pub id: usize,
    pub category: Option<String>,
    /// владелец = первый подписчик; остальные подписчики были только при старом автодедупе
    pub subscribers: Vec<String>,
    /// расшарен всем: виден каждому пользователю (только смотрят), файлы лежат в общем shared/
    #[serde(default)]
    pub shared: bool,
    /// файлы лежат по старой раскладке (<downloads>/<категория>/…), а не в <downloads>/<владелец>/downloads/.
    /// Записи без поля (до перестройки) — старые; new() ставит false.
    #[serde(default = "legacy_layout")]
    pub legacy: bool,
    pub added_at: u64,
    pub completed_at: Option<u64>,
    /// per-user пауза: юзер -> "running"|"paused". Движок ставится на паузу,
    /// только когда паузу хотят ВСЕ подписчики.
    #[serde(default)]
    pub user_states: HashMap<String, String>,
    /// сработал лимит раздачи: причина ("ratio"|"time"|"inactive"). Снимается resume'ом.
    #[serde(default)]
    pub seeding_paused: Option<String>,
    /// per-user теги: юзер -> [теги]
    #[serde(default)]
    pub tags: HashMap<String, Vec<String>>,
    /// лимиты раздачи конкретно этого торрента (перекрывают категорию и глобальные)
    #[serde(default)]
    pub limits: Option<ShareLimits>,
    /// лимиты скорости байт/сек (0 = без лимита). Применяются при добавлении/перезапуске.
    #[serde(default)]
    pub dl_limit: u64,
    #[serde(default)]
    pub up_limit: u64,
    /// позиция в очереди: меньше = раньше (0 = по умолчанию, тогда по времени добавления)
    #[serde(default)]
    pub priority: u32,
    /// запущен принудительно: вне очереди (max_active_* не ставит его на паузу).
    /// Сбрасывается обычным стартом и стопом — последнее явное действие побеждает.
    #[serde(default)]
    pub forced: bool,
}
impl TorrentRec {
    pub fn new(id: usize, category: Option<String>, user: &str) -> Self {
        Self {
            id,
            category,
            subscribers: vec![user.to_string()],
            shared: false,
            legacy: false,
            added_at: now(),
            completed_at: None,
            user_states: HashMap::from([(user.to_string(), USER_RUNNING.to_string())]),
            seeding_paused: None,
            tags: HashMap::new(),
            limits: None,
            dl_limit: 0,
            up_limit: 0,
            priority: 0,
            forced: false,
        }
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// ponytail: нет fsync — write-to-temp + rename; потеря state.json при пропадании
/// питания = торренты останутся (их помнит librqbit), подписчики слетят. Ок для дома.
pub fn save(persist_dir: &Path, data: &Persisted) -> anyhow::Result<()> {
    let path = persist_dir.join("state.json");
    let tmp = persist_dir.join(".state.json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(data)?)?;
    fs::rename(&tmp, &path)?;
    Ok(())
}

pub fn load(persist_dir: &Path) -> Persisted {
    let path = persist_dir.join("state.json");
    fs::read(&path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

// --- чистые функции над Persisted (тестируются без движка) ---

/// Категории пользователя; ancestors создаются автоматически ("a/b" -> "a", "a/b").
/// Возвращает созданные (раньше не существовавшие) пути.
pub fn category_add(p: &mut Persisted, user: &str, name: &str) -> Vec<String> {
    let list = p.categories.entry(user.to_string()).or_default();
    let mut parts: Vec<&str> = Vec::new();
    let mut created = Vec::new();
    for part in name.split('/') {
        // ponytail: категория становится путём на диске — "..", "." и "\" наружу не пускаем
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
            continue;
        }
        parts.push(part);
        let path = parts.join("/");
        if !list.contains(&path) {
            list.push(path.clone());
            created.push(path);
        }
    }
    list.sort();
    created
}

/// Удалить категорию вместе с её подкатегориями; торренты в них отвязываются, лимиты стираются.
pub fn category_delete(p: &mut Persisted, user: &str, name: &str) -> bool {
    let inside = |c: &str| c == name || c.starts_with(&format!("{name}/"));
    let mut removed = false;
    if let Some(list) = p.categories.get_mut(user) {
        let before = list.len();
        list.retain(|c| !inside(c));
        removed = list.len() != before;
    }
    if let Some(m) = p.category_limits.get_mut(user) {
        m.retain(|c, _| !inside(c));
    }
    for rec in p.torrents.values_mut() {
        if rec.subscribers.contains(&user.to_string()) && rec.category.as_deref().is_some_and(inside) {
            rec.category = None;
        }
    }
    removed
}

/// Фильтр категории: сам X + все подкатегории X ("x" ловит "x/y")
pub fn category_matches(rec_category: Option<&str>, filter: &str) -> bool {
    match rec_category {
        Some(c) => c == filter || c.starts_with(&format!("{filter}/")),
        None => false,
    }
}

/// Лимиты раздачи на категорию (только если категория существует у пользователя)
pub fn category_set_limits(p: &mut Persisted, user: &str, name: &str, limits: ShareLimits) -> bool {
    if !p.categories.get(user).map(|l| l.iter().any(|c| c == name)).unwrap_or(false) {
        return false;
    }
    p.category_limits
        .entry(user.to_string())
        .or_default()
        .insert(name.to_string(), limits);
    true
}

// --- теги ---

pub fn valid_tag_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && !s.contains(',')
}

/// Создать тег. false = уже есть или неверное имя.
pub fn tag_add(p: &mut Persisted, user: &str, name: &str) -> bool {
    if !valid_tag_name(name) {
        return false;
    }
    let list = p.tags.entry(user.to_string()).or_default();
    if list.iter().any(|t| t == name) {
        return false;
    }
    list.push(name.to_string());
    list.sort();
    true
}

/// Удалить тег у пользователя (и из его торрентов). false = не было.
pub fn tag_delete(p: &mut Persisted, user: &str, name: &str) -> bool {
    let mut removed = false;
    if let Some(list) = p.tags.get_mut(user) {
        let before = list.len();
        list.retain(|t| t != name);
        removed = list.len() != before;
    }
    if removed {
        for rec in p.torrents.values_mut() {
            if let Some(t) = rec.tags.get_mut(user) {
                t.retain(|x| x != name);
            }
        }
    }
    removed
}

/// Теги торрента с точки зрения пользователя
pub fn torrent_tags(rec: &TorrentRec, user: &str) -> Vec<String> {
    rec.tags.get(user).cloned().unwrap_or_default()
}

/// Заменить теги торрента для пользователя; отсутствующие в реестре создаются.
pub fn set_torrent_tags(p: &mut Persisted, hash: &str, user: &str, tags: Vec<String>) -> bool {
    let Some(rec) = p.torrents.get_mut(hash) else { return false };
    if !rec.subscribers.iter().any(|s| s == user) {
        return false;
    }
    let mut tags: Vec<String> = tags
        .into_iter()
        .filter(|t| valid_tag_name(t))
        .collect();
    tags.sort();
    tags.dedup();
    let registry = p.tags.entry(user.to_string()).or_default();
    for t in &tags {
        if !registry.contains(t) {
            registry.push(t.clone());
        }
    }
    registry.sort();
    rec.tags.insert(user.to_string(), tags);
    true
}

// --- лимиты раздачи ---

/// Действующие лимиты торрента: свои > категории (владельца = первый подписчик) > глобальные.
pub fn effective_limits(p: &Persisted, rec: &TorrentRec) -> ShareLimits {
    rec.limits
        .clone()
        .or_else(|| {
            let owner = rec.subscribers.first()?;
            rec.category
                .as_ref()
                .and_then(|c| p.category_limits.get(owner).and_then(|m| m.get(c)))
                .cloned()
        })
        .unwrap_or_else(|| p.settings.share_limits.clone())
}

// --- очередь ---

/// Сместить приоритет торрентов на delta (насколько это возможно), как в qBittorrent.
pub fn priority_shift(p: &mut Persisted, hashes: &[String], delta: i32, top: bool, bottom: bool) {
    if top || bottom {
        let (min, max) = p
            .torrents
            .values()
            .map(|r| r.priority)
            .fold((u32::MAX, 0), |(a, b), x| (a.min(x), b.max(x)));
        for h in hashes {
            if let Some(r) = p.torrents.get_mut(h) {
                r.priority = if top { min.saturating_sub(1) } else { max + 1 };
            }
        }
        return;
    }
    for h in hashes {
        if let Some(r) = p.torrents.get_mut(h) {
            if delta < 0 {
                r.priority = r.priority.saturating_sub(delta.unsigned_abs());
            } else {
                r.priority = r.priority.saturating_add(delta as u32);
            }
        }
    }
}

// --- владелец и видимость ---

fn legacy_layout() -> bool {
    true
}

/// Виден ли торрент пользователю: свой, расшаренный или (админу) любой.
pub fn visible(rec: &TorrentRec, user: &str, is_admin: bool) -> bool {
    rec.shared || is_admin || rec.subscribers.iter().any(|s| s == user)
}

/// Владелец (первый подписчик).
pub fn owner(rec: &TorrentRec) -> &str {
    rec.subscribers.first().map(String::as_str).unwrap_or_default()
}

/// Регистрирует новый торрент за пользователем. Err = имя владельца: торрент с таким хешем уже есть
/// (librqbit держит один экземпляр на infohash — вторую копию не завести; пусть владелец расшарит).
pub fn subscribe(p: &mut Persisted, hash: &str, rec: TorrentRec) -> Result<(), String> {
    match p.torrents.get(hash) {
        Some(existing) => Err(owner(existing).to_string()),
        None => {
            p.torrents.insert(hash.to_string(), rec);
            Ok(())
        }
    }
}

/// Per-user пауза. true = движку нужно поставить паузу (паузу хотят все).
pub fn user_pause(p: &mut Persisted, hash: &str, user: &str) -> bool {
    if let Some(rec) = p.torrents.get_mut(hash) {
        rec.user_states.insert(user.to_string(), USER_PAUSED.to_string());
        rec.forced = false;
        desired_running(rec)
    } else {
        true
    }
}

/// Per-user resume. true = движку надо снять паузу (есть хоть один желающий).
/// force = запустить принудительно (вне очереди); обычный старт сбрасывает принудительность.
pub fn user_resume(p: &mut Persisted, hash: &str, user: &str, force: bool) -> bool {
    if let Some(rec) = p.torrents.get_mut(hash) {
        rec.user_states.insert(user.to_string(), USER_RUNNING.to_string());
        rec.seeding_paused = None; // ручной resume перекрывает сработавший лимит
        rec.forced = force;
        desired_running(rec)
    } else {
        true
    }
}

/// Общее желаемое состояние: работает, если ХОТ ОДИН подписчик хочет.
pub fn desired_running(rec: &TorrentRec) -> bool {
    rec.subscribers
        .iter()
        .any(|s| rec.user_states.get(s).map(|v| v == USER_RUNNING).unwrap_or(true))
}

/// Движок должен работать: подписчики хотят и лимит не сработал.
pub fn want_running(rec: &TorrentRec) -> bool {
    desired_running(rec) && rec.seeding_paused.is_none()
}

/// Отписка. true = ещё есть подписчики (торрент живёт).
pub fn unsubscribe(p: &mut Persisted, hash: &str, user: &str) -> bool {
    let empty = if let Some(rec) = p.torrents.get_mut(hash) {
        rec.subscribers.retain(|s| s != user);
        rec.user_states.remove(user);
        rec.tags.remove(user);
        rec.subscribers.is_empty()
    } else {
        return false;
    };
    if empty {
        p.torrents.remove(hash);
    }
    !empty
}

// --- управление пользователями (админка) ---

pub fn is_admin(p: &Persisted, user: &str) -> bool {
    p.users.get(user).map(|u| u.role == "admin").unwrap_or(false)
}

/// Создать/обновить пользователя. Пароль хешируется argon2.
pub fn user_add(p: &mut Persisted, user: &str, pass: &str, role: &str) -> Result<(), &'static str> {
    if !crate::auth::valid_username(user) {
        return Err("bad username");
    }
    if pass.len() < 4 {
        return Err("password too short (min 4)");
    }
    p.users.insert(user.to_string(), UserRec { hash: Some(hash_pass(pass)?), role: role.to_string() });
    Ok(())
}

fn hash_pass(pass: &str) -> Result<String, &'static str> {
    let salt = argon2::password_hash::SaltString::generate(&mut rand_core::OsRng);
    argon2::Argon2::default()
        .hash_password(pass.as_bytes(), &salt)
        .map_err(|_| "hash error")
        .map(|h| h.to_string())
}

pub fn user_set_password(p: &mut Persisted, user: &str, pass: &str) -> Result<(), &'static str> {
    if pass.len() < 4 {
        return Err("password too short (min 4)");
    }
    match p.users.get_mut(user) {
        Some(rec) => {
            rec.hash = Some(hash_pass(pass)?);
            Ok(())
        }
        None => Err("no such user"),
    }
}

/// Удалить пользователя: отписка от всех его торрентов (опустевшие удаляются
/// с файлами), его категории и теги стираются. Ошибки:
/// "self" — нельзя удалить себя, "last admin" — нельзя оставить систему без админа.
pub fn user_delete(p: &mut Persisted, actor: &str, user: &str) -> Result<Vec<usize>, &'static str> {
    if user == actor {
        return Err("self");
    }
    if is_admin(p, user) && p.users.values().filter(|u| u.role == "admin").count() <= 1 {
        return Err("last admin");
    }
    let mut orphaned: Vec<usize> = Vec::new();
    let hashes: Vec<String> = p
        .torrents
        .iter()
        .filter(|(_, r)| r.subscribers.iter().any(|s| s == user))
        .map(|(h, _)| h.clone())
        .collect();
    for h in hashes {
        // id берём ДО отписки — после неё записи может не остаться
        let id = p.torrents.get(&h).map(|r| r.id);
        if !unsubscribe(p, &h, user) {
            orphaned.extend(id);
        }
    }
    p.users.remove(user);
    p.categories.remove(user);
    p.category_limits.remove(user);
    p.tags.remove(user);
    Ok(orphaned)
}

/// Роль при входе: local — из записи; ad — admin если в списке ADMINS, иначе user.
pub fn role_on_login(p: &mut Persisted, user: &str, admins: &[String]) -> String {
    let is_admin = admins.iter().any(|a| a == user);
    match p.users.get_mut(user) {
        // локальный пользователь (пароль задан): роль управляется только из панели
        Some(rec) if rec.hash.is_some() => rec.role.clone(),
        // доменный: роль синхронизируется со списком ADMINS при каждом входе
        Some(rec) => {
            rec.role = if is_admin { "admin" } else { "user" }.into();
            rec.role.clone()
        }
        // первый вход доменного пользователя
        None => {
            let role = if is_admin { "admin" } else { "user" };
            p.users.insert(user.to_string(), UserRec { hash: None, role: role.into() });
            role.into()
        }
    }
}

pub fn init(config: &Config) -> anyhow::Result<Persisted> {
    fs::create_dir_all(&config.downloads_dir)?;
    fs::create_dir_all(&config.persist_dir)?;
    let mut p = load(&config.persist_dir);
    // старый автодедуп подписывал нескольких пользователей на один экземпляр: теперь это «расшарен»,
    // владелец — первый подписчик (идемпотентно, после первого старта подписчик всегда один)
    for rec in p.torrents.values_mut() {
        if rec.subscribers.len() > 1 {
            rec.shared = true;
            for extra in rec.subscribers.drain(1..) {
                rec.user_states.remove(&extra);
                rec.tags.remove(&extra);
            }
        }
    }
    // общий каталог расшаренных
    fs::create_dir_all(config.downloads_dir.join("shared"))?;
    // local-режим: сидируем из env ТОЛЬКО если пользователей ещё нет —
    // дальше правды в админке (env перезаписал бы созданных в UI).
    // Первый в LOCAL_USERS становится админом.
    if config.auth_mode == crate::config::AuthMode::Local && p.users.is_empty() {
        for (i, (user, pass)) in config.local_users.iter().enumerate() {
            let _ = user_add(&mut p, user, pass, if i == 0 { "admin" } else { "user" });
        }
    }
    // env-сид-лимиты — дефолт для настроек при первом старте; дальше правды в UI
    if !p.settings_initialized {
        p.settings.share_limits = ShareLimits {
            ratio: config.seed_ratio_limit,
            minutes: config.seed_time_minutes,
            inactive_minutes: 0,
            action: "stop".into(),
        };
        p.settings_initialized = true;
    }
    if p.secret_hex.is_none() {
        let mut buf = [0u8; 32];
        rand_core::OsRng.fill_bytes(&mut buf);
        p.secret_hex = Some(hex::encode(buf));
        save(&config.persist_dir, &p)?;
    }
    Ok(p)
}

use argon2::PasswordHasher;
use rand_core::RngCore;

#[cfg(test)]
mod tests {
    use super::*;

    fn p() -> Persisted {
        Persisted::default()
    }

    fn rec(id: usize, subs: &[&str]) -> TorrentRec {
        let mut r = TorrentRec::new(id, None, "x");
        r.subscribers = subs.iter().map(|s| s.to_string()).collect();
        r.user_states.clear();
        r
    }

    #[test]
    fn ad_role_syncs_with_admins_list() {
        let mut s = p();
        assert_eq!(role_on_login(&mut s, "ilnar", &["ilnar".into()]), "admin");
        assert_eq!(role_on_login(&mut s, "ilnar", &[]), "user");
        s.users.insert("admin".into(), UserRec { hash: Some("h".into()), role: "admin".into() });
        assert_eq!(role_on_login(&mut s, "admin", &[]), "admin");
    }

    #[test]
    fn category_add_rejects_traversal() {
        let mut s = p();
        category_add(&mut s, "u", "../../etc");
        assert_eq!(s.categories["u"], vec!["etc"]);
        category_add(&mut s, "u", "a/b/..\\x");
        assert_eq!(s.categories["u"], vec!["a", "a/b", "etc"]);
    }

    #[test]
    fn categories_nested_and_delete_detaches() {
        let mut s = p();
        category_add(&mut s, "u", "movies/action");
        assert_eq!(s.categories["u"], vec!["movies".to_string(), "movies/action".to_string()]);
        s.torrents.insert("h1".into(), TorrentRec::new(1, Some("movies/action".into()), "u"));
        assert!(category_set_limits(&mut s, "u", "movies/action", ShareLimits { ratio: 2.0, ..Default::default() }));
        assert!(!category_set_limits(&mut s, "u", "nope", ShareLimits::default()));
        assert!(category_delete(&mut s, "u", "movies/action"));
        assert_eq!(s.torrents["h1"].category, None);
        assert!(s.category_limits["u"].is_empty());
        assert!(!category_delete(&mut s, "u", "movies/action"));
        // удаление родителя убирает и подкатегории, торренты в них отвязываются
        category_add(&mut s, "u", "movies/action/sci");
        s.torrents.insert("h2".into(), TorrentRec::new(2, Some("movies/action/sci".into()), "u"));
        assert!(category_delete(&mut s, "u", "movies"));
        assert!(s.categories["u"].is_empty());
        assert_eq!(s.torrents["h2"].category, None);
    }

    #[test]
    fn category_filter_includes_subcategories() {
        assert!(category_matches(Some("movies/action/sci"), "movies"));
        assert!(category_matches(Some("movies"), "movies"));
        assert!(!category_matches(Some("movies2"), "movies"));
        assert!(!category_matches(None, "movies"));
    }

    #[test]
    fn tags_per_user_and_registry() {
        let mut s = p();
        assert!(tag_add(&mut s, "u", "hd"));
        assert!(!tag_add(&mut s, "u", "hd"));
        assert!(!tag_add(&mut s, "u", "a,b"));
        s.torrents.insert("h".into(), rec(1, &["u", "w"]));
        assert!(set_torrent_tags(&mut s, "h", "u", vec!["new".into(), "hd".into(), "hd".into()]));
        assert_eq!(torrent_tags(&s.torrents["h"], "u"), vec!["hd", "new"]);
        assert!(torrent_tags(&s.torrents["h"], "w").is_empty()); // чужие теги не видны
        assert_eq!(s.tags["u"], vec!["hd", "new"]); // отсутствующий создан в реестре
        assert!(set_torrent_tags(&mut s, "h", "u", vec![]));
        assert!(torrent_tags(&s.torrents["h"], "u").is_empty());
        set_torrent_tags(&mut s, "h", "u", vec!["hd".into()]);
        assert!(tag_delete(&mut s, "u", "hd"));
        assert!(torrent_tags(&s.torrents["h"], "u").is_empty()); // удалён и из торрента
    }

    #[test]
    fn limits_resolution_torrent_over_category_over_global() {
        let mut s = p();
        s.settings.share_limits.ratio = 1.0;
        category_add(&mut s, "u", "cat");
        category_set_limits(&mut s, "u", "cat", ShareLimits { ratio: 2.0, ..Default::default() });
        let mut r = TorrentRec::new(1, Some("cat".into()), "u");
        assert_eq!(effective_limits(&s, &r).ratio, 2.0);
        r.limits = Some(ShareLimits { ratio: 3.0, ..Default::default() });
        assert_eq!(effective_limits(&s, &r).ratio, 3.0);
        let r2 = TorrentRec::new(2, None, "u");
        assert_eq!(effective_limits(&s, &r2).ratio, 1.0);
        assert!(ShareLimits { ratio: -1.0, ..Default::default() }.validate().is_err());
        assert!(ShareLimits { action: "boom".into(), ..Default::default() }.validate().is_err());
    }

    #[test]
    fn queue_priority_shift() {
        let mut s = p();
        for (i, h) in ["a", "b", "c"].iter().enumerate() {
            s.torrents.insert(h.to_string(), rec(i, &["u"]));
        }
        priority_shift(&mut s, &["b".into()], 0, true, false);
        priority_shift(&mut s, &["a".into()], 0, false, true);
        let mut order: Vec<(u32, &str)> = s.torrents.iter().map(|(h, r)| (r.priority, h.as_str())).collect();
        order.sort();
        assert_eq!(order.iter().map(|(_, h)| *h).collect::<Vec<_>>(), vec!["b", "c", "a"]);
        priority_shift(&mut s, &["c".into()], 1, false, false);
        assert_eq!(s.torrents["c"].priority, 1);
    }

    #[test]
    fn one_owner_per_hash_share_visibility_unsubscribe() {
        let mut s = p();
        assert_eq!(subscribe(&mut s, "h", rec(1, &["a"])), Ok(()));
        // тот же infohash второй раз — не заводим, называем владельца
        assert_eq!(subscribe(&mut s, "h", rec(1, &["b"])), Err("a".to_string()));
        assert_eq!(s.torrents["h"].subscribers, vec!["a"]);
        // чужой не видит, расшаренный — видит (только смотрит), админу — любой
        assert!(!visible(&s.torrents["h"], "b", false));
        s.torrents.get_mut("h").unwrap().shared = true;
        assert!(visible(&s.torrents["h"], "b", false));
        s.torrents.get_mut("h").unwrap().shared = false;
        assert!(visible(&s.torrents["h"], "b", true));
        // владелец один: его удаление убирает торрент
        assert!(!unsubscribe(&mut s, "h", "a"));
        assert!(!s.torrents.contains_key("h"));
        // старая запись без полелей shared/legacy — «расшарен» выключен, раскладка старая
        let old: TorrentRec = serde_json::from_str(r#"{"id":1,"category":null,"subscribers":["a"],"added_at":0,"completed_at":null}"#).unwrap();
        assert!(old.legacy && !old.shared);
        assert!(!TorrentRec::new(1, None, "a").legacy);
    }

    #[test]
    fn owner_pause_is_engine_pause() {
        let mut s = p();
        subscribe(&mut s, "h", rec(1, &["a"])).unwrap();
        assert!(!user_pause(&mut s, "h", "a")); // владелец один — его пауза останавливает движок
        assert!(user_resume(&mut s, "h", "a", true));
        assert!(s.torrents["h"].forced); // принудительный старт
        assert!(!user_pause(&mut s, "h", "a")); // владелец один — его пауза останавливает движок
        assert!(!s.torrents["h"].forced); // стоп сбрасывает принудительность
        user_resume(&mut s, "h", "a", true);
        s.torrents.get_mut("h").unwrap().seeding_paused = Some("ratio".into());
        assert!(!want_running(&s.torrents["h"]));
        user_resume(&mut s, "h", "b", false);
        assert_eq!(s.torrents["h"].seeding_paused, None);
        assert!(!s.torrents["h"].forced); // обычный старт сбрасывает принудительность
        assert!(want_running(&s.torrents["h"]));
    }

    #[test]
    fn settings_limits_switch_with_turtle_mode() {
        let s = Settings { dl_limit_bps: 100, alt_dl_limit_bps: 10, alt_enabled: true, ..Default::default() };
        assert_eq!(s.active_limits().0, 10);
        let s = Settings { alt_enabled: false, ..s };
        assert_eq!(s.active_limits().0, 100);
        // старый state.json без settings — всё по умолчанию
        let old: Persisted = serde_json::from_str("{}").unwrap();
        assert_eq!(old.settings.alt_dl_limit_bps, 10 * 1024 * 1024);
    }
}
