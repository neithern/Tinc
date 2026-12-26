//! 零中间堆分配的流式 JSON 构造器（供 `tinc-app` IPC/MCP/配置与 `acp-tty` ACP JSON-RPC 共用）。

use std::fmt::Write as _;

/// 将字符串按 RFC 8259 转义并直接写入目标缓冲区（带双引号，零中间分配）。
pub fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// 将字符串按 RFC 8259 转义为带引号的 JSON 字符串。
pub fn json_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    write_json_str(&mut out, s);
    out
}

/// 零中间堆分配的流式 JSON 构造器，直接向预分配 `String` 缓冲区写入对象、数组与标量。
pub struct JsonWriter {
    buf: String,
    need_comma: bool,
    pretty: bool,
    depth: usize,
}

impl JsonWriter {
    #[inline]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
            need_comma: false,
            pretty: false,
            depth: 0,
        }
    }

    /// 构造带 2 空格缩进与换行的格式化 JSON 构造器（用于 `config.json` 等可读配置文件）。
    #[inline]
    pub fn with_capacity_pretty(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
            need_comma: false,
            pretty: true,
            depth: 0,
        }
    }

    #[inline]
    pub fn into_string(mut self) -> String {
        if self.pretty && !self.buf.ends_with('\n') {
            self.buf.push('\n');
        }
        self.buf
    }

    #[inline]
    fn write_indent(&mut self) {
        for _ in 0..self.depth {
            self.buf.push_str("  ");
        }
    }

    #[inline]
    fn sep(&mut self) {
        if self.need_comma {
            self.buf.push(',');
        }
        if self.pretty && self.depth > 0 {
            self.buf.push('\n');
            self.write_indent();
        }
        self.need_comma = true;
    }

    #[inline]
    fn write_key(&mut self, key: &str) {
        self.sep();
        write_json_str(&mut self.buf, key);
        if self.pretty {
            self.buf.push_str(": ");
        } else {
            self.buf.push(':');
        }
    }

    #[inline]
    pub fn object(&mut self, f: impl FnOnce(&mut Self)) {
        self.sep();
        self.buf.push('{');
        let prev = self.need_comma;
        self.need_comma = false;
        self.depth += 1;
        f(self);
        let had_fields = self.need_comma;
        self.depth -= 1;
        if self.pretty && had_fields {
            self.buf.push('\n');
            self.write_indent();
        }
        self.buf.push('}');
        self.need_comma = prev;
    }

    #[inline]
    pub fn array(&mut self, f: impl FnOnce(&mut Self)) {
        self.sep();
        self.buf.push('[');
        let prev = self.need_comma;
        self.need_comma = false;
        self.depth += 1;
        f(self);
        let had_items = self.need_comma;
        self.depth -= 1;
        if self.pretty && had_items {
            self.buf.push('\n');
            self.write_indent();
        }
        self.buf.push(']');
        self.need_comma = prev;
    }

    #[inline]
    pub fn val_str(&mut self, s: &str) {
        self.sep();
        write_json_str(&mut self.buf, s);
    }

    #[inline]
    pub fn val_display(&mut self, v: impl std::fmt::Display) {
        self.sep();
        let _ = write!(self.buf, "{v}");
    }

    #[inline]
    pub fn field_str(&mut self, key: &str, val: &str) {
        self.write_key(key);
        write_json_str(&mut self.buf, val);
    }

    #[inline]
    pub fn field_opt_str(&mut self, key: &str, val: Option<&str>) {
        if let Some(v) = val {
            self.field_str(key, v);
        }
    }

    #[inline]
    pub fn field_bool(&mut self, key: &str, val: bool) {
        self.write_key(key);
        self.buf.push_str(if val { "true" } else { "false" });
    }

    #[inline]
    pub fn field_display(&mut self, key: &str, val: impl std::fmt::Display) {
        self.write_key(key);
        let _ = write!(self.buf, "{val}");
    }

    #[inline]
    pub fn field_opt_display(&mut self, key: &str, val: Option<impl std::fmt::Display>) {
        if let Some(v) = val {
            self.field_display(key, v);
        }
    }

    #[inline]
    pub fn field_opt_display_or_null(
        &mut self,
        key: &str,
        val: Option<impl std::fmt::Display>,
    ) {
        self.write_key(key);
        match val {
            Some(v) => {
                let _ = write!(self.buf, "{v}");
            }
            None => self.buf.push_str("null"),
        }
    }

    #[inline]
    pub fn field_raw(&mut self, key: &str, raw_json: &str) {
        self.write_key(key);
        self.buf.push_str(raw_json);
    }

    #[inline]
    pub fn field_object(&mut self, key: &str, f: impl FnOnce(&mut Self)) {
        self.write_key(key);
        self.buf.push('{');
        let prev = self.need_comma;
        self.need_comma = false;
        self.depth += 1;
        f(self);
        let had_fields = self.need_comma;
        self.depth -= 1;
        if self.pretty && had_fields {
            self.buf.push('\n');
            self.write_indent();
        }
        self.buf.push('}');
        self.need_comma = prev;
    }

    #[inline]
    pub fn field_array(&mut self, key: &str, f: impl FnOnce(&mut Self)) {
        self.write_key(key);
        self.buf.push('[');
        let prev = self.need_comma;
        self.need_comma = false;
        self.depth += 1;
        f(self);
        let had_items = self.need_comma;
        self.depth -= 1;
        if self.pretty && had_items {
            self.buf.push('\n');
            self.write_indent();
        }
        self.buf.push(']');
        self.need_comma = prev;
    }
}
