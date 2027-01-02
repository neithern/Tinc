//! 加密随机数、常量时间比较与 `winc_json` 轻量解析辅助。

use rand_core::{OsRng, RngCore};
use winc_json::Json;

/// 使用操作系统加密随机源生成 `byte_len` 字节的十六进制随机字符串。
pub fn random_hex(byte_len: usize) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut raw = vec![0u8; byte_len];
    OsRng.fill_bytes(&mut raw);
    let mut out = String::with_capacity(byte_len * 2);
    for b in raw {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// 常量时间字节切片比较（防御时序侧信道）。
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// 从 JSON 对象中提取字符串字段。
pub fn json_str<'a>(val: &'a Json, key: &str) -> Option<&'a str> {
    val.get(key).and_then(Json::as_str)
}

/// 从 JSON 对象中提取布尔字段。
pub fn json_bool(val: &Json, key: &str) -> Option<bool> {
    val.get(key).and_then(Json::as_bool)
}
