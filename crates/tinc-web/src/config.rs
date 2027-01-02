//! 网关配置、CLI 参数解析、`base_path` 归一化与配置文件持久化（JSON 格式，零额外解析依赖）。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::{Path, PathBuf};

use tinc_support::theme_tokens::{
    CURATED_THEMES, DEFAULT_DARK_THEME_ID, DEFAULT_LIGHT_THEME_ID,
};
use winc_json::{Json, JsonWriter};

use crate::util::{json_bool, json_str};

/// 默认监听地址（仅回环、呼应 Tinc OSC 7501）。
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7501";

/// 与桌面版对齐的界面与终端默认选项（可自动继承同机桌面 `config.json` 中已配置的对应字段）。
#[derive(Debug, Clone, PartialEq)]
pub struct DesktopDefaults {
    /// 主题明暗策略：`"auto"`（跟随系统，桌面默认）/ `"dark"` / `"light"`。
    pub theme_mode: String,
    /// 深色模式下默认精选主题 ID（桌面默认 `"winc-night"`）。
    pub dark_theme: String,
    /// 浅色模式下默认精选主题 ID（桌面默认 `"winc-day"`）。
    pub light_theme: String,
    /// 终端字号（桌面 `winc_theme::CODE_FONT = 12.0`）。
    pub font_size: f32,
    /// 终端行高倍率（桌面 `winc_theme::LINE_HEIGHT_RATIO = 20.0 / 13.0` × `terminalLineHeight%`）。
    pub line_height: f32,
    /// 光标形状：`"block"`（桌面默认）/ `"bar"` / `"underline"`。
    pub cursor_style: String,
    /// 光标是否闪烁（桌面默认 `true`）。
    pub cursor_blinking: bool,
    /// 终端回滚行数（桌面默认 `10_000`）。
    pub scrollback: u32,
    /// 终端最小对比度保护（桌面默认 `3.0`）。
    pub minimum_contrast: f32,
    /// 终端窗格内边距（像素，桌面 `TincPrefs::default().terminal_padding = 8`）。
    pub terminal_padding: u8,
    /// 左侧 Agent 总览边栏默认展开状态（桌面 `AgentPanelUi::default().open = false`）。
    pub sidebar_open: bool,
}

impl Default for DesktopDefaults {
    fn default() -> Self {
        Self {
            theme_mode: "auto".to_owned(),
            dark_theme: DEFAULT_DARK_THEME_ID.to_owned(),
            light_theme: DEFAULT_LIGHT_THEME_ID.to_owned(),
            font_size: 12.0,
            line_height: 20.0 / 13.0,
            cursor_style: "block".to_owned(),
            cursor_blinking: true,
            scrollback: 10_000,
            minimum_contrast: 3.0,
            terminal_padding: 8,
            sidebar_open: false,
        }
    }
}

impl DesktopDefaults {
    /// 读取本机桌面版 Tinc 的 `config.json`（若存在），缺失或非法字段回退到桌面版内置默认值。
    pub fn load_from_desktop_config() -> Self {
        let Some(path) = desktop_config_path() else {
            return Self::default();
        };
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        Self::from_desktop_config_str(&raw)
    }

