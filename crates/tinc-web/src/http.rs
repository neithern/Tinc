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
use crate::bridge::DesktopBridge;
use crate::config::Config;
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
    /// 桌面伴生 IPC 桥接器。
    pub bridge: Arc<DesktopBridge>,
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
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
        if !origin_allowed(&state.config, origin, host) {
            return Err(ApiError::forbidden("WebSocket Origin 校验失败"));
        }
    } else if state.config.public_origin.is_some() {
        return Err(ApiError::forbidden("缺少 Origin 请求头"));
    }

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
        .route(&p("/api/login"), post(api_login))
        .route(&p("/api/logout"), post(api_logout))
        .route(&p("/api/ws-ticket"), post(api_ws_ticket))
        .route(&p("/api/panes"), get(api_list_panes).post(api_new_pane))
        .route(&p("/api/panes/{id}/capture"), get(api_capture_pane))
        .route(&p("/api/panes/{id}/send"), post(api_send_pane))
        .route(&p("/api/panes/{id}/approve"), post(api_approve_pane))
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
        w.field_bool("desktop_connected", state.bridge.is_connected());
    });
    json_ok_response(w.into_string())
}

async fn api_login(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    body: String,
) -> Result<Response, ApiError> {
    if let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) {
        let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
        if !origin_allowed(&state.config, origin, host) {
            return Err(ApiError::forbidden("Origin 校验失败"));
        }
    }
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
    let bridge = Arc::clone(&state.bridge);
    let raw = blocking(move || bridge.list_panes()).await?;
    Ok(json_ok_response(raw))
}

async fn api_new_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    body: String,
) -> Result<Response, ApiError> {
    let json = if body.trim().is_empty() {
        Json::Object(std::collections::BTreeMap::new())
    } else {
        parse_body_json(&body)?
    };
    let cwd = json_str(&json, "cwd").map(str::to_owned);
    let cmd = json_str(&json, "cmd").map(str::to_owned);
    let tag = json_str(&json, "tag").map(str::to_owned);
    let bridge = Arc::clone(&state.bridge);
    let raw =
        blocking(move || bridge.new_pane(cwd.as_deref(), cmd.as_deref(), tag.as_deref())).await?;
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
    let bridge = Arc::clone(&state.bridge);
    let raw = blocking(move || bridge.capture_pane(pane_id, lines, ansi, last_command)).await?;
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
    let bridge = Arc::clone(&state.bridge);
    let raw = blocking(move || bridge.send_input(pane_id, &text, paste, enter)).await?;
    Ok(json_ok_response(raw))
}

async fn api_approve_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
    body: String,
) -> Result<Response, ApiError> {
    let reply = if body.trim().is_empty() {
        None
    } else {
        let json = parse_body_json(&body)?;
        json_str(&json, "text").map(str::to_owned)
    };
    let bridge = Arc::clone(&state.bridge);
    let raw = blocking(move || bridge.approve_pane(pane_id, reply.as_deref())).await?;
    Ok(json_ok_response(raw))
}

async fn api_split_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
    body: String,
) -> Result<Response, ApiError> {
    let json = if body.trim().is_empty() {
        Json::Object(std::collections::BTreeMap::new())
    } else {
        parse_body_json(&body)?
    };
    let direction = json_str(&json, "direction").unwrap_or("h").to_owned();
    let cwd = json_str(&json, "cwd").map(str::to_owned);
    let cmd = json_str(&json, "cmd").map(str::to_owned);
    let tag = json_str(&json, "tag").map(str::to_owned);
    let bridge = Arc::clone(&state.bridge);
    let raw = blocking(move || {
        bridge.split_pane(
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
    let bridge = Arc::clone(&state.bridge);
    let raw = blocking(move || bridge.pane_simple_op("focus", pane_id)).await?;
    Ok(json_ok_response(raw))
}

async fn api_clear_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
) -> Result<Response, ApiError> {
    let bridge = Arc::clone(&state.bridge);
    let raw = blocking(move || bridge.pane_simple_op("clear", pane_id)).await?;
    Ok(json_ok_response(raw))
}

async fn api_close_pane(
    State(state): State<Arc<AppState>>,
    _authed: Authed,
    Path(pane_id): Path<u16>,
) -> Result<Response, ApiError> {
    let bridge = Arc::clone(&state.bridge);
    let raw = blocking(move || bridge.pane_simple_op("close", pane_id)).await?;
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
    let bridge = Arc::clone(&state.bridge);
    let raw = blocking(move || bridge.rename_pane(pane_id, &name)).await?;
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
    let bridge = Arc::clone(&state.bridge);
    let raw = blocking(move || bridge.tag_pane(pane_id, &tag)).await?;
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
        Arc::new(AppState {
            auth: AuthState::new(hash, false, base_path),
            tickets: TicketStore::default(),
            bridge: DesktopBridge::new(None),
            config: cfg,
        })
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
}
