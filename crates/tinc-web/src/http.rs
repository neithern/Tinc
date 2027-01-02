//! HTTP 路由、认证与 CSRF 提取器、Origin 校验、`base_path` 前缀重写与内嵌前端静态资产。

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, Query, Request, State};
use axum::http::header::{self, HeaderMap, HeaderValue};
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Router};
use winc_json::{Json, JsonWriter};

use crate::auth::{AuthState, COOKIE_NAME, TicketStore};
use crate::backend::Backend;
use crate::config::{Config, DesktopDefaults};
use crate::error::ApiError;
use crate::util::{constant_time_eq, json_bool, json_str};

const INDEX_HTML: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dist/index.html"));
const APP_JS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dist/app.js"));
const APP_CSS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/dist/app.css"));

const CSP: &str = "default-src 'self'; connect-src 'self' ws: wss:; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; font-src 'self' data:; frame-ancestors 'none'; base-uri 'none'";
const MAX_JSON_BODY: usize = 512 * 1024;

/// 网关全局共享状态。
pub struct AppState {
    /// 启动配置。
    pub config: Config,
    /// 认证与会话状态机。
    pub auth: AuthState,
    /// 一次性 WS 连接票据表。
    pub tickets: TicketStore,
    /// 统一后端（桌面伴生 `bridge` 或 Headless 保活 `daemon`）。
    pub backend: Backend,
    /// 面向用户展示的实际访问 URL 列表（监听 `0.0.0.0`/`[::]` 时已解析为实际 IP）。
    pub access_urls: Vec<String>,
    /// 与桌面端对齐的默认主题与终端选项（含同机桌面 `config.json` 继承）。
    pub defaults: DesktopDefaults,
}

/// 已通过认证与 CSRF 校验的请求提取器。
pub struct Authed {
    /// 有效会话 ID（免密模式为 `None`）。
    pub session_id: Option<String>,
}

impl FromRequestParts<Arc<AppState>> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AppState>,
    ) -> Result<Self, Self::Rejection> {
        if is_mutating(&parts.method) {
            check_same_origin_headers(&state.config, &parts.headers)?;
        }
        if state.auth.is_passwordless() {
            return Ok(Self { session_id: None });
        }
        let Some(sid) = extract_session_cookie(&parts.headers) else {
            return Err(ApiError::unauthenticated());
        };
        let Some(csrf) = state.auth.authenticate(&sid) else {
            return Err(ApiError::unauthenticated());
        };
        let stripped = strip_base_path(parts.uri.path(), &state.config.base_path)
            .unwrap_or(parts.uri.path());
        if is_mutating(&parts.method) && stripped != "/api/logout" {
            let Some(token) = parts
                .headers
                .get("x-csrf-token")
                .and_then(|v| v.to_str().ok())
            else {
                return Err(ApiError::forbidden("缺少 CSRF token"));
            };
            if !constant_time_eq(token.as_bytes(), csrf.as_bytes()) {
                return Err(ApiError::forbidden("CSRF token 无效"));
            }
        }
        Ok(Self {
            session_id: Some(sid),
        })
    }
}

/// 校验浏览器跨站防御头（`Origin` 与 `Sec-Fetch-Site`）：
/// 即便处于回环免密模式，也彻底拦截公网恶意网页通过 `no-cors` / 简单请求触发跨站 RCE。
fn check_same_origin_headers(config: &Config, headers: &HeaderMap) -> Result<(), ApiError> {
    if let Some(site) = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        && !site.is_empty()
        && !site.eq_ignore_ascii_case("same-origin")
        && !site.eq_ignore_ascii_case("none")
    {
        return Err(ApiError::forbidden("拒绝跨站请求（Sec-Fetch-Site）"));
    }
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
        if !origin_allowed(config, origin, host) {
            return Err(ApiError::forbidden("Origin 校验失败"));
        }
    } else if config.public_origin.is_some() {
        return Err(ApiError::forbidden("缺少 Origin 请求头"));
    }
    Ok(())
}