    /// 从桌面 `config.json`（支持 JSONC 注释与尾逗号）提取默认外观与终端选项。
    pub fn from_desktop_config_str(raw: &str) -> Self {
        let mut defaults = Self::default();
        let cleaned = strip_jsonc_comments_and_trailing_commas(raw);
        let Some(root) = Json::parse(&cleaned) else {
            return defaults;
        };

        if let Some(mode) = json_str(&root, "theme")
            && matches!(mode, "auto" | "dark" | "light")
        {
            defaults.theme_mode = mode.to_owned();
        }
        if let Some(id) = json_str(&root, "darkTheme")
            && CURATED_THEMES.iter().any(|t| t.id == id && t.dark)
        {
            defaults.dark_theme = id.to_owned();
        }
        if let Some(id) = json_str(&root, "lightTheme")
            && CURATED_THEMES.iter().any(|t| t.id == id && !t.dark)
        {
            defaults.light_theme = id.to_owned();
        }

        let term_obj = root.get("terminal");
        if let Some(size) = term_obj
            .and_then(|t| t.get("size"))
            .and_then(Json::as_number)
            .filter(|v| v.is_finite() && (8.0..=36.0).contains(v))
        {
            defaults.font_size = size as f32;
        }
        if let Some(lh) = term_obj
            .and_then(|t| t.get("lineHeight"))
            .and_then(Json::as_number)
            .filter(|v| v.is_finite() && (1.0..=2.5).contains(v))
        {
            defaults.line_height = lh as f32;
        }
        let pref_line_height = root
            .get("terminalLineHeight")
            .or_else(|| root.get("tinc").and_then(|t| t.get("terminalLineHeight")))
            .and_then(Json::as_number)
            .filter(|v| v.is_finite() && (90.0..=160.0).contains(v));
        if let Some(pct) = pref_line_height {
            defaults.line_height = (defaults.line_height * (pct as f32) / 100.0).clamp(1.0, 2.5);
        }
        if let Some(style) = term_obj.and_then(|t| json_str(t, "cursorStyle"))
            && matches!(style, "block" | "bar" | "underline")
        {
            defaults.cursor_style = style.to_owned();
        }
        if let Some(blink) = term_obj.and_then(|t| json_bool(t, "cursorBlinking")) {
            defaults.cursor_blinking = blink;
        }
        if let Some(sb) = term_obj
            .and_then(|t| t.get("scrollback"))
            .and_then(Json::as_number)
            .filter(|v| v.is_finite() && (100.0..=100_000.0).contains(v))
        {
            defaults.scrollback = sb.round() as u32;
        }
        if let Some(mc) = term_obj
            .and_then(|t| t.get("minimumContrast"))
            .and_then(Json::as_number)
            .filter(|v| v.is_finite() && (0.0..=21.0).contains(v))
        {
            defaults.minimum_contrast = mc as f32;
        }
        let pref_padding = root
            .get("terminalPadding")
            .or_else(|| root.get("tinc").and_then(|t| t.get("terminalPadding")))
            .and_then(Json::as_number)
            .filter(|v| v.is_finite() && (0.0..=32.0).contains(v));
        if let Some(pad) = pref_padding {
            defaults.terminal_padding = pad.round() as u8;
        }

        defaults
    }

    /// 序列化为 `/api/me` 中 `defaults` 对象的内部字段。
    pub fn write_json_fields(&self, w: &mut JsonWriter) {
        w.field_str("theme_mode", &self.theme_mode);
        w.field_str("dark_theme", &self.dark_theme);
        w.field_str("light_theme", &self.light_theme);
        w.field_display("font_size", (self.font_size * 100.0).round() / 100.0);
        w.field_display("line_height", (self.line_height * 100.0).round() / 100.0);
        w.field_str("cursor_style", &self.cursor_style);
        w.field_bool("cursor_blinking", self.cursor_blinking);
        w.field_display("scrollback", self.scrollback);
        w.field_display(
            "minimum_contrast",
            (self.minimum_contrast * 100.0).round() / 100.0,
        );
        w.field_display("terminal_padding", self.terminal_padding);
        w.field_bool("sidebar_open", self.sidebar_open);
    }
}

/// 返回桌面版 Tinc 的 `config.json` 路径（与 `tinc-app::paths::config_path` 一致）。
fn desktop_config_path() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("tinc")
                .join("config.json"),
        )
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(xdg).join("tinc").join("config.json"));
        }
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty())?;
        Some(
            PathBuf::from(home)
                .join(".config")
                .join("tinc")
                .join("config.json"),
        )
    }
}

/// 剥离 JSONC 行/块注释与尾逗号，供轻量 `winc_json::Json::parse` 解析桌面配置文件。
fn strip_jsonc_comments_and_trailing_commas(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut no_comments = Vec::with_capacity(bytes.len());
    let mut i = 0;
    let mut in_str = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            no_comments.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            no_comments.push(b);
            i += 1;
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            no_comments.push(b' ');
        } else {
            no_comments.push(b);
            i += 1;
        }
    }

    // 去除对象/数组中的尾逗号（如 `{"a": 1,}`）。
    let mut out = Vec::with_capacity(no_comments.len());
    let mut j = 0;
    in_str = false;
    escaped = false;
    while j < no_comments.len() {
        let b = no_comments[j];
        if in_str {
            out.push(b);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            j += 1;
            continue;
        }
        if b == b'"' {
            in_str = true;
            out.push(b);
            j += 1;
            continue;
        }
        if b == b',' {
            let mut k = j + 1;
            while k < no_comments.len() && no_comments[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < no_comments.len() && matches!(no_comments[k], b'}' | b']') {
                j += 1;
                continue;
            }
        }
        out.push(b);
        j += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// 网关运行模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// 桌面伴生模式：桥接本机活跃 `$TINC_SOCKET`（`tinc-ipc`）。
    Bridge,
    /// Headless 保活模式：直连或拉起 `tinc-pty --daemon` 独立托管持久化终端会话。
    Daemon,
}

impl RunMode {
    /// 返回协议中的模式字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bridge => "bridge",
            Self::Daemon => "daemon",
        }
    }
}

