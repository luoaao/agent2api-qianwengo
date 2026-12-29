//! 通用工具：随机十六进制、URL 编码、Cookie 解析/合并、确定性 utdid。

use std::collections::BTreeMap;

use agent2api_wasm_sdk::{self as sdk, json, Error, Result};

pub fn random_hex(byte_len: usize) -> Result<String> {
    let value = sdk::host("random.bytes", json!({ "length": byte_len }))?;
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(value.as_str().unwrap_or(""))
        .map_err(|_| Error::http(502, "主程序随机数返回格式异常"))?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

pub fn url_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.as_bytes() {
        let b = *byte;
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// 解析 "a=1; b=2" 形式的 Cookie 串为有序 map。
pub fn parse_cookie_pairs(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for part in raw.split(';') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if let Some((key, value)) = part.split_once('=') {
            let key = key.trim();
            if !key.is_empty() {
                map.insert(key.to_string(), value.trim().to_string());
            }
        }
    }
    map
}

/// 把 `Set-Cookie: name=value; Path=...` 合并进 map。
pub fn merge_set_cookies(map: &mut BTreeMap<String, String>, headers: &[&str]) {
    for header in headers {
        let first = header.split(';').next().unwrap_or("").trim();
        if let Some((key, value)) = first.split_once('=') {
            let key = key.trim();
            if !key.is_empty() && !key.eq_ignore_ascii_case("path") {
                map.insert(key.to_string(), value.trim().to_string());
            }
        }
    }
}

pub fn cookie_header(map: &BTreeMap<String, String>) -> String {
    map.iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("; ")
}

pub fn extract_cookie_value(raw: &str, key: &str) -> String {
    parse_cookie_pairs(raw)
        .get(key)
        .cloned()
        .unwrap_or_default()
}

fn fnv1a(seed: u64, text: &str) -> u64 {
    let mut hash = seed;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// 由账号 ticket 派生固定格式的 utdid（同账号每次一致、不同账号不同）。
pub fn utdid_for(cookie: &str) -> String {
    let ticket = extract_cookie_value(cookie, "tongyi_sso_ticket");
    let source = if ticket.is_empty() { cookie } else { ticket.as_str() };
    let h1 = fnv1a(0xcbf29ce484222325, source);
    let h2 = fnv1a(0x9e3779b97f4a7c15, source);
    let hex = format!("{h1:016x}{h2:016x}");
    format!(
        "{}-{}-4{}-8{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[13..16],
        &hex[17..20],
        &hex[20..32]
    )
}

/// 生成标准 UUID v4（客户端原生接口的 session_id / request_id 使用）。
pub fn uuid_v4() -> Result<String> {
    use base64::Engine;
    let value = sdk::host("random.bytes", json!({ "length": 16 }))?;
    let mut bytes = base64::engine::general_purpose::STANDARD
        .decode(value.as_str().unwrap_or(""))
        .map_err(|_| Error::http(502, "主程序随机数返回格式异常"))?;
    if bytes.len() != 16 {
        return Err(Error::http(502, "主程序随机数字节数异常"));
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cookie_roundtrip_and_merge() {
        let mut map = parse_cookie_pairs("a=1; b=hello%20world; empty=");
        merge_set_cookies(&mut map, &["b=new; Path=/; HttpOnly", "c=3; Max-Age=60"]);
        assert_eq!(map.get("b").map(String::as_str), Some("new"));
        assert_eq!(map.get("c").map(String::as_str), Some("3"));
        assert!(cookie_header(&map).contains("a=1"));
    }

    #[test]
    fn utdid_is_stable_and_formatted() {
        let a = utdid_for("tongyi_sso_ticket=abc123; tongyi_sso_ticket_hash=tytk_hash:xx");
        let b = utdid_for("tongyi_sso_ticket=abc123; tongyi_sso_ticket_hash=tytk_hash:yy");
        assert_eq!(a, b);
        assert_eq!(a.len(), 36);
        assert_eq!(a.matches('-').count(), 4);
    }
}