fn is_mutating(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

fn strip_base_path<'a>(path: &'a str, base: &str) -> Option<&'a str> {
    if base.is_empty() {
        return Some(path);
    }
    if path == base {
        return Some("/");
    }
    path.strip_prefix(base).filter(|rest| rest.starts_with('/'))
}

fn extract_session_cookie(headers: &HeaderMap) -> Option<String> {
    for val in headers.get_all(header::COOKIE) {
        let Ok(raw) = val.to_str() else {
            continue;
        };
        for pair in raw.split(';') {
            if let Some((k, v)) = pair.trim().split_once('=')
                && k.trim() == COOKIE_NAME
                && !v.trim().is_empty()
            {
                return Some(v.trim().to_owned());
            }
        }
    }
    None
}

/// 校验 WebSocket 握手来源（Origin）、Session Cookie 与一次性票据。
///
/// # Errors
///
/// Origin 不匹配、未登录或票据无效时返回 401/403。
pub fn check_ws_auth(
    state: &AppState,
    headers: &HeaderMap,
    ticket: Option<&str>,
) -> Result<(), ApiError> {
    check_same_origin_headers(&state.config, headers)?;

    if !state.auth.is_passwordless() {
        let sid = extract_session_cookie(headers).ok_or_else(ApiError::unauthenticated)?;
        if state.auth.authenticate(&sid).is_none() {
            return Err(ApiError::unauthenticated());
        }
    }

    let token = ticket.ok_or_else(|| ApiError::forbidden("缺少 WebSocket 一次性票据"))?;
    if !state.tickets.claim(token) {
        return Err(ApiError::forbidden("WebSocket 票据无效或已过期"));
    }
    Ok(())
}

/// 校验请求 `Origin` 是否与配置 `public_origin` 或当前 `Host` 同源。
pub fn origin_allowed(config: &Config, origin: &str, host: Option<&str>) -> bool {
    let origin = origin.trim().trim_end_matches('/');
    if let Some(expected) = &config.public_origin {
        return origin.eq_ignore_ascii_case(expected.trim().trim_end_matches('/'));
    }
    let Some(host) = host.map(str::trim).filter(|h| !h.is_empty()) else {
        return false;
    };
    let origin_host = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"));
    origin_host.is_some_and(|h| h.eq_ignore_ascii_case(host))
}

/// 构造完整 HTTP / WebSocket 路由器（支持可选 `base_path` 前缀）。
pub fn router(state: Arc<AppState>) -> Router {
    let base = state.config.base_path.clone();
    let p = |suffix: &str| -> String {
        if base.is_empty() {
            suffix.to_owned()
        } else {
            format!("{base}{suffix}")
        }
    };

    let mut r = Router::new()
        .route(&p("/api/me"), get(api_me))
        .route(&p("/api/themes"), get(api_themes))
        .route(&p("/api/theme"), post(api_apply_theme))
        .route(&p("/api/login"), post(api_login))
        .route(&p("/api/logout"), post(api_logout))
        .route(&p("/api/ws-ticket"), post(api_ws_ticket))
        .route(&p("/api/panes"), get(api_list_panes).post(api_new_pane))
        .route(&p("/api/panes/{id}/capture"), get(api_capture_pane))
        .route(&p("/api/panes/{id}/blocks"), get(api_pane_blocks))
        .route(&p("/api/panes/{id}/send"), post(api_send_pane))
        .route(&p("/api/panes/{id}/approve"), post(api_approve_pane))
        .route(&p("/api/panes/{id}/lock"), post(api_lock_pane))
        .route(&p("/api/panes/{id}/restart"), post(api_restart_pane))
        .route(&p("/api/panes/{id}/split"), post(api_split_pane))
        .route(&p("/api/panes/{id}/focus"), post(api_focus_pane))
        .route(&p("/api/panes/{id}/clear"), post(api_clear_pane))
        .route(&p("/api/panes/{id}/rename"), post(api_rename_pane))
        .route(&p("/api/panes/{id}/tag"), post(api_tag_pane))
        .route(&p("/api/panes/{id}"), delete(api_close_pane))
        .route(&p("/ws/events"), get(crate::ws::events_ws))
        .route(&p("/ws/pane/{id}"), get(crate::ws::pane_ws))
        .route(&p("/app.js"), get(serve_app_js))
        .route(&p("/app.css"), get(serve_app_css))
        .route(&p("/"), get(serve_index));

    if !base.is_empty() {
        let redirect_target = format!("{base}/");
        r = r.route(
            &base,
            get(move |req: Request| {
                let target = redirect_target.clone();
                async move {
                    let loc = match req.uri().query() {
                        Some(q) if !q.is_empty() => format!("{target}?{q}"),
                        _ => target,
                    };
                    let mut resp = StatusCode::PERMANENT_REDIRECT.into_response();
                    if let Ok(val) = HeaderValue::from_str(&loc) {
                        resp.headers_mut().insert(header::LOCATION, val);
                    }
                    resp
                }
            }),
        );
    }

    r.layer(DefaultBodyLimit::max(MAX_JSON_BODY))
        .layer(middleware::from_fn(security_headers))
        .with_state(state)
}

