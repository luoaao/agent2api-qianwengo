//! 登录：窗口内手机号短信验证码登录（纯 HTTP，已实测零滑块）+ 粘贴 Cookie 兜底。
//!
//! 流程（同一 flow 独立 state key，支持多账号并发登录）：
//! 1. `phase="phone"`：填手机号 → `GET login.htm` 拿初始 Cookie → `POST sendSms.do` 拿 `smsToken`；
//! 2. `phase="code"`：填 6 位短信码 → `POST login.do`（带 `smsToken` + `smsCode`）→ 响应 JSON 直接返回
//!    `tongyi_sso_ticket`，`Set-Cookie` 带 `tongyi_sso_ticket_hash` → 合并成完整 Cookie 存入 secret。

use agent2api_wasm_sdk::{
    self as sdk, json,
    login::{Field, Interaction},
    Error, Result, Value,
};

use super::{account, client, login_state as state, util};

fn field(key: &str, label: &str, secret: bool, optional: bool) -> Field {
    Field {
        key: key.into(),
        label: label.into(),
        kind: "text".into(),
        secret,
        optional,
        options: Vec::new(),
    }
}

fn interaction(value: &Value) -> Interaction {
    let phase = value["phase"].as_str().unwrap_or("phone");
    let step = value["step"].as_str().unwrap_or("").to_string();
    let retry = value["message"].as_str().filter(|s| !s.is_empty());
    if phase == "code" {
        let phone = value["phone"].as_str().unwrap_or("");
        let base = format!("短信验证码已发送到 {phone}（短信签名【千问】，5 分钟内有效）。请输入 6 位验证码完成登录。");
        Interaction {
            id: step,
            title: "输入千问Go 短信验证码".into(),
            message: retry.map(|r| format!("{r}\n{base}")).unwrap_or(base),
            fields: vec![field("code", "6 位短信验证码", false, false), field("kps", "客户端 kps（可选，可粘贴 kps 或含 kps 链接，用于福利进度查询）", false, true)],
            captcha: None,
        }
    } else {
        let base = "输入手机号收短信验证码登录千问Go（未注册过千问的号码会自动注册）。全程在本窗口内完成，不跳网页。";
        Interaction {
            id: step,
            title: "手机号登录 / 注册千问Go".into(),
            message: retry.map(|r| format!("{r}\n{base}")).unwrap_or_else(|| base.to_string()),
            fields: vec![field("phone", "手机号", false, false)],
            captcha: None,
        }
    }
}

pub fn methods(locale: &str) -> Value {
    let english = locale.starts_with("en");
    json!({
        "methods": [
            {
                "methodIndex": 0,
                "type": "oauth",
                "label": if english { "Phone SMS code sign-in" } else { "手机号短信验证码登录" },
                "prompts": [],
                "browserMode": "none",
                "manualCallback": false,
                "callbackInput": "url",
                "embeddedOnly": false,
                "validatesCallback": false,
                "instructions": if english {
                    "Enter a phone number in the sign-in window and submit the SMS code. Unregistered numbers are registered automatically."
                } else {
                    "在窗口内填手机号并提交短信验证码即可登录 / 自动注册千问Go，不跳网页。"
                }
            },
            {
                "methodIndex": 1,
                "type": "api",
                "label": if english { "Paste web Cookie" } else { "粘贴网页 Cookie" },
                "prompts": [
                    { "key": "cookie", "type": "text", "label": "Cookie（含 tongyi_sso_ticket 和 tongyi_sso_ticket_hash）", "secret": true, "placeholder": "tongyi_sso_ticket=...; tongyi_sso_ticket_hash=..." },
                    { "key": "name", "type": "text", "label": "备注名（可选）", "secret": false, "optional": true },
                    { "key": "kps", "type": "text", "label": "客户端 kps（可选，可粘贴 kps 或含 kps 链接，用于福利进度查询）", "secret": false, "optional": true }
                ],
                "instructions": if english {
                    "Log in at qianwen.com, open F12 → Network → any qianwen.com request → copy the full Cookie header (must contain tongyi_sso_ticket and tongyi_sso_ticket_hash)."
                } else {
                    "在浏览器登录 https://www.qianwen.com → F12 → Network（网络）→ 点任意 qianwen.com 请求 → 复制 Request Headers 里的整行 Cookie（必须同时包含 tongyi_sso_ticket 与 tongyi_sso_ticket_hash 两项）。"
                }
            }
        ]
    })
}

