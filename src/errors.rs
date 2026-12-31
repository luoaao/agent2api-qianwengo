//! 千问Go 错误分类（对齐宿主 error_rules 分类名）。

use agent2api_wasm_sdk::{json, Error, Value};

pub fn message(body: &Value) -> String {
    for key in ["errorMsg", "error_msg", "err_msg", "msg", "message"] {
        if let Some(raw) = body[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return raw.chars().take(2000).collect();
        }
    }
    if let Some(err) = body.get("error") {
        if let Some(raw) = err.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return raw.chars().take(2000).collect();
        }
        for key in ["message", "msg"] {
            if let Some(raw) = err[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return raw.chars().take(2000).collect();
            }
        }
    }
    if let Some(data) = body.get("data") {
        for key in ["chat_error_msg", "errorMsg", "error_msg", "message", "msg"] {
            if let Some(raw) = data[key].as_str().map(str::trim).filter(|s| !s.is_empty()) {
                return raw.chars().take(2000).collect();
            }
        }
    }
    "上游错误".to_string()
}

pub fn code_of(body: &Value) -> Option<String> {
    let code = body
        .get("errorCode")
        .or_else(|| body.get("error_code"))
        .or_else(|| body.get("err_code"))
        .or_else(|| body.get("chat_error_code"))
        .or_else(|| body.get("code"))
        .or_else(|| body.get("error").and_then(|e| e.get("code")))?;
    match code {
        Value::String(text) if !text.trim().is_empty() && text != "0" => Some(text.clone()),
        Value::Number(n) if n.as_i64() != Some(0) => Some(n.to_string()),
        _ => None,
    }
}

pub fn classify(status: u16, body: &Value) -> Value {
    let raw = message(body);
    let code = code_of(body);
    let lower = format!(
        "{} {}",
        raw.to_ascii_lowercase(),
        code.clone().unwrap_or_default().to_ascii_lowercase()
    );
    let base = format!("上游返回 {status}: {raw}");
    let is_guest_quota = code.as_deref() == Some("COWORK_GUEST_QUOTA_EXCEEDED")
        || raw.contains("游客体验次数已用完");
    let is_auth = status == 401
        || code.as_deref() == Some("NOT_LOGIN")
        || raw.contains("未登录")
        || lower.contains("not login")
        || lower.contains("not_login")
        || lower.contains("user not logged in")
        || lower.contains("force_logout")
        || lower.contains("fail_sys_user_validate");
    let is_quota = status == 429
        || status == 402
        || raw.contains("积分不足")
        || raw.contains("额度不足")
        || raw.contains("额度已用完")
        || lower.contains("insufficient")
        || lower.contains("credit_not_enough")
        || lower.contains("rate limit")
        || lower.contains("ratelimit");
    let is_content = raw.contains("内容违规")
        || raw.contains("敏感")
        || lower.contains("content_filter")
        || lower.contains("content policy")
        || lower.contains("black_intent");
    let (kind, message): (&str, String) = if is_guest_quota {
        (
            "token_expired",
            format!("{base}；当前处于千问未登录游客态且游客体验次数已用完（登录票据未生效或被踢），请重新短信登录或粘贴有效 Cookie 激活会话"),
        )
    } else if is_auth {
        ("token_expired", format!("{base}；千问登录已失效，请重新登录（短信登录或重新粘贴 Cookie）"))
    } else if is_quota {
        ("quota_limited", base)
    } else if is_content {
        ("content_blocked", format!("{base}；内容被上游安全策略拒绝（非账号失效）"))
    } else {
        ("fatal", base)
    };
    json!({
        "kind": kind,
        "status": status,
        "message": message,
        "upstream_code": code,
        "reset_at": Value::Null
    })
}

pub fn http_error(status: u16, body: &Value) -> Error {
    let status = if (400..600).contains(&status) { status } else { 502 };
    let class = classify(status, body);
    let mut error = Error::http(
        status,
        class["message"].as_str().unwrap_or("千问Go 上游错误"),
    )
    .with_code("qwengo_upstream");
    match class["kind"].as_str() {
        Some("token_expired") => {
            error.status = Some(401);
            error.code = Some("qwengo_token_expired".to_string());
        }
        Some("quota_limited") => {
            error.status = Some(429);
            error.code = Some("qwengo_quota_limited".to_string());
        }
        Some("content_blocked") => {
            error.code = Some("qwengo_content_blocked".to_string());
        }
        _ => {}
    }
    error
}

pub fn from_bytes(status: u16, bytes: &[u8]) -> Error {
    let body = serde_json::from_slice(bytes)
        .unwrap_or_else(|_| json!({ "message": String::from_utf8_lossy(bytes) }));
    http_error(status, &body)
}

/// 流式输出开始后的错误事件（与 OpenAI / 插件协议一致的 error chunk）。
pub fn event(error: &Error) -> Value {
    json!({
        "error": {
            "message": error.message,
            "status": error.status.unwrap_or(502),
            "type": "upstream_error",
            "code": error.code,
            "reset_at": error.reset_at
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_login_is_token_expired() {
        let body = json!({"errorCode":"NOT_LOGIN","errorMsg":"User not logged in","success":false});
        assert_eq!(classify(200, &body)["kind"], "token_expired");
        assert_eq!(http_error(401, &body).status, Some(401));
    }

    #[test]
    fn credit_exhausted_is_quota() {
        let body = json!({"message":"积分不足，请升级套餐"});
        assert_eq!(classify(200, &body)["kind"], "quota_limited");
    }

    #[test]
    fn guest_quota_exhausted_maps_to_relogin() {
        let body = json!({
            "error": {
                "code": "COWORK_GUEST_QUOTA_EXCEEDED",
                "type": "rate_limit",
                "message": "游客体验次数已用完，请登录后继续使用"
            }
        });
        assert_eq!(classify(200, &body)["kind"], "token_expired");
        assert_eq!(http_error(502, &body).status, Some(401));
    }

    #[test]
    fn force_logout_ticket_invalid_is_token_expired() {
        let body = json!({"errorCode":"FORCE_LOGOUT_TICKET_INVALID","errorMsg":"ticket invalid","success":false});
        assert_eq!(classify(200, &body)["kind"], "token_expired");
    }
}
