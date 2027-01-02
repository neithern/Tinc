//! `tinc pty-daemon` Unix Domain Socket 外层协议信封与控制帧编解码。
//!
//! 线格式（大端长度前缀，无歧义分隔）：
//! ```text
//! [u8 frame_type][u32_be payload_len][payload (payload_len bytes)]
//! ```
//! - [`FRAME_PTY`] (`0x01`)：原样透传 `winc_pty::protocol::Message` 编码字节流（零侵入上游）；
//! - [`FRAME_CTRL`] (`0x02`)：Tinc 会话管理控制帧（零额外外部依赖的紧凑二进制编解码）。

use std::fmt;
use std::path::PathBuf;

use winc_pty::protocol::{IDLE_BUFFER, Message};

/// 外层守护进程协议版本。
///
/// v2：`Detach` / `Kill` / `PruneDetached` 请求携带 `request_id`，`Ack` 原样回显，
/// 防止超时后迟到的旧 Ack 被下一次等待误消费。
/// v3：`Hello` / `HelloAck` 与 `Attach` / `AttachResult` 同样携带并回显 `request_id`，
/// 防止迟到的旧握手/附加响应满足后续等待。
/// v4：新增 `ReleaseClient`（窗口关闭/应用退出单帧移交保活清单并清理其余会话）与
/// `ReconcileDetached`（启动后对账并清理未认领的空闲/已退出孤儿会话）。
/// v5：`AttachResult` 改为结构化 `AttachError` 错误码，不再依赖字符串原因。
/// v6：`Attach` 新增 `AttachRole`（`Desktop` / `Secondary` / `Observer`）并支持多客户端并发订阅，
/// 采用「桌面窗口尺寸优先」仲裁与 `O(1)` 内存背压自愈追平。
pub const PROTOCOL_VERSION: u32 = 6;
/// `FromHelper::Process.name` 中携带本机提权（`uid == 0`）状态的轻量向后兼容后缀标记。
const ELEVATED_ROOT_MARKER: &str = "\0root";

/// 将前台进程短名与本机 `root` 提权状态编码为 `FromHelper::Process.name` 字符串。
pub fn encode_process_name(name: &str, elevated_root: bool) -> String {
    if elevated_root {
        let mut out = String::with_capacity(name.len() + ELEVATED_ROOT_MARKER.len());
        out.push_str(name);
        out.push_str(ELEVATED_ROOT_MARKER);
        out
    } else {
        name.to_owned()
    }
}

/// 从 `FromHelper::Process.name` 解码 `(clean_process_name, elevated_root)`。
pub fn decode_process_name(raw: &str) -> (&str, bool) {
    match raw.strip_suffix(ELEVATED_ROOT_MARKER) {
        Some(name) => (name, true),
        None => (raw, false),
    }
}

/// 帧类型：透传 `winc_pty::protocol` 消息（`ToHelper` / `FromHelper`）。
pub const FRAME_PTY: u8 = 0x01;
/// 帧类型：Tinc 会话管理控制帧（`CtrlRequest` / `CtrlResponse`）。
pub const FRAME_CTRL: u8 = 0x02;
/// `FRAME_PTY` 最大载荷长度（对齐 `winc_pty::protocol::MAX_MESSAGE` = 64 MiB）。
pub const MAX_PTY_FRAME_LEN: usize = 64 << 20;
/// `FRAME_CTRL` 最大载荷长度（1 MiB）。
pub const MAX_CTRL_FRAME_LEN: usize = 1 << 20;
/// 帧头固定长度：`1 B` 类型 + `4 B` 大端长度。
const FRAME_HEADER_LEN: usize = 5;

/// 控制请求类型号。
mod req_tag {
    pub const HELLO: u8 = 1;
    pub const LIST_SESSIONS: u8 = 2;
    pub const ATTACH: u8 = 3;
    pub const DETACH: u8 = 4;
    pub const KILL: u8 = 5;
    pub const PRUNE_DETACHED: u8 = 6;
    pub const RELEASE_CLIENT: u8 = 7;
    pub const RECONCILE_DETACHED: u8 = 8;
}

