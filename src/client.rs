//! HTTP 客户端：精确四个域名（passport / chat2 / chat2-api / member）。
//! 已实测：千问Go 聊天 SSE 与详情查询只需 Cookie（tongyi_sso_ticket + tongyi_sso_ticket_hash），
//! 不带任何 `clt-acs` / baxia 签名头即返回 HTTP 200。

use agent2api_wasm_sdk::{http, json, Error, Result, Value};

use super::{errors, util};

pub const UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
pub const CHAT2_ORIGIN: &str = "https://chat2.qianwen.com";
pub const CHAT2_API_ORIGIN: &str = "https://chat2-api.qianwen.com";
pub const MEMBER_ORIGIN: &str = "https://member.qianwen.com";
pub const LOGIN_PAGE: &str = "https://passport.qianwen.com/havanaone/login/login.htm?lang=zh_CN&bizEntrance=qianwen_unified_login&bizName=tongyi";
pub const SEND_SMS_URL: &str = "https://passport.qianwen.com/havanaone/loginLegacy/sms/sendSms.do?bizEntrance=qianwen_unified_login&bizName=tongyi";
pub const SMS_LOGIN_URL: &str = "https://passport.qianwen.com/havanaone/loginLegacy/sms/login.do?bizEntrance=qianwen_unified_login&bizName=tongyi";

pub fn common_query(biz_id: &str, cookie: &str, nonce: &str, timestamp_ms: i64) -> String {
    let ut = util::utdid_for(cookie);
    format!(
        "biz_id={}&fe_version=1.0.0&chat_client=h5&device=pc&fr=pc&pr=qwen&ut={}&la=zh-CN&tz=Asia%2FShanghai&wv=4.20.6&tq=SD&ve=4.20.6&nonce={}&timestamp={}",
        util::url_encode(biz_id),
        util::url_encode(&ut),
        util::url_encode(nonce),
        timestamp_ms
    )
}

pub fn base_headers(cookie: &str, xsrf: &str) -> Value {
    let mut headers = json!({
        "Cookie": cookie,
        "User-Agent": UA,
        "Accept": "application/json, text/plain, */*",
        "x-platform": "pc_tongyi",
        "Origin": "https://www.qianwen.com",
        "Referer": "https://www.qianwen.com/chat/workbench"
    });
    if !xsrf.is_empty() {
        headers["x-xsrf-token"] = json!(xsrf);
    }
    headers
}

pub fn get_json(cookie: &str, xsrf: &str, url: &str, timeout_ms: u64, op: &str) -> Result<Value> {
    let headers = base_headers(cookie, xsrf);
    let response = http::open_timeout("GET", url, headers, None, timeout_ms)?;
    let status = response.status;
    let bytes = response.bytes(8 * 1024 * 1024)?;
    if !(200..300).contains(&status) {
        let mut error = errors::from_bytes(status, &bytes);
        error.message = format!("{op}失败：{}", error.message);
        return Err(error);
    }
    let payload: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Error::http(502, format!("{op}返回的不是合法 JSON")))?;
    if payload["success"] == false {
        return Err(errors::http_error(200, &payload));
    }
    Ok(payload)
}

pub fn passport_headers(initial_cookies: &str) -> Value {
    let mut h = json!({
        "User-Agent": UA,
        "Accept": "application/json, text/plain, */*",
        "Content-Type": "application/x-www-form-urlencoded",
        "Referer": LOGIN_PAGE,
        "Origin": "https://passport.qianwen.com"
    });
    if !initial_cookies.is_empty() {
        h["Cookie"] = json!(initial_cookies);
        let xsrf = xsrf_of(initial_cookies);
        if !xsrf.is_empty() {
            h["x-xsrf-token"] = json!(xsrf);
        }
    }
    h
}

/// 初始访问登录页，收集初始 Cookie（XSRF-TOKEN 等）。
pub fn passport_init_cookies() -> Result<String> {
    let headers = json!({
        "User-Agent": UA,
        "Accept": "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"
    });
    let response = http::open_timeout("GET", LOGIN_PAGE, headers, None, 30_000)?;
    let mut map = util::parse_cookie_pairs("");
    let values = response.header_values("set-cookie");
    util::merge_set_cookies(&mut map, &values);
    Ok(util::cookie_header(&map))
}

pub fn post_form(url: &str, cookies: &str, params: &[(String, String)], timeout_ms: u64, op: &str) -> Result<(Value, Vec<String>)> {
    let body = params
        .iter()
        .map(|(k, v)| format!("{}={}", util::url_encode(k), util::url_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let headers = passport_headers(cookies);
    let response = http::open_raw_timeout("POST", url, headers, Some(body.as_bytes()), timeout_ms)?;
    let status = response.status;
    let set_cookies: Vec<String> = response.header_values("set-cookie").iter().map(|s| s.to_string()).collect();
    let bytes = response.bytes(4 * 1024 * 1024)?;
    if !(200..300).contains(&status) {
        return Err(Error::http(status, format!("{op}失败：HTTP {status}")).with_code("qwengo_login_http"));
    }
    let payload: Value = serde_json::from_slice(&bytes)
        .map_err(|_| Error::http(502, format!("{op}返回的不是合法 JSON（可能被安全验证拦截）")).with_code("qwengo_login_not_json"))?;
    Ok((payload, set_cookies))
}

/// 合并旧 Cookie 与新 Set-Cookie 列表并生成最新 Cookie 字符串。
pub fn merge_cookie_str(old_cookie: &str, set_cookies: &[String]) -> String {
    let mut map = util::parse_cookie_pairs(old_cookie);
    let refs: Vec<&str> = set_cookies.iter().map(String::as_str).collect();
    util::merge_set_cookies(&mut map, &refs);
    util::cookie_header(&map)
}

/// 从 passport Cookie 串里解析 XSRF-TOKEN（可选，URL 编码的需解码一次）。
pub fn xsrf_of(cookie: &str) -> String {
    let raw = util::extract_cookie_value(cookie, "XSRF-TOKEN");
    // XSRF-TOKEN 一般就是 UUID 格式；若有 %XX 做简单解码。
    let mut out = String::new();
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = u8::from_str_radix(&raw[i + 1..i + 3], 16) {
                out.push(hex as char);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}
