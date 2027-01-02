//! 认证与票据管理：Argon2id 密码哈希、滑动内存会话、CSRF token、登录限速与一次性 WS 票据。

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use argon2::Argon2;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use rand_core::OsRng;

use crate::error::ApiError;
use crate::util::random_hex;

/// Session Cookie 名称。
pub const COOKIE_NAME: &str = "tinc_web_session";
/// 会话空闲滑动过期时长（8 小时）。
pub const SESSION_TTL: Duration = Duration::from_secs(8 * 60 * 60);
/// 内存最大并发会话数。
const MAX_SESSIONS: usize = 64;
/// 登录失败限速窗口内允许的最大次数。
const MAX_FAILURES: usize = 10;
/// 登录失败统计滑动窗口（5 分钟）。
const FAILURE_WINDOW: Duration = Duration::from_secs(5 * 60);

/// WebSocket 一次性票据有效期（60 秒）。
pub const TICKET_TTL: Duration = Duration::from_secs(60);
/// 内存中同时允许未核销的票据上限。
const MAX_TICKETS: usize = 256;

struct Session {
    csrf: String,
    expires: Instant,
}

/// 认证与会话状态机。
pub struct AuthState {
    password_hash: Option<String>,
    cookie_secure: bool,
    cookie_path: String,
    sessions: Mutex<HashMap<String, Session>>,
    failures: Mutex<VecDeque<Instant>>,
}

impl AuthState {
    /// 创建认证状态（`password_hash` 为 `None` 表示免密模式）。
    pub fn new(password_hash: Option<String>, cookie_secure: bool, base_path: &str) -> Self {
        let trimmed = base_path.trim_end_matches('/');
        let cookie_path = if trimmed.is_empty() {
            "/".to_owned()
        } else {
            format!("{trimmed}/")
        };
        Self {
            password_hash,
            cookie_secure,
            cookie_path,
            sessions: Mutex::new(HashMap::new()),
            failures: Mutex::new(VecDeque::new()),
        }
    }

    /// 是否处于免密模式。
    pub fn is_passwordless(&self) -> bool {
        self.password_hash.is_none()
    }

    /// 校验密码并签发会话，返回 `(session_id, csrf_token)`。
    ///
    /// # Errors
    ///
    /// 触发限速返回 429，密码错误返回 401。
    pub fn login(&self, password: &str) -> Result<(String, String), ApiError> {
        if self.is_passwordless() {
            return Ok(self.create_session());
        }
        self.check_rate_limit()?;
        let valid = self
            .password_hash
            .as_deref()
            .is_some_and(|hash| verify_password(hash, password));
        if !valid {
            self.record_failure();
            return Err(ApiError::new(
                axum::http::StatusCode::UNAUTHORIZED,
                "invalid_password",
                "密码错误",
            ));
        }
        self.clear_failures();
        Ok(self.create_session())
    }

    /// 校验会话 Cookie 是否有效，有效时刷新滑动过期时间并返回对应的 CSRF token。
    pub fn authenticate(&self, session_id: &str) -> Option<String> {
        let now = Instant::now();
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, s| s.expires > now);
        let sess = sessions.get_mut(session_id)?;
        sess.expires = now + SESSION_TTL;
        Some(sess.csrf.clone())
    }

    /// 注销指定会话。
    pub fn logout(&self, session_id: &str) {
        self.sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(session_id);
    }

    /// 构造下发 Session Cookie 的 `Set-Cookie` 头值。
    pub fn set_cookie_header(&self, session_id: &str) -> String {
        let secure = if self.cookie_secure { "; Secure" } else { "" };
        format!(
            "{COOKIE_NAME}={session_id}; HttpOnly; SameSite=Strict; Path={}{secure}",
            self.cookie_path
        )
    }

    /// 构造清除 Session Cookie 的 `Set-Cookie` 头值。
    pub fn clear_cookie_header(&self) -> String {
        let secure = if self.cookie_secure { "; Secure" } else { "" };
        format!(
            "{COOKIE_NAME}=; HttpOnly; SameSite=Strict; Max-Age=0; Path={}{secure}",
            self.cookie_path
        )
    }

    fn check_rate_limit(&self) -> Result<(), ApiError> {
        let now = Instant::now();
        let mut failures = self.failures.lock().unwrap_or_else(|e| e.into_inner());
        while failures
            .front()
            .is_some_and(|t| now.duration_since(*t) >= FAILURE_WINDOW)
        {
            failures.pop_front();
        }
        if failures.len() >= MAX_FAILURES {
            let oldest = failures.front().copied().unwrap_or(now);
            let wait = FAILURE_WINDOW
                .saturating_sub(now.duration_since(oldest))
                .as_secs()
                .max(1);
            return Err(ApiError::rate_limited(wait));
        }
        Ok(())
    }

    fn record_failure(&self) {
        self.failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push_back(Instant::now());
    }

    fn clear_failures(&self) {
        self.failures
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    fn create_session(&self) -> (String, String) {
        let id = random_hex(32);
        let csrf = random_hex(32);
        let now = Instant::now();
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, s| s.expires > now);
        if sessions.len() >= MAX_SESSIONS
            && let Some(oldest_key) = sessions
                .iter()
                .min_by_key(|(_, s)| s.expires)
                .map(|(k, _)| k.clone())
        {
            sessions.remove(&oldest_key);
        }
        sessions.insert(
            id.clone(),
            Session {
                csrf: csrf.clone(),
                expires: now + SESSION_TTL,
            },
        );
        (id, csrf)
    }
}