async fn security_headers(req: Request, next: Next) -> Response {
    let mut resp = next.run(req).await;
    let headers = resp.headers_mut();
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    resp
}

fn json_ok_response(raw_json: String) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
        raw_json,
    )
        .into_response()
}

fn parse_body_json(body: &str) -> Result<Json, ApiError> {
    Json::parse(body).ok_or_else(|| ApiError::bad_request("请求体不是有效的 JSON"))
}

fn parse_optional_body_json(body: &str) -> Result<Json, ApiError> {
    if body.trim().is_empty() {
        Ok(Json::Object(std::collections::BTreeMap::new()))
    } else {
        parse_body_json(body)
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| ApiError::internal(format!("后台任务执行失败：{e}")))?
}

async fn serve_index(State(state): State<Arc<AppState>>) -> Response {
    let html = String::from_utf8_lossy(INDEX_HTML);
    let base = &state.config.base_path;
    let meta = format!(r#"<meta name="tinc-base-path" content="{base}" />"#);
    let rewritten = if base.is_empty() {
        html.replacen("</head>", &format!("{meta}</head>"), 1)
    } else {
        html.replace(r#"src="/app.js""#, &format!(r#"src="{base}/app.js""#))
            .replace(r#"href="/app.css""#, &format!(r#"href="{base}/app.css""#))
            .replacen("</head>", &format!("{meta}</head>"), 1)
    };
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/html; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        rewritten,
    )
        .into_response()
}

async fn serve_app_js() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "application/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        Body::from(APP_JS),
    )
        .into_response()
}

async fn serve_app_css() -> Response {
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        Body::from(APP_CSS),
    )
        .into_response()
}

async fn api_me(State(state): State<Arc<AppState>>, headers: HeaderMap) -> Response {
    let passwordless = state.auth.is_passwordless();
    let csrf = if passwordless {
        None
    } else {
        extract_session_cookie(&headers).and_then(|sid| state.auth.authenticate(&sid))
    };
    let authenticated = passwordless || csrf.is_some();
    let mut w = JsonWriter::with_capacity(256);
    w.object(|w| {
        w.field_bool("ok", true);
        w.field_bool("authenticated", authenticated);
        w.field_str("auth", if passwordless { "none" } else { "password" });
        w.field_opt_str("csrf", csrf.as_deref());
        w.field_str("mode", state.config.mode.as_str());
        w.field_str("version", winc_version::VERSION);
        w.field_str("base_path", &state.config.base_path);
        w.field_bool("desktop_connected", state.backend.is_connected());
        if authenticated {
            w.field_opt_str(
                "access_url",
                state.access_urls.first().map(String::as_str),
            );
            w.field_array("access_urls", |w| {
                for url in &state.access_urls {
                    w.val_str(url);
                }
            });
            w.field_object("defaults", |w| state.defaults.write_json_fields(w));
        }
    });
    json_ok_response(w.into_string())
}