/// 顶层命令动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandAction {
    /// 启动网关服务。
    Serve(Config),
    /// 交互式设置/更新登录密码并保存到配置文件。
    Passwd {
        /// 配置文件路径。
        config_path: PathBuf,
    },
    /// 打印帮助信息。
    Help,
    /// 打印版本号。
    Version,
}

/// `tinc-web` 网关运行配置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// 配置文件路径（用于日志与持久化）。
    pub config_path: PathBuf,
    /// 运行模式（当前为桌面伴生 `bridge`）。
    pub mode: RunMode,
    /// HTTP/WS 监听地址（默认 `127.0.0.1:7501`）。
    pub listen: String,
    /// 可选反代访问路径前缀（归一化后为空串或 `"/prefix"`）。
    pub base_path: String,
    /// 可选对外 `Origin`（如 `"https://tinc.example.com"`），用于反代后 WS 与写请求校验。
    pub public_origin: Option<String>,
    /// 可选 Argon2id 密码哈希（为空时进入免密模式，仅允许回环监听）。
    pub password_hash: Option<String>,
    /// Session Cookie 是否带 `Secure` 标记（HTTPS 反代时开启）。
    pub cookie_secure: bool,
    /// 是否显式允许无密码绑定非回环地址。
    pub allow_insecure_bind: bool,
    /// 可选覆盖 `$TINC_SOCKET` 的显式 Unix Socket 路径（`bridge` 模式）。
    pub socket: Option<PathBuf>,
    /// 可选显式指定 `tinc-pty` 可执行文件路径（`daemon` 模式）。
    pub tinc_pty: Option<PathBuf>,
    /// 可选显式指定无头 IPC Socket 路径（`daemon` 模式）。
    pub ipc_socket: Option<PathBuf>,
    /// 禁用无头 `$TINC_SOCKET` IPC 服务端（`daemon` 模式）。
    pub no_ipc: bool,
    /// 纯无头模式：仅运行 `tinc-pty --daemon` 与 `$TINC_SOCKET` IPC，不启动 HTTP/WS 端口。
    pub no_web: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            config_path: default_config_path(),
            mode: RunMode::Bridge,
            listen: DEFAULT_LISTEN.to_owned(),
            base_path: String::new(),
            public_origin: None,
            password_hash: None,
            cookie_secure: false,
            allow_insecure_bind: false,
            socket: None,
            tinc_pty: None,
            ipc_socket: None,
            no_ipc: false,
            no_web: false,
        }
    }
}

/// 默认配置文件路径：`~/.config/tinc/web.json`（遵守 `XDG_CONFIG_HOME`）。
pub fn default_config_path() -> PathBuf {
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(xdg).join("tinc").join("web.json");
    }
    if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home)
            .join(".config")
            .join("tinc")
            .join("web.json");
    }
    PathBuf::from("tinc-web.json")
}

/// 规范化 `base_path`：空串或 `"/"` 归一化为 `""`，否则确保以单个 `/` 开头且无末尾 `/`、无 `..` 段。
///
/// # Errors
///
/// 包含空白、查询串、片段或非法路径段时返回错误说明。
pub fn normalize_base_path(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "/" {
        return Ok(String::new());
    }
    if trimmed.contains(['?', '#', '\\', '"', '\'', '<', '>'])
        || trimmed.chars().any(char::is_whitespace)
    {
        return Err(format!(
            "无效的 base_path：`{raw}`（不能包含空白、?、#、引号、尖括号或反斜杠）"
        ));
    }
    let with_slash = if trimmed.starts_with('/') {
        trimmed.to_owned()
    } else {
        format!("/{trimmed}")
    };
    let clean = with_slash.trim_end_matches('/');
    if clean.is_empty() {
        return Ok(String::new());
    }
    for seg in clean.split('/').skip(1) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!("无效的 base_path：`{raw}`（包含空段或相对路径段）"));
        }
    }
    Ok(clean.to_owned())
}