/// 一次性 WebSocket 连接票据存储（通过 `POST /api/ws-ticket` 签发，WS 升级时核销）。
#[derive(Default)]
pub struct TicketStore {
    tickets: Mutex<HashMap<String, Instant>>,
}

impl TicketStore {
    /// 签发一个新的 60 秒一次性票据。
    pub fn issue(&self) -> String {
        let now = Instant::now();
        let token = random_hex(24);
        let mut map = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, exp| *exp > now);
        if map.len() >= MAX_TICKETS
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, exp)| **exp)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
        map.insert(token.clone(), now + TICKET_TTL);
        token
    }

    /// 一次性核销票据（仅当存在且未过期时返回 `true`）。
    pub fn claim(&self, token: &str) -> bool {
        let now = Instant::now();
        let mut map = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, exp| *exp > now);
        map.remove(token).is_some_and(|exp| exp > now)
    }
}

/// 使用 Argon2id 生成 PHC 格式密码哈希。
///
/// # Errors
///
/// 哈希计算失败时返回错误说明。
pub fn hash_password(password: &str) -> Result<String, String> {
    if password.is_empty() {
        return Err("密码不能为空".to_owned());
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("生成密码哈希失败：{e}"))
}

/// 校验明文密码是否匹配 Argon2id PHC 哈希。
pub fn verify_password(phc: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(phc) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2_hash_verify_and_session_lifecycle() {
        let hash = hash_password("s3cret-pass").unwrap();
        assert!(verify_password(&hash, "s3cret-pass"));
        assert!(!verify_password(&hash, "wrong"));

        let auth = AuthState::new(Some(hash), false, "/tinc");
        assert!(auth.login("wrong").is_err());

        let (sid, csrf) = auth.login("s3cret-pass").unwrap();
        assert_eq!(auth.authenticate(&sid).as_deref(), Some(csrf.as_str()));
        assert!(auth.set_cookie_header(&sid).contains("Path=/tinc/"));

        auth.logout(&sid);
        assert!(auth.authenticate(&sid).is_none());
    }

    #[test]
    fn login_rate_limit_blocks_after_max_failures() {
        let hash = hash_password("good").unwrap();
        let auth = AuthState::new(Some(hash), false, "");
        for _ in 0..MAX_FAILURES {
            let err = auth.login("bad").unwrap_err();
            assert_eq!(err.status, axum::http::StatusCode::UNAUTHORIZED);
        }
        let limited = auth.login("good").unwrap_err();
        assert_eq!(limited.status, axum::http::StatusCode::TOO_MANY_REQUESTS);
        assert!(limited.retry_after.is_some());
    }

    #[test]
    fn ws_ticket_is_single_use() {
        let store = TicketStore::default();
        let t = store.issue();
        assert!(store.claim(&t));
        assert!(!store.claim(&t));
        assert!(!store.claim("nonexistent"));
    }
}