/// 控制响应类型号。
mod resp_tag {
    pub const HELLO_ACK: u8 = 1;
    pub const SESSION_LIST: u8 = 2;
    pub const ATTACH_RESULT: u8 = 3;
    pub const ACK: u8 = 4;
    pub const SESSION_CREATED: u8 = 5;
}

/// 协议编解码错误。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolError(pub &'static str);

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pty-daemon protocol error: {}", self.0)
    }
}

impl std::error::Error for ProtocolError {}

/// 客户端附加到会话时的角色与尺寸仲裁优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum AttachRole {
    /// 桌面 GUI 客户端（最高尺寸控制权：只要存在桌面订阅者，PTY 行列数由桌面决定）。
    #[default]
    Desktop = 0,
    /// 伴生/无头交互客户端（如 `tinc-web`）：无桌面订阅者时可读写并调整尺寸；有桌面订阅者在场时可读写但不改写 PTY 尺寸。
    Secondary = 1,
    /// 只读观察者：仅接收输出帧与事件，忽略输入与尺寸调整。
    Observer = 2,
}

impl AttachRole {
    pub const fn code(self) -> u8 {
        self as u8
    }

    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Desktop),
            1 => Some(Self::Secondary),
            2 => Some(Self::Observer),
            _ => None,
        }
    }
}

/// 客户端发往守护进程的控制请求。
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CtrlRequest {
    /// 版本握手（携带客户端默认角色，供 `Spawn` 继承并参与「桌面窗口尺寸优先」仲裁）。
    Hello {
        protocol_ver: u32,
        request_id: u32,
        default_role: AttachRole,
    },
    /// 查询所有受管会话。
    ListSessions,
    /// 将指定会话附加到当前窗口的 `tab` 编号并同步终端尺寸。
    Attach {
        request_id: u32,
        session_id: String,
        tab: u16,
        cols: u16,
        rows: u16,
        pixel_w: u16,
        pixel_h: u16,
        role: AttachRole,
    },
    /// 仅断开当前窗口对指定会话的附加，保留后台终端进程存活。
    Detach { session_id: String, request_id: u32 },
    /// 彻底终止指定会话及其终端进程。
    Kill { session_id: String, request_id: u32 },
    /// 清理所有已退出且未附加的孤儿会话。
    PruneDetached { request_id: u32 },
    /// 窗口关闭或应用退出时单帧结算当前客户端持有的全部会话：
    /// 在 `keep_sessions` 内的分离转入后台保活，其余（含尚未消费 `SessionCreated` 的在途会话）立即终止。
    ReleaseClient {
        request_id: u32,
        keep_sessions: Vec<String>,
    },
    /// 启动恢复对账：检查所有未附加会话，保留 `keep_sessions` 中的会话，
    /// 并回收其余已退出或空闲会话（`kill_busy_unclaimed` 为真时一并回收未认领活跃会话）。
    ReconcileDetached {
        request_id: u32,
        keep_sessions: Vec<String>,
        kill_busy_unclaimed: bool,
    },
}

/// 单个受管终端会话摘要。
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct SessionInfo {
    pub session_id: String,
    pub pid: u32,
    pub attached: bool,
    pub title: String,
    pub cwd: String,
    pub cols: u16,
    pub rows: u16,
}

/// Attach 被拒绝的结构化错误码。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AttachError {
    /// 会话不存在。
    SessionNotFound = 1,
    /// 会话正在关闭。
    SessionClosing = 2,
    /// 会话已附加到另一个客户端。
    AlreadyAttached = 3,
}

impl AttachError {
    pub const fn code(self) -> u8 {
        self as u8
    }

    pub const fn from_code(code: u8) -> Option<Self> {
        match code {
            1 => Some(Self::SessionNotFound),
            2 => Some(Self::SessionClosing),
            3 => Some(Self::AlreadyAttached),
            _ => None,
        }
    }
}