/// 判断监听地址是否为本机回环（`127.0.0.1` / `::1` / `localhost`）。
pub fn is_loopback_listen(listen: &str) -> bool {
    if let Ok(addr) = listen.parse::<SocketAddr>() {
        return addr.ip().is_loopback();
    }
    let host = listen
        .rsplit_once(':')
        .map(|(h, _)| h)
        .unwrap_or(listen)
        .trim_matches(['[', ']']);
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// 探测本机实际可达的非回环 IP 地址（利用 UDP 路由查表，零网络发包、零外部依赖）。
///
/// 按优先级依次探测默认路由出口（局域网 IP）、Tailscale/CGNAT 网段及私网网段，
/// 去重后返回全部有效非回环、非链路本地地址。
pub fn detect_local_ips(include_ipv6: bool) -> Vec<IpAddr> {
    let mut ips = Vec::new();
    let push_unique = |list: &mut Vec<IpAddr>, ip: IpAddr| {
        if !is_usable_local_ip(ip) || list.contains(&ip) {
            return;
        }
        list.push(ip);
    };

    // 通过 UDP connect 查询内核路由表（不会实际发送数据包）。
    for probe in [
        "8.8.8.8:80",
        "1.1.1.1:80",
        "192.168.0.1:80",
        "172.16.0.1:80",
        "10.255.255.255:80",
        "100.100.100.100:80",
    ] {
        if let Ok(sock) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))
            && sock.connect(probe).is_ok()
            && let Ok(local) = sock.local_addr()
        {
            push_unique(&mut ips, local.ip());
        }
    }

    if include_ipv6 {
        for probe in ["[2001:4860:4860::8888]:80", "[2606:4700:4700::1111]:80"] {
            if let Ok(sock) = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, 0))
                && sock.connect(probe).is_ok()
                && let Ok(local) = sock.local_addr()
            {
                push_unique(&mut ips, local.ip());
            }
        }
    }

    ips
}

fn is_usable_local_ip(ip: IpAddr) -> bool {
    if ip.is_loopback() || ip.is_unspecified() {
        return false;
    }
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            // 排除 RFC 2544 基准/代理 TUN 虚拟网段（198.18.0.0/15，如 Clash/Mihomo/Surge FakeIP）
            let is_benchmarking_or_tun = o[0] == 198 && (o[1] & 0xfe) == 18;
            !v4.is_link_local()
                && !v4.is_multicast()
                && !v4.is_broadcast()
                && !v4.is_documentation()
                && !is_benchmarking_or_tun
        }
        IpAddr::V6(v6) => {
            let seg0 = v6.segments()[0];
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            !is_link_local && !v6.is_multicast()
        }
    }
}

/// 格式化 `host:port`（IPv6 自动加方括号）。
pub fn format_host_port(ip: IpAddr, port: u16) -> String {
    SocketAddr::new(ip, port).to_string()
}

/// 将监听地址（含 `0.0.0.0` / `[::]` 通配地址）解析为可供界面与终端展示的实际访问 URL 列表。
///
/// - 当监听 `0.0.0.0:<port>` 或 `[::]:<port>` 时，自动替换为本机实际非回环 IP（探测不到时回退至本机回环），
///   不再向用户输出 `0.0.0.0` 或 `[::]`；
/// - 若配置了 `public_origin`，将其放在首位。
pub fn resolve_access_urls(
    listen: &str,
    bound: Option<SocketAddr>,
    base_path: &str,
    public_origin: Option<&str>,
) -> Vec<String> {
    let suffix = if base_path.is_empty() {
        "/".to_owned()
    } else {
        format!("{base_path}/")
    };
    let mut urls = Vec::new();
    let push_unique = |list: &mut Vec<String>, url: String| {
        if !list.contains(&url) {
            list.push(url);
        }
    };

    if let Some(origin) = public_origin
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        push_unique(
            &mut urls,
            format!("{}{suffix}", origin.trim_end_matches('/')),
        );
    }

    let addr = bound.or_else(|| listen.parse::<SocketAddr>().ok());
    match addr {
        Some(sock) if sock.ip().is_unspecified() => {
            let detected = detect_local_ips(sock.is_ipv6());
            if detected.is_empty() {
                let fallback = if sock.is_ipv6() {
                    IpAddr::V6(Ipv6Addr::LOCALHOST)
                } else {
                    IpAddr::V4(Ipv4Addr::LOCALHOST)
                };
                push_unique(
                    &mut urls,
                    format!("http://{}{suffix}", format_host_port(fallback, sock.port())),
                );
            } else {
                for ip in detected {
                    push_unique(
                        &mut urls,
                        format!("http://{}{suffix}", format_host_port(ip, sock.port())),
                    );
                }
            }
        }
        Some(sock) => {
            push_unique(&mut urls, format!("http://{sock}{suffix}"));
        }
        None => {
            push_unique(&mut urls, format!("http://{listen}{suffix}"));
        }
    }

    urls
}

