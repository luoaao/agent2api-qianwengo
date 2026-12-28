//! 账号凭据：`tongyi_sso_ticket` + `tongyi_sso_ticket_hash` 网页 Cookie。
//! Cookie 不支持官方 refreshToken 接口（`supports_refresh: false`），失效后短信重登或重粘 Cookie。

use agent2api_wasm_sdk::{self as sdk, http, json, Error, Result, Value};

use super::{client, errors, util};

pub fn text(value: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("")
        .to_string()
}

/// 规范化用户粘贴的 Cookie 文本（支持整行 Cookie 或 `Cookie: xxx` 前缀）。
pub fn normalize_cookie_input(raw: &str) -> String {
    let mut s = raw.trim().trim_matches('"').to_string();
    while s.to_ascii_lowercase().starts_with("cookie:") {
        s = s[7..].trim().to_string();
    }
    s
}

pub fn cookie_of(secret: &Value) -> Result<String> {
    let cookie = text(secret, &["cookie"]);
    if cookie.is_empty() {
        return Err(Error::http(401, "千问Go 账号缺少登录 Cookie，请重新登录").with_code("qwengo_token_expired"));
    }
    Ok(cookie)
}

pub fn xsrf_of_secret(secret: &Value) -> String {
    let explicit = text(secret, &["xsrf"]);
    if !explicit.is_empty() {
        return explicit;
    }
    client::xsrf_of(&cookie_of(secret).unwrap_or_default())
}

pub fn build_secret(cookie_raw: &str, phone: &str, name_hint: &str) -> Result<Value> {
    let cookie_norm = normalize_cookie_input(cookie_raw);
    let map = util::parse_cookie_pairs(&cookie_norm);
    let ticket = map.get("tongyi_sso_ticket").cloned().unwrap_or_default();
    let hash = map.get("tongyi_sso_ticket_hash").cloned().unwrap_or_default();
    if ticket.is_empty() || hash.is_empty() {
        return Err(Error::http(
            400,
            "千问Go Cookie 必须同时包含 tongyi_sso_ticket 和 tongyi_sso_ticket_hash 两项（请复制浏览器整行 Cookie，或分别带上这两个键值）",
        )
        .with_code("qwengo_cookie_incomplete"));
    }
    let cookie_header = util::cookie_header(&map);
    let xsrf = client::xsrf_of(&cookie_header);
    let tail: String = ticket.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
    let name = if !name_hint.trim().is_empty() {
        name_hint.trim().to_string()
    } else if !phone.trim().is_empty() {
        phone.trim().to_string()
    } else {
        format!("千问Go {tail}")
    };
    Ok(json!({
        "cookie": cookie_header,
        "ticket": ticket,
        "ticketHash": hash,
        "xsrf": xsrf,
        "phone": phone.trim(),
        "userId": "",
        "name": name,
        "createdAt": sdk::now()
    }))
}

pub fn view(secret: &Value) -> Value {
    let cookie = text(secret, &["cookie"]);
    let ticket = util::extract_cookie_value(&cookie, "tongyi_sso_ticket");
    let tail: String = ticket.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect();
    let name = text(secret, &["name"]);
    let phone = text(secret, &["phone"]);
    let uid = text(secret, &["userId"]);
    json!({
        "name": if name.is_empty() { format!("千问Go {tail}") } else { name },
        "uid": uid,
        "userId": uid,
        "phone": phone,
        "tokenTail": tail,
        "hasSession": !cookie.is_empty(),
        "hasAccessToken": true,
        "hasRefreshToken": false,
        "canRefresh": false
    })
}

pub fn identity(secret: &Value) -> Result<String> {
    // 上游数字 userId 是账号唯一身份，跨重登/跨登录方式稳定。
    let uid = text(secret, &["userId"]);
    if !uid.is_empty() {
        return Ok(format!("qwengo-{uid}"));
    }
    let cookie = cookie_of(secret)?;
    let ticket = util::extract_cookie_value(&cookie, "tongyi_sso_ticket");
    let digest = ticket.bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    Ok(format!("qwengo-{digest:016x}"))
}

pub fn account_result(secret: Value) -> Result<Value> {
    Ok(json!({
        "identity": identity(&secret)?,
        "public": view(&secret),
        "secret": secret,
        "desktop": false
    }))
}