/// 守护进程返回给客户端的控制响应。
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub enum CtrlResponse {
    /// 握手响应。
    HelloAck {
        request_id: u32,
        pid: u32,
        session_count: usize,
    },
    /// 当前所有受管会话列表。
    SessionList(Vec<SessionInfo>),
    /// 附加会话结果。
    AttachResult {
        request_id: u32,
        session_id: String,
        result: Result<(), AttachError>,
    },
    /// 通用确认响应；`request_id` 回显请求 ID，防止超时后的旧 Ack 被下一次等待误消费。
    Ack {
        request_id: u32,
        ok: bool,
        reason: Option<String>,
    },
    /// 新会话创建通知（返回 `tab -> session_id` 映射供客户端持久化）。
    SessionCreated { tab: u16, session_id: String },
}

/// 解帧后的原始外层帧。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawFrame {
    /// 透传的 `winc_pty::protocol` 完整字节帧。
    Pty(Vec<u8>),
    /// Tinc 控制帧载荷。
    Ctrl(Vec<u8>),
}

/// 返回守护进程运行时目录：`$TMPDIR/tinc-pty-<uid>`。
#[allow(dead_code)]
pub fn daemon_runtime_dir() -> PathBuf {
    #[cfg(unix)]
    let uid = {
        // SAFETY: `geteuid` 为无参数只读 POSIX 系统调用，无内存安全前提。
        #[allow(unsafe_code)]
        unsafe {
            libc::geteuid()
        }
    };
    #[cfg(not(unix))]
    let uid = 0u32;
    std::env::temp_dir().join(format!("tinc-pty-{uid}"))
}

/// 返回指定 PID 守护进程监听的 Unix Domain Socket 路径：`daemon-v<version>-<pid>.sock`。
#[allow(dead_code)]
pub fn daemon_socket_path(pid: u32) -> PathBuf {
    daemon_runtime_dir().join(format!("daemon-v{PROTOCOL_VERSION}-{pid}.sock"))
}

/// 返回当前活跃守护进程指针文件路径：`active-v<version>.path`。
#[allow(dead_code)]
pub fn active_pointer_path() -> PathBuf {
    daemon_runtime_dir().join(format!("active-v{PROTOCOL_VERSION}.path"))
}

fn max_len_for(frame_type: u8) -> Result<usize, ProtocolError> {
    match frame_type {
        FRAME_PTY => Ok(MAX_PTY_FRAME_LEN),
        FRAME_CTRL => Ok(MAX_CTRL_FRAME_LEN),
        _ => Err(ProtocolError("unknown frame type")),
    }
}