/// 返回用于日志展示的实际 `host:port`（当绑定 `0.0.0.0` / `[::]` 时替换为本机实际 IP）。
pub fn display_listen_addr(listen: &str, bound: Option<SocketAddr>) -> String {
    let addr = bound.or_else(|| listen.parse::<SocketAddr>().ok());
    if let Some(sock) = addr
        && sock.ip().is_unspecified()
    {
        if let Some(ip) = detect_local_ips(sock.is_ipv6()).into_iter().next() {
            return format_host_port(ip, sock.port());
        }
        let fallback = if sock.is_ipv6() {
            IpAddr::V6(Ipv6Addr::LOCALHOST)
        } else {
            IpAddr::V4(Ipv4Addr::LOCALHOST)
        };
        return format_host_port(fallback, sock.port());
    }
    addr.map(|s| s.to_string())
        .unwrap_or_else(|| listen.to_owned())
}

/// 从 JSON 文件加载配置（文件不存在时返回默认配置）。
///
/// # Errors
///
/// 文件无法读取、JSON 解析失败或 `base_path` 非法时返回错误。
pub fn load_config_file(path: &Path) -> Result<Config, String> {
    let mut cfg = Config {
        config_path: path.to_path_buf(),
        ..Config::default()
    };
    let content = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(cfg),
        Err(err) => return Err(format!("读取配置文件 {} 失败：{err}", path.display())),
    };
    let json = Json::parse(&content)
        .ok_or_else(|| format!("配置文件 {} 不是有效的 JSON", path.display()))?;
    if let Some(listen) = json_str(&json, "listen").filter(|s| !s.trim().is_empty()) {
        cfg.listen = listen.trim().to_owned();
    }
    if let Some(base_path) = json_str(&json, "base_path") {
        cfg.base_path = normalize_base_path(base_path)?;
    }
    if let Some(origin) = json_str(&json, "public_origin").filter(|s| !s.trim().is_empty()) {
        cfg.public_origin = Some(origin.trim().to_owned());
    }
    if let Some(hash) = json_str(&json, "password_hash").filter(|s| !s.trim().is_empty()) {
        cfg.password_hash = Some(hash.trim().to_owned());
    }
    if let Some(secure) = json_bool(&json, "cookie_secure") {
        cfg.cookie_secure = secure;
    }
    if let Some(sock) = json_str(&json, "socket").filter(|s| !s.trim().is_empty()) {
        cfg.socket = Some(PathBuf::from(sock.trim()));
    }
    Ok(cfg)
}

