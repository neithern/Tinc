//! 网关配置、CLI 参数解析、`base_path` 归一化与配置文件持久化（JSON 格式，零额外解析依赖）。

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use winc_json::{Json, JsonWriter};

use crate::util::{json_bool, json_str};

/// 默认监听地址（仅回环、呼应 Tinc OSC 7501）。
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7501";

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
    "tinc-web — Tinc 浏览器远程网关（桌面伴生 Agent 指挥台）\n\
     \n\
     用法:\n\
       tinc web [选项]\n\
       tinc web passwd [--config <路径>]\n\
     \n\
     选项:\n\
       -l, --listen <ADDR>       监听地址（默认 127.0.0.1:7501）\n\
       -p, --port <PORT>         覆盖监听端口（默认 7501）\n\
           --mode <bridge|daemon> 运行模式（bridge 桌面伴生 / daemon 独立保活）\n\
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
}