/// 将指定类型与载荷封装为外层协议帧追加到 `out`。
pub fn encode_frame(
    frame_type: u8,
    payload: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), ProtocolError> {
    let limit = max_len_for(frame_type)?;
    if payload.is_empty() || payload.len() > limit {
        return Err(ProtocolError("invalid frame payload length"));
    }
    let len_u32 =
        u32::try_from(payload.len()).map_err(|_| ProtocolError("frame length overflow"))?;
    out.reserve(FRAME_HEADER_LEN + payload.len());
    out.push(frame_type);
    out.extend_from_slice(&len_u32.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

/// 直接复用 `winc_pty::protocol::Message::encode` 将上游消息封装为 `FRAME_PTY` 帧。
pub fn encode_pty_message<M: Message>(msg: &M, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    let mut inner = Vec::new();
    msg.encode(&mut inner);
    encode_frame(FRAME_PTY, &inner, out)
}

/// 直接复用 `winc_pty::protocol::Message::decode` 从 `FRAME_PTY` 载荷解码上游消息。
pub fn decode_pty_message<M: Message>(payload: &[u8]) -> Result<M, ProtocolError> {
    let Some(head) = payload.first_chunk::<4>() else {
        return Err(ProtocolError("truncated pty frame header"));
    };
    let inner_len = u32::from_le_bytes(*head) as usize;
    if inner_len == 0 || inner_len != payload.len() - 4 {
        return Err(ProtocolError("mismatched inner pty frame length"));
    }
    M::decode(&payload[4..]).map_err(|_| ProtocolError("invalid winc-pty message"))
}

/// 流式外层帧解码器（支持粘包、拆包与超长/非法帧即时拒绝）。
#[derive(Debug, Default)]
pub struct FrameDecoder {
    buf: Vec<u8>,
    start: usize,
}

impl FrameDecoder {
    /// 追加从 socket 读取到的字节片段。
    pub fn push(&mut self, bytes: &[u8]) {
        if self.start > 0 && self.start == self.buf.len() {
            self.buf.clear();
            self.start = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    /// 尝试取出下一条完整外层帧；字节尚不足一条时返回 `Ok(None)`。
    pub fn next_frame(&mut self) -> Result<Option<RawFrame>, ProtocolError> {
        let rest = &self.buf[self.start..];
        if rest.len() < FRAME_HEADER_LEN {
            return Ok(None);
        }
        let frame_type = rest[0];
        let limit = max_len_for(frame_type)?;
        let len = u32::from_be_bytes([rest[1], rest[2], rest[3], rest[4]]) as usize;
        if len == 0 || len > limit {
            return Err(ProtocolError("frame payload length out of bounds"));
        }
        let Some(body) = rest.get(FRAME_HEADER_LEN..FRAME_HEADER_LEN + len) else {
            return Ok(None);
        };
        let payload = body.to_vec();
        self.start += FRAME_HEADER_LEN + len;

        if self.start > self.buf.len() / 2 {
            self.buf.drain(..self.start);
            self.start = 0;
            if self.buf.is_empty() && self.buf.capacity() > IDLE_BUFFER {
                self.buf.shrink_to(IDLE_BUFFER);
            }
        }
        match frame_type {
            FRAME_PTY => Ok(Some(RawFrame::Pty(payload))),
            FRAME_CTRL => Ok(Some(RawFrame::Ctrl(payload))),
            _ => Err(ProtocolError("unknown frame type")),
        }
    }
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn put_str(out: &mut Vec<u8>, s: &str) -> Result<(), ProtocolError> {
    let len = u32::try_from(s.len()).map_err(|_| ProtocolError("string too long"))?;
    put_u32(out, len);
    out.extend_from_slice(s.as_bytes());
    Ok(())
}

fn put_opt_str(out: &mut Vec<u8>, s: Option<&str>) -> Result<(), ProtocolError> {
    match s {
        Some(v) => {
            out.push(1);
            put_str(out, v)
        }
        None => {
            out.push(0);
            Ok(())
        }
    }
}

fn put_str_list(out: &mut Vec<u8>, items: &[String]) -> Result<(), ProtocolError> {
    let count = u32::try_from(items.len()).map_err(|_| ProtocolError("string list overflow"))?;
    put_u32(out, count);
    for item in items {
        put_str(out, item)?;
    }
    Ok(())
}

struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], ProtocolError> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(ProtocolError("reader offset overflow"))?;
        let slice = self
            .data
            .get(self.pos..end)
            .ok_or(ProtocolError("unexpected end of control frame"))?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, ProtocolError> {
        Ok(self.take(1)?[0])
    }

    fn bool(&mut self) -> Result<bool, ProtocolError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ProtocolError("invalid boolean byte")),
        }
    }

    fn u16(&mut self) -> Result<u16, ProtocolError> {
        let b = self.take(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }

    fn u32(&mut self) -> Result<u32, ProtocolError> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    fn string(&mut self) -> Result<String, ProtocolError> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| ProtocolError("invalid utf-8 in control frame"))
    }

    fn opt_string(&mut self) -> Result<Option<String>, ProtocolError> {
        if self.bool()? {
            Ok(Some(self.string()?))
        } else {
            Ok(None)
        }
    }

    fn string_list(&mut self) -> Result<Vec<String>, ProtocolError> {
        let count = self.u32()? as usize;
        if count > 65_536 {
            return Err(ProtocolError("string list count too large"));
        }
        let mut items = Vec::with_capacity(count.min(256));
        for _ in 0..count {
            items.push(self.string()?);
        }
        Ok(items)
    }

    fn finish(self) -> Result<(), ProtocolError> {
        if self.pos == self.data.len() {
            Ok(())
        } else {
            Err(ProtocolError("trailing bytes in control frame"))
        }
    }
}