fn clean_phone(raw: &str) -> Option<String> {
    let digits: String = raw.trim().chars().filter(|c| c.is_ascii_digit()).collect();
    let local = if digits.len() == 13 && digits.starts_with("86") { &digits[2..] } else { digits.as_str() };
    if (6..=15).contains(&local.len()) && !local.starts_with('0') {
        Some(local.to_string())
    } else {
        None
    }
}

fn err_text_from_content(payload: &Value) -> String {
    for pointer in ["/content/data/errorMsg", "/content/data/error_msg", "/content/errorMsg", "/content/message", "/message", "/errorMsg"] {
        if let Some(s) = payload.pointer(pointer).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return s.to_string();
        }
    }
    if let Some(data) = payload["content"]["data"].as_str().filter(|s| !s.is_empty()) {
        return data.to_string();
    }
    "操作未成功，请稍后重试".to_string()
}

fn pending_with_retry(flow: &str, previous: &sdk::state::Snapshot, next: Value, msg: &str) -> Result<Value> {
    let mut next = next;
    next["message"] = json!(msg);
    next["step"] = json!(state::nonce()?);
    state::save_next(flow, previous, next.clone())?;
    Ok(sdk::login::pending(Some(interaction(&next))))
}

pub fn start(params: &Value) -> Result<Value> {
    let flow = state::flow(params)?;
    let previous = state::load(flow)?;
    let value = json!({
        "phase": "phone",
        "step": state::nonce()?,
        "deadline": sdk::now().saturating_add(state::TTL),
        "attempts": 0
    });
    state::save_start(flow, &previous, value.clone())?;
    let mut started = sdk::login::start(flow, interaction(&value));
    started["login_ui"] = json!({
        "browserMode": "none",
        "manualCallback": false,
        "callbackInput": "url",
        "cookieCapture": null,
        "captureCallback": false
    });
    Ok(started)
}

fn submit_phone(flow: &str, params: &Value, previous: &sdk::state::Snapshot) -> Result<Value> {
    let raw_phone = params["inputs"]["phone"].as_str().unwrap_or("");
    let Some(phone) = clean_phone(raw_phone) else {
        return pending_with_retry(flow, previous, previous.value.clone(), "手机号格式不对，请输入有效的 11 位手机号");
    };
    let initial_cookies = match client::passport_init_cookies() {
        Ok(c) => c,
        Err(e) => {
            return pending_with_retry(flow, previous, previous.value.clone(), &format!("连接千问登录服务失败：{}", e.message));
        }
    };
    let params_body = vec![
        ("phoneCode".into(), "86".into()),
        ("loginId".into(), phone.clone()),
        ("loginId2".into(), String::new()),
        ("countryCode".into(), "CN".into()),
        ("codeLength".into(), "6".into()),
        ("isIframe".into(), "true".into()),
        ("documentReferer".into(), "https://www.qianwen.com/chat".into()),
        ("defaultView".into(), "sms".into()),
        ("ua".into(), String::new()),
        ("umidGetStatusVal".into(), String::new()),
        ("screenPixel".into(), "1280x900".into()),
        ("navlanguage".into(), "zh-CN".into()),
        ("navUserAgent".into(), client::UA.into()),
        ("navPlatform".into(), "Windows".into()),
        ("hitRSA2048Gray".into(), "true".into()),
        ("bizEntrance".into(), "qianwen_unified_login".into()),
        ("bizName".into(), "tongyi".into()),
    ];
    let (payload, set_cookies) = match client::post_form(client::SEND_SMS_URL, &initial_cookies, &params_body, 30_000, "发送短信验证码") {
        Ok(tuple) => tuple,
        Err(e) => {
            return pending_with_retry(flow, previous, previous.value.clone(), &format!("发送验证码失败：{}", e.message));
        }
    };
    let merged_cookies = client::merge_cookie_str(&initial_cookies, &set_cookies);
    let sms_token = payload
        .pointer("/content/data/smsToken")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    if payload["hasError"] == true || sms_token.is_empty() || payload.pointer("/content/data/success") == Some(&Value::Bool(false)) {
        return pending_with_retry(flow, previous, previous.value.clone(), &format!("千问未接受发码：{}", err_text_from_content(&payload)));
    }
    let next = json!({
        "phase": "code",
        "step": state::nonce()?,
        "deadline": previous.value["deadline"],
        "phone": phone,
        "smsToken": sms_token,
        "cookies": merged_cookies,
        "attempts": 0
    });
    state::save_next(flow, previous, next.clone())?;
    Ok(sdk::login::pending(Some(interaction(&next))))
}