/// 将配置以 `0600` 私有权限写回配置文件（用于 `tinc-web passwd` 保存密码哈希）。
///
/// # Errors
///
/// 目录创建或文件写入失败时返回错误。
pub fn save_config_file(path: &Path, cfg: &Config) -> Result<(), String> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("创建配置目录 {} 失败：{e}", parent.display()))?;
    }
    let mut w = JsonWriter::with_capacity(256);
    w.object(|w| {
        w.field_str("listen", &cfg.listen);
        w.field_str("base_path", &cfg.base_path);
        if let Some(origin) = &cfg.public_origin {
            w.field_str("public_origin", origin);
        }
        if let Some(hash) = &cfg.password_hash {
            w.field_str("password_hash", hash);
        }
        w.field_bool("cookie_secure", cfg.cookie_secure);
        if let Some(sock) = &cfg.socket {
            w.field_str("socket", &sock.to_string_lossy());
        }
    });
    let mut content = w.into_string();
    content.push('\n');
    std::fs::write(path, &content)
        .map_err(|e| format!("写入配置文件 {} 失败：{e}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

/// 解析命令行参数，合并配置文件与 CLI 覆盖项。
///
/// # Errors
///
/// 存在未知参数、缺失参数值、非法 `base_path` 或安全校验不通过时返回错误。
pub fn parse_args(args: &[String]) -> Result<CommandAction, String> {
    if matches!(
        args.first().map(String::as_str),
        Some("-h" | "--help" | "help")
    ) {
        return Ok(CommandAction::Help);
    }
    if matches!(
        args.first().map(String::as_str),
        Some("-v" | "-V" | "--version" | "version")
    ) {
        return Ok(CommandAction::Version);
    }

    if args.first().map(String::as_str) == Some("passwd") {
        let mut config_path = default_config_path();
        let mut i = 1;
        while i < args.len() {
            match args[i].as_str() {
                "--config" | "-c" => {
                    let val = args.get(i + 1).ok_or("--config 需要指定文件路径")?;
                    config_path = PathBuf::from(val);
                    i += 2;
                }
                "-h" | "--help" => return Ok(CommandAction::Help),
                other => return Err(format!("tinc-web passwd: 未知参数 `{other}`")),
            }
        }
        return Ok(CommandAction::Passwd { config_path });
    }

    let mut config_path = default_config_path();
    let mut i = 0;
    while i < args.len() {
        if matches!(args[i].as_str(), "--config" | "-c") {
            let val = args.get(i + 1).ok_or("--config 需要指定文件路径")?;
            config_path = PathBuf::from(val);
            i += 2;
        } else {
            i += 1;
        }
    }

    let mut cfg = load_config_file(&config_path)?;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config" | "-c" => i += 2,
            "--listen" | "-l" => {
                let val = args.get(i + 1).ok_or("--listen 需要指定地址（如 127.0.0.1:7501）")?;
                cfg.listen = val.trim().to_owned();
                i += 2;
            }
            "--port" | "-p" => {
                let val = args.get(i + 1).ok_or("--port 需要指定端口号")?;
                let port: u16 = val
                    .parse()
                    .map_err(|_| format!("无效的端口号：`{val}`"))?;
                let host = cfg
                    .listen
                    .rsplit_once(':')
                    .map(|(h, _)| h)
                    .unwrap_or("127.0.0.1");
                cfg.listen = format!("{host}:{port}");
                i += 2;
            }
            "--base-path" => {
                let val = args.get(i + 1).ok_or("--base-path 需要指定路径前缀")?;
                cfg.base_path = normalize_base_path(val)?;
                i += 2;
            }
            "--public-origin" => {
                let val = args.get(i + 1).ok_or("--public-origin 需要指定 Origin URL")?;
                cfg.public_origin = Some(val.trim().to_owned());
                i += 2;
            }
            "--mode" => {
                let val = args.get(i + 1).ok_or("--mode 需要指定运行模式")?;
                match val.trim() {
                    "bridge" => cfg.mode = RunMode::Bridge,
                    "daemon" => cfg.mode = RunMode::Daemon,
                    other => {
                        return Err(format!(
                            "不支持的运行模式 `{other}`（支持 `bridge` 桌面伴生 或 `daemon` 独立保活）"
                        ));
                    }
                }
                i += 2;
            }
            "--socket" => {
                let val = args.get(i + 1).ok_or("--socket 需要指定 Unix Socket 路径")?;
                cfg.socket = Some(PathBuf::from(val));
                i += 2;
            }
            "--tinc-pty" => {
                let val = args.get(i + 1).ok_or("--tinc-pty 需要指定可执行文件路径")?;
                cfg.tinc_pty = Some(PathBuf::from(val));
                i += 2;
            }
            "--ipc-socket" => {
                let val = args.get(i + 1).ok_or("--ipc-socket 需要指定 Unix Socket 路径")?;
                cfg.ipc_socket = Some(PathBuf::from(val));
                i += 2;
            }
            "--no-ipc" => {
                cfg.no_ipc = true;
                i += 1;
            }
            "--no-web" => {
                cfg.no_web = true;
                i += 1;
            }
            "--cookie-secure" => {
                cfg.cookie_secure = true;
                i += 1;
            }
            "--allow-insecure-bind" => {
                cfg.allow_insecure_bind = true;
                i += 1;
            }
            "-h" | "--help" => return Ok(CommandAction::Help),
            "-v" | "-V" | "--version" => return Ok(CommandAction::Version),
            other => return Err(format!("tinc-web: 未知参数 `{other}`（使用 --help 查看用法）")),
        }
    }

    validate_security(&cfg)?;
    Ok(CommandAction::Serve(cfg))
}

/// 启动前安全校验：免密模式仅允许绑定回环地址，否则必须设置密码或显式 `--allow-insecure-bind`。
///
/// # Errors
///
/// 绑定非回环地址且未设置密码也未允许不安全绑定时返回错误。
pub fn validate_security(cfg: &Config) -> Result<(), String> {
    if cfg.no_web && cfg.no_ipc {
        return Err("无效参数：不能同时指定 `--no-web` 和 `--no-ipc`".to_owned());
    }
    if cfg.no_web && cfg.mode != RunMode::Daemon {
        return Err("无效参数：`--no-web` 仅支持 `daemon` 运行模式".to_owned());
    }
    if cfg.no_web {
        return Ok(());
    }
    if cfg.password_hash.is_none()
        && !is_loopback_listen(&cfg.listen)
        && !cfg.allow_insecure_bind
    {
        return Err(format!(
            "安全拒绝：未设置密码时不允许绑定非回环地址 `{}`。\n\
             请先运行 `tinc web passwd` 设置访问密码，或在反向代理受控内网下显式传入 `--allow-insecure-bind`。",
            cfg.listen
        ));
    }
    Ok(())
}