async fn api_themes() -> Response {
    json_ok_response(tinc_support::theme_tokens::themes_catalog_json())
}

async fn api_apply_theme(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    body: String,
) -> Result<Response, ApiError> {
    let json = parse_body_json(&body)?;
    if let Some(id) = json_str(&json, "id") {
        state.backend.apply_theme(id);
    }
    Ok(json_ok_response(r#"{"ok":true}"#.to_owned()))
}

async fn api_login(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: String,
) -> Result<Response, ApiError> {
    check_same_origin_headers(&state.config, &headers)?;
    let json = parse_body_json(&body)?;
    let password = json_str(&json, "password").unwrap_or("");
    let (sid, csrf) = state.auth.login(password)?;
    let mut w = JsonWriter::with_capacity(128);
    w.object(|w| {
        w.field_bool("ok", true);
        w.field_str("csrf", &csrf);
    });
    let mut resp = json_ok_response(w.into_string());
    if let Ok(cookie) = HeaderValue::from_str(&state.auth.set_cookie_header(&sid)) {
        resp.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    Ok(resp)
}

async fn api_logout(State(state): State<Arc<AppState>>, authed: Authed) -> Response {
    if let Some(sid) = authed.session_id {
        state.auth.logout(&sid);
    }
    let mut resp = json_ok_response(r#"{"ok":true}"#.to_owned());
    if let Ok(cookie) = HeaderValue::from_str(&state.auth.clear_cookie_header()) {
        resp.headers_mut().insert(header::SET_COOKIE, cookie);
    }
    resp
}

async fn api_ws_ticket(State(state): State<Arc<AppState>>, _authed: Authed) -> Response {
    let ticket = state.tickets.issue();
    let mut w = JsonWriter::with_capacity(96);
    w.object(|w| {
        w.field_bool("ok", true);
        w.field_str("ticket", &ticket);
        w.field_display("ttl", crate::auth::TICKET_TTL.as_secs());
    });
    json_ok_response(w.into_string())
}

async fn api_list_panes(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
) -> Result<Response, ApiError> {
    let backend = state.backend.clone();
    let raw = blocking(move || backend.list_panes()).await?;
    Ok(json_ok_response(raw))
}

async fn api_new_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    body: String,
) -> Result<Response, ApiError> {
    let json = parse_optional_body_json(&body)?;
    let cwd = json_str(&json, "cwd").map(str::to_owned);
    let cmd = json_str(&json, "cmd").map(str::to_owned);
    let tag = json_str(&json, "tag").map(str::to_owned);
    let backend = state.backend.clone();
    let raw =
        blocking(move || backend.new_pane(cwd.as_deref(), cmd.as_deref(), tag.as_deref())).await?;
    Ok(json_ok_response(raw))
}

async fn api_capture_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
    Query(params): Query<Vec<(String, String)>>,
) -> Result<Response, ApiError> {
    let lines = params
        .iter()
        .find(|(k, _)| k == "lines")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(400);
    let ansi = params
        .iter()
        .find(|(k, _)| k == "ansi")
        .is_none_or(|(_, v)| v != "0" && v != "false");
    let last_command = params
        .iter()
        .find(|(k, _)| k == "last_command")
        .is_some_and(|(_, v)| v == "1" || v == "true");
    let backend = state.backend.clone();
    let raw = blocking(move || backend.capture_pane(pane_id, lines, ansi, last_command)).await?;
    Ok(json_ok_response(raw))
}

async fn api_pane_blocks(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
) -> Result<Response, ApiError> {
    let backend = state.backend.clone();
    let raw = blocking(move || backend.list_blocks(pane_id)).await?;
    Ok(json_ok_response(raw))
}

async fn api_send_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
    body: String,
) -> Result<Response, ApiError> {
    let json = parse_body_json(&body)?;
    let text = json_str(&json, "text").unwrap_or("").to_owned();
    let paste = json_bool(&json, "paste").unwrap_or(false);
    let enter = json_bool(&json, "enter").unwrap_or(false);
    let backend = state.backend.clone();
    let raw = blocking(move || backend.send_input(pane_id, &text, paste, enter)).await?;
    Ok(json_ok_response(raw))
}

async fn api_approve_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
    body: String,
) -> Result<Response, ApiError> {
    let json = parse_optional_body_json(&body)?;
    let reply = json_str(&json, "text").map(str::to_owned);
    let backend = state.backend.clone();
    let raw = blocking(move || backend.approve_pane(pane_id, reply.as_deref())).await?;
    Ok(json_ok_response(raw))
}