fn submit_code(flow: &str, params: &Value, previous: &sdk::state::Snapshot) -> Result<Value> {
    let code: String = params["inputs"]["code"].as_str().unwrap_or("").trim().to_string();
    if code.len() < 4 || code.len() > 8 || !code.chars().all(|c| c.is_ascii_digit()) {
        return pending_with_retry(flow, previous, previous.value.clone(), "请输入 4~8 位纯数字短信验证码");
    }
    let phone = previous.value["phone"].as_str().unwrap_or("").to_string();
    let sms_token = previous.value["smsToken"].as_str().unwrap_or("").to_string();
    let cookies = previous.value["cookies"].as_str().unwrap_or("").to_string();
    let params_body = vec![
        ("phoneCode".into(), "86".into()),
        ("loginId".into(), phone.clone()),
        ("loginId2".into(), String::new()),
        ("countryCode".into(), "CN".into()),
        ("smsCode".into(), code),
        ("smsToken".into(), sms_token),
        ("keepLogin".into(), "true".into()),
        ("contextToken".into(), String::new()),
        ("isIframe".into(), "true".into()),
        ("documentReferer".into(), "https://www.qianwen.com/chat".into()),
        ("defaultView".into(), "sms".into()),
        ("ua".into(), String::new()),
        ("umidGetStatusVal".into(), String::new()),
        ("screenPixel".into(), "1280x900".into()),
        ("navlanguage".into(), "zh-CN".into()),
        ("navUserAgent".into(), client::UA.into()),
        ("hitRSA2048Gray".into(), "true".into()),
        ("bizEntrance".into(), "qianwen_unified_login".into()),
        ("bizName".into(), "tongyi".into()),
    ];
    let (payload, set_cookies) = match client::post_form(client::SMS_LOGIN_URL, &cookies, &params_body, 30_000, "提交短信登录") {
        Ok(tuple) => tuple,
        Err(e) => {
            return pending_with_retry(flow, previous, previous.value.clone(), &format!("登录请求失败：{}", e.message));
        }
    };
    let mut cookie_map = util::parse_cookie_pairs(&cookies);
    util::merge_set_cookies(&mut cookie_map, &set_cookies.iter().map(String::as_str).collect::<Vec<_>>());
    if let Some(ticket) = payload.pointer("/content/data/tongyi_sso_ticket").and_then(Value::as_str).filter(|s| !s.is_empty()) {
        cookie_map.insert("tongyi_sso_ticket".to_string(), ticket.to_string());
    }
    let data = &payload["content"]["data"];
    let ticket = util::extract_cookie_value(&util::cookie_header(&cookie_map), "tongyi_sso_ticket");
    let ok = payload["hasError"] == false
        && (data["loginResult"].as_str() == Some("success") || !ticket.is_empty());
    if !ok || ticket.is_empty() {
        // 验证码错误保留当前 smsToken 可重试；若提示需要重发则退回手机号步骤。
        let msg = err_text_from_content(&payload);
        return pending_with_retry(flow, previous, previous.value.clone(), &format!("登录未成功：{msg}（验证码有误可直接重新填写，过期请重新发起登录）"));
    }
    let cookie_str = util::cookie_header(&cookie_map);
    let secret = account::attach_kps(account::build_secret(&cookie_str, &phone, "")?, params["inputs"]["kps"].as_str().unwrap_or(""));
    // 用只读会员信息接口在线校验并取回稳定 userId。
    let secret = account::validate_secret(&secret)?;
    let normalized = account::account_result(secret)?;
    let done_state = json!({
        "phase": "done",
        "deadline": previous.value["deadline"],
        "account": normalized.clone()
    });
    state::finish(flow, previous, done_state)?;
    Ok(sdk::login::done(normalized))
}

pub fn submit(params: &Value) -> Result<Value> {
    let flow = state::flow(params)?;
    let previous = state::load(flow)?;
    state::live(&previous)?;
    if previous.value["step"] != params["interaction"] {
        return Err(Error::http(409, "千问Go 登录步骤已变化，请重新读取最新步骤"));
    }
    match previous.value["phase"].as_str() {
        Some("phone") => submit_phone(flow, params, &previous),
        Some("code") => submit_code(flow, params, &previous),
        _ => Err(Error::http(409, "当前千问Go 登录步骤不接受提交")),
    }
}

pub fn poll(params: &Value) -> Result<Value> {
    let flow = state::flow(params)?;
    let snapshot = state::load(flow)?;
    if snapshot.value["phase"] == "done" && snapshot.value["account"].is_object() {
        return Ok(sdk::login::done(snapshot.value["account"].clone()));
    }
    Ok(sdk::login::pending(Some(interaction(&snapshot.value))))
}