/// 命令行帮助文本。
pub fn help_text() -> &'static str {
    "tinc-web — Tinc 无头保活服务与浏览器远程网关\n\
     \n\
     用法:\n\
       tinc serve [选项]          （默认以 daemon 保活 + $TINC_SOCKET IPC 模式运行）\n\
       tinc web [选项]\n\
       tinc web passwd [--config <路径>]\n\
     \n\
     选项:\n\
       -l, --listen <ADDR>       监听地址（默认 127.0.0.1:7501）\n\
       -p, --port <PORT>         覆盖监听端口（默认 7501）\n\
           --mode <bridge|daemon> 运行模式（bridge 桌面伴生 / daemon 独立保活）\n\
           --no-web              纯无头模式：不监听 HTTP/WS，仅托管 PTY 与 $TINC_SOCKET\n\
           --ipc-socket <PATH>   显式指定无头 IPC Socket 路径（daemon 模式）\n\
           --no-ipc              禁用无头 $TINC_SOCKET IPC 服务（daemon 模式）\n\
           --base-path <PATH>    反向代理访问路径前缀（如 /tinc）\n\
           --public-origin <URL> 反向代理对外 Origin（用于 WS/写请求校验）\n\
           --socket <PATH>       显式指定桌面 Tinc IPC Socket 路径（bridge 模式）\n\
           --tinc-pty <PATH>     显式指定 tinc-pty 可执行文件路径（daemon 模式）\n\
           --cookie-secure       为 Session Cookie 启用 Secure 标记\n\
           --allow-insecure-bind 允许免密绑定非回环地址（仅限受控内网）\n\
       -c, --config <PATH>       配置文件路径（默认 ~/.config/tinc/web.json）\n\
       -v, --version             显示版本号\n\
       -h, --help                显示本帮助\n"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_web_requires_daemon_and_ipc_enabled() {
        let cfg = Config {
            mode: RunMode::Daemon,
            listen: "0.0.0.0:7501".to_owned(),
            password_hash: None,
            no_web: true,
            ..Config::default()
        };
        assert!(validate_security(&cfg).is_ok());

        let bad_mode = Config {
            mode: RunMode::Bridge,
            no_web: true,
            ..Config::default()
        };
        assert!(validate_security(&bad_mode).is_err());

        let bad_combo = Config {
            mode: RunMode::Daemon,
            no_web: true,
            no_ipc: true,
            ..Config::default()
        };
        assert!(validate_security(&bad_combo).is_err());
    }

    #[test]
    fn base_path_normalization_handles_edge_cases() {
        assert_eq!(normalize_base_path("").unwrap(), "");
        assert_eq!(normalize_base_path("/").unwrap(), "");
        assert_eq!(normalize_base_path("tinc").unwrap(), "/tinc");
        assert_eq!(normalize_base_path("/tinc/").unwrap(), "/tinc");
        assert_eq!(normalize_base_path("/a/b/").unwrap(), "/a/b");
        assert!(normalize_base_path("/a/../b").is_err());
        assert!(normalize_base_path("/a?x=1").is_err());
        assert!(normalize_base_path("/a b").is_err());
    }

    #[test]
    fn loopback_detection_and_security_gate() {
        assert!(is_loopback_listen("127.0.0.1:7501"));
        assert!(is_loopback_listen("[::1]:7501"));
        assert!(is_loopback_listen("localhost:7501"));
        assert!(!is_loopback_listen("0.0.0.0:7501"));
        assert!(!is_loopback_listen("192.168.1.10:7501"));

        let mut cfg = Config::default();
        assert!(validate_security(&cfg).is_ok());

        cfg.listen = "0.0.0.0:7501".to_owned();
        assert!(validate_security(&cfg).is_err());

        cfg.allow_insecure_bind = true;
        assert!(validate_security(&cfg).is_ok());

        cfg.allow_insecure_bind = false;
        cfg.password_hash = Some("$argon2id$dummy".to_owned());
        assert!(validate_security(&cfg).is_ok());
    }

    #[test]
    fn parse_args_supports_daemon_mode_and_tinc_pty_override() {
        let args: Vec<String> = [
            "--mode",
            "daemon",
            "--port",
            "7502",
            "--tinc-pty",
            "/tmp/fake-tinc-pty",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect();
        let CommandAction::Serve(cfg) = parse_args(&args).unwrap() else {
            panic!("expected Serve");
        };
        assert_eq!(cfg.mode, RunMode::Daemon);
        assert_eq!(cfg.listen, "127.0.0.1:7502");
        assert_eq!(
            cfg.tinc_pty.as_deref(),
            Some(Path::new("/tmp/fake-tinc-pty"))
        );
    }

    #[test]
    fn desktop_defaults_match_desktop_baseline_and_parse_jsonc_overrides() {
        let def = DesktopDefaults::default();
        assert_eq!(def.theme_mode, "auto");
        assert_eq!(def.dark_theme, "winc-night");
        assert_eq!(def.light_theme, "winc-day");
        assert_eq!(def.font_size, 12.0);
        assert_eq!(def.cursor_style, "block");
        assert!(def.cursor_blinking);
        assert_eq!(def.scrollback, 10_000);
        assert_eq!(def.minimum_contrast, 3.0);
        assert_eq!(def.terminal_padding, 8);
        assert!(!def.sidebar_open);

        let parsed = DesktopDefaults::from_desktop_config_str(
            r#"{
                // 桌面 JSONC 配置示例
                "theme": "light",
                "darkTheme": "ember",
                "lightTheme": "winc-paper",
                "terminalPadding": 12,
                "terminalLineHeight": 110,
                "terminal": {
                    "size": 14,
                    "cursorStyle": "bar",
                    "cursorBlinking": false,
                    "scrollback": 20000,
                    "minimumContrast": 4.5,
                },
            }"#,
        );
        assert_eq!(parsed.theme_mode, "light");
        assert_eq!(parsed.dark_theme, "ember");
        assert_eq!(parsed.light_theme, "winc-paper");
        assert_eq!(parsed.font_size, 14.0);
        assert_eq!(parsed.cursor_style, "bar");
        assert!(!parsed.cursor_blinking);
        assert_eq!(parsed.scrollback, 20_000);
        assert_eq!(parsed.minimum_contrast, 4.5);
        assert_eq!(parsed.terminal_padding, 12);
        assert!(parsed.line_height > 1.65 && parsed.line_height < 1.72);
    }

    #[test]
    fn usable_local_ip_filters_tun_fakeip_and_loopback() {
        assert!(!is_usable_local_ip(IpAddr::V4(Ipv4Addr::LOCALHOST)));
        assert!(!is_usable_local_ip(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
        assert!(!is_usable_local_ip(IpAddr::V4(Ipv4Addr::new(198, 18, 0, 1))));
        assert!(!is_usable_local_ip(IpAddr::V4(Ipv4Addr::new(198, 19, 255, 1))));
        assert!(!is_usable_local_ip(IpAddr::V4(Ipv4Addr::new(169, 254, 1, 1))));
        assert!(is_usable_local_ip(IpAddr::V4(Ipv4Addr::new(192, 168, 0, 16))));
        assert!(is_usable_local_ip(IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))));
        assert!(is_usable_local_ip(IpAddr::V4(Ipv4Addr::new(100, 64, 0, 1))));
    }

    #[test]
    fn resolve_access_urls_replaces_unspecified_ip_with_real_address() {
        let bound: SocketAddr = "0.0.0.0:7501".parse().unwrap();
        let urls = resolve_access_urls("0.0.0.0:7501", Some(bound), "/tinc", None);
        assert!(!urls.is_empty());
        for url in &urls {
            assert!(
                !url.contains("0.0.0.0"),
                "unspecified 0.0.0.0 should never be exposed in access URL: {url}"
            );
            assert!(url.ends_with(":7501/tinc/"));
        }

        let display = display_listen_addr("0.0.0.0:7501", Some(bound));
        assert!(!display.contains("0.0.0.0"));
        assert!(display.ends_with(":7501"));

        // 指定具体 IP 时保持原样，public_origin 置顶
        let with_origin = resolve_access_urls(
            "127.0.0.1:7501",
            Some("127.0.0.1:7501".parse().unwrap()),
            "",
            Some("https://tinc.example.com/"),
        );
        assert_eq!(
            with_origin,
            vec![
                "https://tinc.example.com/".to_owned(),
                "http://127.0.0.1:7501/".to_owned()
            ]
        );
    }
}