async fn api_lock_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
    body: String,
) -> Result<Response, ApiError> {
    let json = parse_optional_body_json(&body)?;
    let explicit = json_bool(&json, "locked");
    let backend = state.backend.clone();
    let raw = blocking(move || backend.toggle_lock(pane_id, explicit)).await?;
    Ok(json_ok_response(raw))
}

async fn api_restart_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
) -> Result<Response, ApiError> {
    let backend = state.backend.clone();
    let raw = blocking(move || backend.restart_pane(pane_id)).await?;
    Ok(json_ok_response(raw))
}

async fn api_split_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
    body: String,
) -> Result<Response, ApiError> {
    let json = parse_optional_body_json(&body)?;
    let direction = json_str(&json, "direction").unwrap_or("h").to_owned();
    let cwd = json_str(&json, "cwd").map(str::to_owned);
    let cmd = json_str(&json, "cmd").map(str::to_owned);
    let tag = json_str(&json, "tag").map(str::to_owned);
    let backend = state.backend.clone();
    let raw = blocking(move || {
        backend.split_pane(
            pane_id,
            &direction,
            cwd.as_deref(),
            cmd.as_deref(),
            tag.as_deref(),
        )
    })
    .await?;
    Ok(json_ok_response(raw))
}

async fn api_focus_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
) -> Result<Response, ApiError> {
    let backend = state.backend.clone();
    let raw = blocking(move || backend.pane_simple_op("focus", pane_id)).await?;
    Ok(json_ok_response(raw))
}

async fn api_clear_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
) -> Result<Response, ApiError> {
    let backend = state.backend.clone();
    let raw = blocking(move || backend.pane_simple_op("clear", pane_id)).await?;
    Ok(json_ok_response(raw))
}

async fn api_close_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
) -> Result<Response, ApiError> {
    let backend = state.backend.clone();
    let raw = blocking(move || backend.pane_simple_op("close", pane_id)).await?;
    Ok(json_ok_response(raw))
}

async fn api_rename_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
    body: String,
) -> Result<Response, ApiError> {
    let json = parse_body_json(&body)?;
    let name = json_str(&json, "name").unwrap_or("").to_owned();
    let backend = state.backend.clone();
    let raw = blocking(move || backend.rename_pane(pane_id, &name)).await?;
    Ok(json_ok_response(raw))
}