/// 将 [`CtrlRequest`] 编码为 `FRAME_CTRL` 外层帧追加到 `out`。
pub fn encode_ctrl_request(req: &CtrlRequest, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    let mut payload = Vec::with_capacity(64);
    match req {
        CtrlRequest::Hello {
            protocol_ver,
            request_id,
            default_role,
        } => {
            payload.push(req_tag::HELLO);
            put_u32(&mut payload, *protocol_ver);
            put_u32(&mut payload, *request_id);
            payload.push(default_role.code());
        }
        CtrlRequest::ListSessions => {
            payload.push(req_tag::LIST_SESSIONS);
        }
        CtrlRequest::Attach {
            request_id,
            session_id,
            tab,
            cols,
            rows,
            pixel_w,
            pixel_h,
            role,
        } => {
            payload.push(req_tag::ATTACH);
            put_u32(&mut payload, *request_id);
            put_str(&mut payload, session_id)?;
            put_u16(&mut payload, *tab);
            put_u16(&mut payload, *cols);
            put_u16(&mut payload, *rows);
            put_u16(&mut payload, *pixel_w);
            put_u16(&mut payload, *pixel_h);
            payload.push(role.code());
        }
        CtrlRequest::Detach {
            session_id,
            request_id,
        } => {
            payload.push(req_tag::DETACH);
            put_str(&mut payload, session_id)?;
            put_u32(&mut payload, *request_id);
        }
        CtrlRequest::Kill {
            session_id,
            request_id,
        } => {
            payload.push(req_tag::KILL);
            put_str(&mut payload, session_id)?;
            put_u32(&mut payload, *request_id);
        }
        CtrlRequest::PruneDetached { request_id } => {
            payload.push(req_tag::PRUNE_DETACHED);
            put_u32(&mut payload, *request_id);
        }
        CtrlRequest::ReleaseClient {
            request_id,
            keep_sessions,
        } => {
            payload.push(req_tag::RELEASE_CLIENT);
            put_u32(&mut payload, *request_id);
            put_str_list(&mut payload, keep_sessions)?;
        }
        CtrlRequest::ReconcileDetached {
            request_id,
            keep_sessions,
            kill_busy_unclaimed,
        } => {
            payload.push(req_tag::RECONCILE_DETACHED);
            put_u32(&mut payload, *request_id);
            put_str_list(&mut payload, keep_sessions)?;
            payload.push(u8::from(*kill_busy_unclaimed));
        }
    }
    encode_frame(FRAME_CTRL, &payload, out)
}

/// 从 `FRAME_CTRL` 载荷解码 [`CtrlRequest`]。
#[allow(dead_code)]
pub fn decode_ctrl_request(payload: &[u8]) -> Result<CtrlRequest, ProtocolError> {
    let mut r = BinReader::new(payload);
    let req = match r.u8()? {
        req_tag::HELLO => CtrlRequest::Hello {
            protocol_ver: r.u32()?,
            request_id: r.u32()?,
            default_role: AttachRole::from_code(r.u8()?)
                .ok_or(ProtocolError("unknown attach role code"))?,
        },
        req_tag::LIST_SESSIONS => CtrlRequest::ListSessions,
        req_tag::ATTACH => CtrlRequest::Attach {
            request_id: r.u32()?,
            session_id: r.string()?,
            tab: r.u16()?,
            cols: r.u16()?,
            rows: r.u16()?,
            pixel_w: r.u16()?,
            pixel_h: r.u16()?,
            role: AttachRole::from_code(r.u8()?)
                .ok_or(ProtocolError("unknown attach role code"))?,
        },
        req_tag::DETACH => CtrlRequest::Detach {
            session_id: r.string()?,
            request_id: r.u32()?,
        },
        req_tag::KILL => CtrlRequest::Kill {
            session_id: r.string()?,
            request_id: r.u32()?,
        },
        req_tag::PRUNE_DETACHED => CtrlRequest::PruneDetached {
            request_id: r.u32()?,
        },
        req_tag::RELEASE_CLIENT => CtrlRequest::ReleaseClient {
            request_id: r.u32()?,
            keep_sessions: r.string_list()?,
        },
        req_tag::RECONCILE_DETACHED => CtrlRequest::ReconcileDetached {
            request_id: r.u32()?,
            keep_sessions: r.string_list()?,
            kill_busy_unclaimed: r.bool()?,
        },
        _ => return Err(ProtocolError("unknown control request tag")),
    };
    r.finish()?;
    Ok(req)
}