/// 调上游只读会员信息接口校验 Cookie，并取回稳定 userId / 昵称 / 脱敏手机号。
pub fn fetch_user_info(cookie: &str) -> Result<Value> {
    let url = "https://api.qianwen.com/growth/user/benefit/user/member/info";
    let headers = json!({
        "Cookie": cookie,
        "User-Agent": client::UA,
        "Content-Type": "application/json",
        "Accept": "application/json, text/plain, */*",
        "x-platform": "pc_tongyi",
        "Origin": "https://www.qianwen.com",
        "Referer": "https://www.qianwen.com/chat/workbench"
    });
    let response = http::open_timeout("POST", url, headers, Some(&json!({ "clientChannel": "PC" })), 20_000)?;
    let status = response.status;
    let bytes = response.bytes(1024 * 1024)?;
    let payload: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(&bytes) }));
    let err_code = payload["errorCode"].as_str().unwrap_or("");
    if status == 401 || err_code == "NOT_LOGIN" || payload["errorMsg"].as_str() == Some("未登录") {
        return Err(Error::http(401, "千问登录态已失效（NOT_LOGIN），请重新登录或更新 Cookie").with_code("qwengo_token_expired"));
    }
    if !(200..300).contains(&status) || payload["success"] == false || payload["failed"] == true {
        return Err(errors::http_error(status.max(400), &payload));
    }
    let uid = payload.pointer("/data/userId").map(|v| v.as_str().map(str::to_string).unwrap_or_else(|| v.to_string())).unwrap_or_default();
    if uid.trim_matches('"').is_empty() {
        return Err(Error::http(401, "千问登录态校验未返回 userId，请重新登录").with_code("qwengo_token_expired"));
    }
    Ok(payload["data"].clone())
}

/// 在线只读校验 Cookie 并补全稳定 userId / 昵称。
pub fn validate_secret(secret: &Value) -> Result<Value> {
    let cookie = cookie_of(secret)?;
    let info = fetch_user_info(&cookie).map_err(|mut error| {
        if error.status == Some(401) || error.code.as_deref() == Some("qwengo_token_expired") {
            error.status = Some(401);
            error.code = Some("qwengo_token_expired".to_string());
            error.message = "千问 Cookie 无效或已过期，请重新登录或重新复制浏览器 Cookie".to_string();
        }
        error
    })?;
    let mut out = secret.clone();
    let uid = info["userId"].as_str().map(str::to_string).unwrap_or_else(|| info["userId"].to_string());
    out["userId"] = json!(uid.trim_matches('"'));
    if let Some(nick) = info["userNick"].as_str().map(str::trim).filter(|s| !s.is_empty()) {
        let cur_name = text(&out, &["name"]);
        let phone = text(&out, &["phone"]);
        out["userNick"] = json!(nick);
        if cur_name.starts_with("千问Go ") || cur_name.is_empty() {
            out["name"] = json!(if phone.is_empty() { nick.to_string() } else { format!("{nick}（{phone}）") });
        }
    }
    Ok(out)
}

pub fn from_cookie_input(raw_cookie: &str, phone: &str, name_hint: &str) -> Result<Value> {
    let secret = build_secret(raw_cookie, phone, name_hint)?;
    let checked = validate_secret(&secret)?;
    account_result(checked)
}

pub fn normalize(params: &Value) -> Result<Value> {
    let source = &params["source"];
    let name_hint = text(params, &["name"]);
    let name_in = if name_hint.is_empty() { text(&source["payload"], &["name"]) } else { name_hint };
    match source["kind"].as_str() {
        Some("manual") => {
            let payload = &source["payload"];
            if let Some(index) = payload.get("methodIndex").and_then(Value::as_u64) {
                if index != 0 && index != 1 {
                    return Err(Error::http(400, "千问Go 登录方式已变化，请重新选择"));
                }
            }
            let inputs = payload.get("inputs").filter(|v| v.is_object()).unwrap_or(payload);
            // 兼容 token 输入框 key="token" 和表单 key="cookie" 两种字段名。
            let cookie = text(inputs, &["cookie", "token", "value"]);
            if cookie.is_empty() {
                return Err(Error::http(400, "请粘贴千问网页 Cookie（需包含 tongyi_sso_ticket 与 tongyi_sso_ticket_hash）"));
            }
            from_cookie_input(&cookie, "", &text(inputs, &["name"]))
        }
        Some("file_text") => {
            let raw = source["content"].as_str().unwrap_or("").trim();
            if raw.is_empty() {
                return Err(Error::http(400, "千问Go Cookie 文本为空"));
            }
            if raw.starts_with('{') {
                let value: Value = serde_json::from_str(raw).map_err(|_| Error::http(400, "凭据 JSON 解析失败"))?;
                let cookie = text(&value, &["cookie"]);
                from_cookie_input(&cookie, &text(&value, &["phone"]), &name_in)
            } else {
                from_cookie_input(raw, "", &name_in)
            }
        }
        _ => Err(Error::http(400, "请使用手机号短信登录，或粘贴网页 Cookie 登录")),
    }
}

pub fn ensure() -> Result<String> {
    let record = sdk::account()?;
    cookie_of(&record["secret"])
}

pub fn refresh() -> Result<String> {
    // 无官方 refreshToken 接口：回读同一 Cookie。
    ensure()
}

pub fn expiring(_params: &Value) -> Result<bool> {
    Ok(false)
}

pub fn is_auth_error(error: &Error) -> bool {
    error.status == Some(401) || error.code.as_deref() == Some("qwengo_token_expired") || errors::classify(200, &json!({"message": error.message}))["kind"] == "token_expired"
}
