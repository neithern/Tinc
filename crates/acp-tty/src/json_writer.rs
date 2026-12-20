//! 零外部依赖的流式 JSON 构造器（供 ACP JSON-RPC 2.0 请求与 `acp-tty list --json` 输出使用）。

use std::fmt::Write as _;

fn write_json_str(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// 零中间堆分配的流式 JSON 构造器。
pub(crate) struct JsonWriter {
    buf: String,
    need_comma: bool,
    pretty: bool,
    depth: usize,
}

impl JsonWriter {
    #[inline]
    pub(crate) fn with_capacity(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
            need_comma: false,
            pretty: false,
            depth: 0,
        }
    }

    #[inline]
    pub(crate) fn with_capacity_pretty(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
            need_comma: false,
            pretty: true,
            depth: 0,
        }
    }

    #[inline]
    pub(crate) fn into_string(mut self) -> String {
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
    pub(crate) fn object(&mut self, f: impl FnOnce(&mut Self)) {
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
    pub(crate) fn array(&mut self, f: impl FnOnce(&mut Self)) {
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
    pub(crate) fn val_str(&mut self, s: &str) {
        self.sep();
        write_json_str(&mut self.buf, s);
    }

    #[inline]
    pub(crate) fn field_str(&mut self, key: &str, val: &str) {
        self.write_key(key);
        write_json_str(&mut self.buf, val);
    }

    #[inline]
    pub(crate) fn field_opt_str(&mut self, key: &str, val: Option<&str>) {
        if let Some(v) = val {
            self.field_str(key, v);
        }
    }

    #[inline]
    pub(crate) fn field_bool(&mut self, key: &str, val: bool) {
        self.write_key(key);
        self.buf.push_str(if val { "true" } else { "false" });
    }

    #[inline]
    pub(crate) fn field_display(&mut self, key: &str, val: impl std::fmt::Display) {
        self.write_key(key);
        let _ = write!(self.buf, "{val}");
    }

    #[inline]
    pub(crate) fn field_raw(&mut self, key: &str, raw_json: &str) {
        self.write_key(key);
        self.buf.push_str(raw_json);
    }

    #[inline]
    pub(crate) fn field_object(&mut self, key: &str, f: impl FnOnce(&mut Self)) {
        self.write_key(key);
        let prev = self.need_comma;
        self.need_comma = false;
        self.object(f);
        self.need_comma = prev;
    }

    #[inline]
    pub(crate) fn field_array(&mut self, key: &str, f: impl FnOnce(&mut Self)) {
        self.write_key(key);
        let prev = self.need_comma;
        self.need_comma = false;
        self.array(f);
        self.need_comma = prev;
    }
}