/// 将 [`CtrlResponse`] 编码为 `FRAME_CTRL` 外层帧追加到 `out`。
#[allow(dead_code)]
pub fn encode_ctrl_response(resp: &CtrlResponse, out: &mut Vec<u8>) -> Result<(), ProtocolError> {
    let mut payload = Vec::with_capacity(64);
    match resp {
        CtrlResponse::HelloAck {
            request_id,
            pid,
            session_count,
        } => {
            payload.push(resp_tag::HELLO_ACK);
            put_u32(&mut payload, *request_id);
            put_u32(&mut payload, *pid);
            let count = u32::try_from(*session_count)
                .map_err(|_| ProtocolError("session count overflow"))?;
            put_u32(&mut payload, count);
        }
        CtrlResponse::SessionList(items) => {
            payload.push(resp_tag::SESSION_LIST);
            let count =
                u32::try_from(items.len()).map_err(|_| ProtocolError("session list overflow"))?;
            put_u32(&mut payload, count);
            for item in items {
                put_str(&mut payload, &item.session_id)?;
                put_u32(&mut payload, item.pid);
                payload.push(u8::from(item.attached));
                put_str(&mut payload, &item.title)?;
                put_str(&mut payload, &item.cwd)?;
                put_u16(&mut payload, item.cols);
                put_u16(&mut payload, item.rows);
            }
        }
        CtrlResponse::AttachResult {
            request_id,
            session_id,
            result,
        } => {
            payload.push(resp_tag::ATTACH_RESULT);
            put_u32(&mut payload, *request_id);
            put_str(&mut payload, session_id)?;
            payload.push(match result {
                Ok(()) => 0,
                Err(err) => err.code(),
            });
        }
        CtrlResponse::Ack {
            request_id,
            ok,
            reason,
        } => {
            payload.push(resp_tag::ACK);
            put_u32(&mut payload, *request_id);
            payload.push(u8::from(*ok));
            put_opt_str(&mut payload, reason.as_deref())?;
        }
        CtrlResponse::SessionCreated { tab, session_id } => {
            payload.push(resp_tag::SESSION_CREATED);
            put_u16(&mut payload, *tab);
            put_str(&mut payload, session_id)?;
        }
    }
    encode_frame(FRAME_CTRL, &payload, out)
}

