//! 零外部依赖的流式 JSON 构造器（供 ACP JSON-RPC 2.0 请求使用）。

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
}

impl JsonWriter {
    #[inline]
    pub(crate) fn with_capacity(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
            need_comma: false,
        }
    }

    #[inline]
    pub(crate) fn into_string(self) -> String {
        self.buf
    }

    #[inline]
    fn sep(&mut self) {
        if self.need_comma {
            self.buf.push(',');
        }
        self.need_comma = true;
    }

    #[inline]
    fn write_key(&mut self, key: &str) {
        self.sep();
        write_json_str(&mut self.buf, key);
        self.buf.push(':');
    }

    #[inline]
    pub(crate) fn object(&mut self, f: impl FnOnce(&mut Self)) {
        self.sep();
        self.buf.push('{');
        let prev = self.need_comma;
        self.need_comma = false;
        f(self);
        self.buf.push('}');
        self.need_comma = prev;
    }

    #[inline]
    pub(crate) fn array(&mut self, f: impl FnOnce(&mut Self)) {
        self.sep();
        self.buf.push('[');
        let prev = self.need_comma;
        self.need_comma = false;
        f(self);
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