async fn api_tag_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
    body: String,
) -> Result<Response, ApiError> {
    let json = parse_body_json(&body)?;
    let tag = json_str(&json, "tag").unwrap_or("").to_owned();
    let backend = state.backend.clone();
    let raw = blocking(move || backend.tag_pane(pane_id, &tag)).await?;
    Ok(json_ok_response(raw))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::hash_password;
    use axum::body::to_bytes;
    use tower::ServiceExt;

    fn test_state(password: Option<&str>, base_path: &str) -> Arc<AppState> {
        let hash = password.map(|p| hash_password(p).unwrap());
        let cfg = Config {
            base_path: base_path.to_owned(),
            password_hash: hash.clone(),
            ..Config::default()
        };
        let access_urls = crate::config::resolve_access_urls(
            &cfg.listen,
            None,
            &cfg.base_path,
            cfg.public_origin.as_deref(),
        );
        Arc::new(AppState {
            auth: AuthState::new(hash, false, base_path),
            tickets: TicketStore::default(),
            backend: Backend::Bridge(crate::bridge::DesktopBridge::new(None)),
            access_urls,
            defaults: DesktopDefaults::default(),
            config: cfg,
        })
    }

    #[tokio::test]
    async fn themes_endpoint_returns_eight_curated_themes() {
        let app = router(test_state(None, ""));
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/themes")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = String::from_utf8(to_bytes(resp.into_body(), 256 * 1024).await.unwrap().to_vec())
            .unwrap();
        assert!(body.contains("winc-night"));
        assert!(body.contains("veil-umber"));
        assert!(body.contains("winc-paper"));
        assert!(body.contains("Claude Code"));
    }

    #[tokio::test]
    async fn passwordless_mutations_reject_cross_site_origin_and_fetch_site() {
        let app = router(test_state(None, ""));

        // 恶意网页带跨站 Origin 的 POST 写请求必须被 403 拒绝
        let cross_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/ws-ticket")
                    .header(header::HOST, "127.0.0.1:7501")
                    .header(header::ORIGIN, "https://evil.example")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cross_origin.status(), StatusCode::FORBIDDEN);

        // Sec-Fetch-Site: cross-site 同样必须被 403 拒绝
        let cross_site = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/ws-ticket")
                    .header("sec-fetch-site", "cross-site")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(cross_site.status(), StatusCode::FORBIDDEN);

        // 同源请求放行
        let same_origin = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/ws-ticket")
                    .header(header::HOST, "127.0.0.1:7501")
                    .header(header::ORIGIN, "http://127.0.0.1:7501")
                    .header("sec-fetch-site", "same-origin")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(same_origin.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn passwordless_me_and_base_path_redirect() {
        let app = router(test_state(None, "/tinc"));

        // 无末尾斜杠应 308 跳转并保留 query
        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/tinc?pane=3")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::PERMANENT_REDIRECT);
        assert_eq!(
            resp.headers().get(header::LOCATION).unwrap(),
            "/tinc/?pane=3"
        );

        // index.html 自动重写资源路径并注入 base_path meta
        let resp = app
            .clone()
            .oneshot(Request::builder().uri("/tinc/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let html = String::from_utf8(
            to_bytes(resp.into_body(), 1024 * 1024)
                .await
                .unwrap()
                .to_vec(),
        )
        .unwrap();
        assert!(html.contains(r#"content="/tinc""#));
        assert!(html.contains(r#"/tinc/app.js"#));

        // /api/me 返回免密与模式
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/tinc/api/me")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = String::from_utf8(to_bytes(resp.into_body(), 64 * 1024).await.unwrap().to_vec())
            .unwrap();
        assert!(body.contains(r#""authenticated":true"#));
        assert!(body.contains(r#""mode":"bridge""#));
    }

    #[tokio::test]
    async fn password_mode_enforces_cookie_and_csrf_on_mutations() {
        let app = router(test_state(Some("topsecret"), ""));

        // 未登录访问受保护接口被拒绝
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/ws-ticket")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // 登录获取 Cookie 与 CSRF
        let login = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/login")
                    .body(Body::from(r#"{"password":"topsecret"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(login.status(), StatusCode::OK);
        let cookie = login
            .headers()
            .get(header::SET_COOKIE)
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned();
        let login_body =
            String::from_utf8(to_bytes(login.into_body(), 64 * 1024).await.unwrap().to_vec())
                .unwrap();
        let csrf = Json::parse(&login_body)
            .and_then(|j| json_str(&j, "csrf").map(str::to_owned))
            .unwrap();

        // 缺少 CSRF token 的写请求被 403 拒绝
        let no_csrf = app
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/ws-ticket")
                    .header(header::COOKIE, &cookie)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(no_csrf.status(), StatusCode::FORBIDDEN);

        // 携带正确 Cookie + CSRF 签发一次性票据成功
        let ok = app
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/api/ws-ticket")
                    .header(header::COOKIE, &cookie)
                    .header("x-csrf-token", &csrf)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(ok.status(), StatusCode::OK);
        let ticket_body =
            String::from_utf8(to_bytes(ok.into_body(), 64 * 1024).await.unwrap().to_vec())
                .unwrap();
        assert!(ticket_body.contains(r#""ticket":"#));
    }

    #[test]
    fn origin_validation_matches_host_or_public_origin() {
        let mut cfg = Config::default();
        assert!(origin_allowed(
            &cfg,
            "http://127.0.0.1:7501",
            Some("127.0.0.1:7501")
        ));
        assert!(!origin_allowed(
            &cfg,
            "https://evil.example",
            Some("127.0.0.1:7501")
        ));

        cfg.public_origin = Some("https://tinc.example.com".to_owned());
        assert!(origin_allowed(
            &cfg,
            "https://tinc.example.com",
            Some("127.0.0.1:7501")
        ));
        assert!(!origin_allowed(
            &cfg,
            "http://127.0.0.1:7501",
            Some("127.0.0.1:7501")
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn e2e_loopback_ws_and_mock_desktop_ipc_bridge() {
        use futures_util::{SinkExt, StreamExt};
        use std::io::{BufRead, BufReader, Write};
        use std::os::unix::net::UnixListener;
        use std::sync::Mutex;
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        use tokio_tungstenite::tungstenite::Message as WsMsg;

        let sock_path = std::env::temp_dir().join(format!(
            "tinc-web-e2e-{}-{}.sock",
            std::process::id(),
            crate::util::random_hex(6)
        ));
        let _ = std::fs::remove_file(&sock_path);
        let ipc_listener = UnixListener::bind(&sock_path).unwrap();
        let received_sends: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sends_ref = Arc::clone(&received_sends);
        let stop_ipc = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_ref = Arc::clone(&stop_ipc);

        ipc_listener.set_nonblocking(true).unwrap();
        let ipc_thread = std::thread::spawn(move || {
            while !stop_ref.load(std::sync::atomic::Ordering::Acquire) {
                match ipc_listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut line = String::new();
                        if reader.read_line(&mut line).is_ok() {
                            let req = line.trim();
                            let resp = if req.contains(r#""op":"ls""#) {
                                r#"{"ok":true,"panes":[{"window":0,"tab":0,"pane":7,"active":true,"focused":true,"title":"Claude Code","label":"claude","cwd":"/tmp","process":"claude","cols":100,"rows":30,"ended":false,"locked":false,"agent":"Claude Code","status":{"state":"blocked","kind":"permission","msg":"Run cargo test?"}}]}"#
                                    .to_owned()
                            } else if req.contains(r#""op":"capture""#) {
                                r#"{"ok":true,"pane":7,"text":"\u001b[32mready>\u001b[0m        16:40:38","cursor_row":0,"cursor_col":7,"cursor_visible":true}"#.to_owned()
                            } else if req.contains(r#""op":"send""#) {
                                sends_ref.lock().unwrap().push(req.to_owned());
                                r#"{"ok":true,"pane":7}"#.to_owned()
                            } else {
                                r#"{"ok":true}"#.to_owned()
                            };
                            let _ = stream.write_all(resp.as_bytes());
                            let _ = stream.write_all(b"\n");
                            let _ = stream.flush();
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let hash = hash_password("e2e-pass").unwrap();
        let cfg = Config {
            base_path: "/tinc".to_owned(),
            password_hash: Some(hash.clone()),
            socket: Some(sock_path.clone()),
            ..Config::default()
        };
        let access_urls = crate::config::resolve_access_urls(
            &cfg.listen,
            None,
            &cfg.base_path,
            cfg.public_origin.as_deref(),
        );
        let state = Arc::new(AppState {
            auth: AuthState::new(Some(hash), false, "/tinc"),
            tickets: TicketStore::default(),
            backend: Backend::Bridge(crate::bridge::DesktopBridge::new(Some(sock_path.clone()))),
            access_urls,
            defaults: DesktopDefaults::default(),
            config: cfg,
        });
        let (sid, _csrf) = state.auth.login("e2e-pass").unwrap();
        let cookie_val = format!("{COOKIE_NAME}={sid}");

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server_state = Arc::clone(&state);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, router(server_state)).await;
        });

        // 1. 非法 Origin 被 WS 握手拦截
        let bad_ticket = state.tickets.issue();
        let mut bad_req = format!("ws://{addr}/tinc/ws/events?ticket={bad_ticket}")
            .into_client_request()
            .unwrap();
        bad_req
            .headers_mut()
            .insert(header::COOKIE, HeaderValue::from_str(&cookie_val).unwrap());
        bad_req.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_static("https://evil.example"),
        );
        assert!(tokio_tungstenite::connect_async(bad_req).await.is_err());

        // 2. 合法 Cookie + Origin + Ticket 建连 /ws/events 收到阻塞中的 Claude Code 快照
        let ev_ticket = state.tickets.issue();
        let mut ev_req = format!("ws://{addr}/tinc/ws/events?ticket={ev_ticket}")
            .into_client_request()
            .unwrap();
        ev_req
            .headers_mut()
            .insert(header::COOKIE, HeaderValue::from_str(&cookie_val).unwrap());
        ev_req.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_str(&format!("http://{addr}")).unwrap(),
        );
        let (mut ev_ws, _) = tokio_tungstenite::connect_async(ev_req).await.unwrap();
        let first = tokio::time::timeout(std::time::Duration::from_secs(3), ev_ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let first_text = first.into_text().unwrap();
        assert!(first_text.contains(r#""type":"panes.snapshot""#));
        assert!(first_text.contains("Claude Code"));
        assert!(first_text.contains("blocked"));

        // 3. 复用已核销 Ticket 应被拒绝
        let mut reuse_req = format!("ws://{addr}/tinc/ws/events?ticket={ev_ticket}")
            .into_client_request()
            .unwrap();
        reuse_req
            .headers_mut()
            .insert(header::COOKIE, HeaderValue::from_str(&cookie_val).unwrap());
        reuse_req.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_str(&format!("http://{addr}")).unwrap(),
        );
        assert!(tokio_tungstenite::connect_async(reuse_req).await.is_err());

        // 4. 建连 /ws/pane/7 收到 ANSI 画面并发送 approve 写回桌面 IPC Socket
        let pane_ticket = state.tickets.issue();
        let mut pane_req = format!("ws://{addr}/tinc/ws/pane/7?ticket={pane_ticket}")
            .into_client_request()
            .unwrap();
        pane_req
            .headers_mut()
            .insert(header::COOKIE, HeaderValue::from_str(&cookie_val).unwrap());
        pane_req.headers_mut().insert(
            header::ORIGIN,
            HeaderValue::from_str(&format!("http://{addr}")).unwrap(),
        );
        let (mut pane_ws, _) = tokio_tungstenite::connect_async(pane_req).await.unwrap();
        let screen_msg = tokio::time::timeout(std::time::Duration::from_secs(3), pane_ws.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let screen_text = screen_msg.into_text().unwrap();
        assert!(screen_text.contains(r#""type":"pane.screen""#));
        assert!(screen_text.contains("ready>"));
        assert!(screen_text.contains(r#""cursor_row":0"#));
        assert!(screen_text.contains(r#""cursor_col":7"#));
        assert!(screen_text.contains(r#""cursor_visible":true"#));

        pane_ws
            .send(WsMsg::Text(r#"{"type":"approve","text":"y"}"#.into()))
            .await
            .unwrap();

        let mut matched = false;
        for _ in 0..30 {
            if received_sends
                .lock()
                .unwrap()
                .iter()
                .any(|s| s.contains(r#""pane":7"#) && s.contains(r#""text":"y""#) && s.contains(r#""enter":true"#))
            {
                matched = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(matched, "approve message should be forwarded to mock desktop IPC socket");

        let _ = ev_ws.close(None).await;
        let _ = pane_ws.close(None).await;
        server.abort();
        stop_ipc.store(true, std::sync::atomic::Ordering::Release);
        let _ = ipc_thread.join();
        let _ = std::fs::remove_file(&sock_path);
    }
}