/// 从 `FRAME_CTRL` 载荷解码 [`CtrlResponse`]。
pub fn decode_ctrl_response(payload: &[u8]) -> Result<CtrlResponse, ProtocolError> {
    let mut r = BinReader::new(payload);
    let resp = match r.u8()? {
        resp_tag::HELLO_ACK => CtrlResponse::HelloAck {
            request_id: r.u32()?,
            pid: r.u32()?,
            session_count: r.u32()? as usize,
        },
        resp_tag::SESSION_LIST => {
            let count = r.u32()? as usize;
            if count > 65_536 {
                return Err(ProtocolError("session list count too large"));
            }
            let mut items = Vec::with_capacity(count.min(256));
            for _ in 0..count {
                items.push(SessionInfo {
                    session_id: r.string()?,
                    pid: r.u32()?,
                    attached: r.bool()?,
                    title: r.string()?,
                    cwd: r.string()?,
                    cols: r.u16()?,
                    rows: r.u16()?,
                });
            }
            CtrlResponse::SessionList(items)
        }
        resp_tag::ATTACH_RESULT => {
            let request_id = r.u32()?;
            let session_id = r.string()?;
            let code = r.u8()?;
            let result = if code == 0 {
                Ok(())
            } else {
                Err(AttachError::from_code(code)
                    .ok_or(ProtocolError("unknown attach error code"))?)
            };
            CtrlResponse::AttachResult {
                request_id,
                session_id,
                result,
            }
        }
        resp_tag::ACK => CtrlResponse::Ack {
            request_id: r.u32()?,
            ok: r.bool()?,
            reason: r.opt_string()?,
        },
        resp_tag::SESSION_CREATED => CtrlResponse::SessionCreated {
            tab: r.u16()?,
            session_id: r.string()?,
        },
        _ => return Err(ProtocolError("unknown control response tag")),
    };
    r.finish()?;
    Ok(resp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use winc_pty::protocol::{FromHelper, MAGIC, Size, ToHelper, VERSION};

    #[test]
    fn frame_pty_roundtrips_to_helper_and_from_helper() {
        let mut wire = Vec::new();
        let req = ToHelper::Resize {
            tab: 7,
            size: Size {
                cols: 120,
                rows: 40,
                width: 1080,
                height: 720,
            },
        };
        let resp = FromHelper::Hello {
            magic: MAGIC,
            version: VERSION,
            build: "tinc-test".to_owned(),
        };
        encode_pty_message(&req, &mut wire).unwrap();
        encode_pty_message(&resp, &mut wire).unwrap();

        let mut dec = FrameDecoder::default();
        dec.push(&wire);
        let RawFrame::Pty(p1) = dec.next_frame().unwrap().unwrap() else {
            panic!("expected pty frame");
        };
        let RawFrame::Pty(p2) = dec.next_frame().unwrap().unwrap() else {
            panic!("expected pty frame");
        };
        assert!(dec.next_frame().unwrap().is_none());
        assert_eq!(decode_pty_message::<ToHelper>(&p1).unwrap(), req);
        assert_eq!(decode_pty_message::<FromHelper>(&p2).unwrap(), resp);
    }

    #[test]
    fn ctrl_requests_and_responses_roundtrip_all_variants() {
        let requests = [
            CtrlRequest::Hello {
                protocol_ver: PROTOCOL_VERSION,
                request_id: 1,
                default_role: AttachRole::Desktop,
            },
            CtrlRequest::ListSessions,
            CtrlRequest::Attach {
                request_id: 2,
                session_id: "sess-01".to_owned(),
                tab: 3,
                cols: 100,
                rows: 32,
                pixel_w: 900,
                pixel_h: 576,
                role: AttachRole::Secondary,
            },
            CtrlRequest::Detach {
                session_id: "sess-01".to_owned(),
                request_id: 41,
            },
            CtrlRequest::Kill {
                session_id: "sess-02".to_owned(),
                request_id: 42,
            },
            CtrlRequest::PruneDetached { request_id: 43 },
            CtrlRequest::ReleaseClient {
                request_id: 44,
                keep_sessions: vec!["sess-01".to_owned(), "sess-03".to_owned()],
            },
            CtrlRequest::ReconcileDetached {
                request_id: 45,
                keep_sessions: vec!["sess-01".to_owned()],
                kill_busy_unclaimed: false,
            },
        ];
        for req in &requests {
            let mut wire = Vec::new();
            encode_ctrl_request(req, &mut wire).unwrap();
            let mut dec = FrameDecoder::default();
            dec.push(&wire);
            let RawFrame::Ctrl(payload) = dec.next_frame().unwrap().unwrap() else {
                panic!("expected ctrl frame");
            };
            assert_eq!(&decode_ctrl_request(&payload).unwrap(), req);
        }

        let responses = [
            CtrlResponse::HelloAck {
                request_id: 3,
                pid: 4242,
                session_count: 2,
            },
            CtrlResponse::SessionList(vec![
                SessionInfo {
                    session_id: "s1".to_owned(),
                    pid: 1001,
                    attached: true,
                    title: "zsh — 项目".to_owned(),
                    cwd: "/Users/nanling/Projects/Tinc".to_owned(),
                    cols: 120,
                    rows: 36,
                },
                SessionInfo {
                    session_id: "s2".to_owned(),
                    pid: 1002,
                    attached: false,
                    title: String::new(),
                    cwd: "/tmp".to_owned(),
                    cols: 80,
                    rows: 24,
                },
            ]),
            CtrlResponse::AttachResult {
                request_id: 4,
                session_id: "s1".to_owned(),
                result: Err(AttachError::SessionNotFound),
            },
            CtrlResponse::AttachResult {
                request_id: 6,
                session_id: "s1".to_owned(),
                result: Err(AttachError::SessionClosing),
            },
            CtrlResponse::AttachResult {
                request_id: 7,
                session_id: "s1".to_owned(),
                result: Err(AttachError::AlreadyAttached),
            },
            CtrlResponse::AttachResult {
                request_id: 5,
                session_id: "s1".to_owned(),
                result: Ok(()),
            },
            CtrlResponse::Ack {
                request_id: 44,
                ok: true,
                reason: None,
            },
            CtrlResponse::Ack {
                request_id: 45,
                ok: false,
                reason: Some("permission denied".to_owned()),
            },
            CtrlResponse::SessionCreated {
                tab: 4,
                session_id: "s-4242-1".to_owned(),
            },
        ];
        for resp in &responses {
            let mut wire = Vec::new();
            encode_ctrl_response(resp, &mut wire).unwrap();
            let mut dec = FrameDecoder::default();
            dec.push(&wire);
            let RawFrame::Ctrl(payload) = dec.next_frame().unwrap().unwrap() else {
                panic!("expected ctrl frame");
            };
            assert_eq!(&decode_ctrl_response(&payload).unwrap(), resp);
        }
    }

    #[test]
    fn frame_decoder_handles_coalesced_and_byte_by_byte_streaming() {
        let mut wire = Vec::new();
        encode_ctrl_request(&CtrlRequest::ListSessions, &mut wire).unwrap();
        encode_pty_message(&ToHelper::Clear { tab: 9 }, &mut wire).unwrap();
        encode_ctrl_response(
            &CtrlResponse::Ack {
                request_id: 46,
                ok: true,
                reason: None,
            },
            &mut wire,
        )
        .unwrap();

        let mut dec = FrameDecoder::default();
        let mut frames = Vec::new();
        for chunk in wire.chunks(1) {
            dec.push(chunk);
            while let Some(frame) = dec.next_frame().unwrap() {
                frames.push(frame);
            }
        }
        assert_eq!(frames.len(), 3);
        assert!(matches!(frames[0], RawFrame::Ctrl(_)));
        assert!(matches!(frames[1], RawFrame::Pty(_)));
        assert!(matches!(frames[2], RawFrame::Ctrl(_)));
    }

    #[test]
    fn frame_decoder_rejects_unknown_type_and_oversized_frames() {
        // 非法帧类型
        let mut dec = FrameDecoder::default();
        dec.push(&[0xFF, 0, 0, 0, 1, 0]);
        assert!(dec.next_frame().is_err());

        // 控制帧超过 1 MiB 上限
        let mut dec = FrameDecoder::default();
        let too_big = (MAX_CTRL_FRAME_LEN as u32) + 1;
        let mut hdr = vec![FRAME_CTRL];
        hdr.extend_from_slice(&too_big.to_be_bytes());
        dec.push(&hdr);
        assert!(dec.next_frame().is_err());

        // PTY 帧超过 64 MiB 上限
        let mut dec = FrameDecoder::default();
        let too_big_pty = (MAX_PTY_FRAME_LEN as u32) + 1;
        let mut hdr = vec![FRAME_PTY];
        hdr.extend_from_slice(&too_big_pty.to_be_bytes());
        dec.push(&hdr);
        assert!(dec.next_frame().is_err());

        // 零长度帧拒绝
        let mut dec = FrameDecoder::default();
        dec.push(&[FRAME_CTRL, 0, 0, 0, 0]);
        assert!(dec.next_frame().is_err());

        // 控制帧尾部多余字节拒绝
        assert!(decode_ctrl_request(&[req_tag::LIST_SESSIONS, 0xAA]).is_err());
    }

    #[test]
    fn socket_paths_include_protocol_version_and_pid() {
        let sock = daemon_socket_path(12345);
        assert!(sock.ends_with(format!("daemon-v{PROTOCOL_VERSION}-12345.sock")));
        assert!(active_pointer_path().ends_with(format!("active-v{PROTOCOL_VERSION}.path")));
    }

    #[test]
    fn process_name_encodes_and_decodes_elevated_root_marker() {
        let normal = encode_process_name("zsh", false);
        assert_eq!(decode_process_name(&normal), ("zsh", false));

        let elevated = encode_process_name("zsh", true);
        assert_eq!(decode_process_name(&elevated), ("zsh", true));

        assert_eq!(decode_process_name("sudo"), ("sudo", false));
    }
}
