//! 千问Go（qianwen.com「千问Go!」个人助理云端工作台）提供商插件。
//!
//! - 登录：手机号 + 短信验证码（`login.interaction.v1` 窗口内纯 HTTP 完成）或粘贴网页 Cookie（`login.forms.v1`）。
//! - 对话：`POST https://chat2.qianwen.com/v1/chat/completions`（客户端原生 OpenAI 兼容 SSE；只需双 Cookie + 非空 `ut` 参数，无需 sign_type/sign/无线保镖头）。
//! - 原生工具调用：直接透传 OpenAI `tools`，解析 `delta.tool_calls`（1M 上下文，不再使用 ToolBridge 文本模拟）。
//! - 多模态图片输入：透传 `content` 数组中的 `image_url`（base64 data URL 内联，与客户端一致）；`deepseek-v4-pro` 不支持图片。
//! - 用量：`GET https://member.qianwen.com/api/entitlement/credits/query`（积分余额 + 5H/每周频率窗口）。
//! - 福利进度：只读查询 `claim.status`（客户端 kps 鉴权），不伪造原生签名做写操作。

mod account;
mod chat;
mod client;
mod errors;
mod login;
mod login_state;
mod models;
mod usage;
mod welfare;
mod util;

use agent2api_wasm_sdk::{self as sdk, json, Error, Result, Value};

sdk::export_provider!(handle);

fn metadata() -> Value {
    use sdk::error_rules::{attach, class};
    let meta = json!({
        "id": "qwen-go",
        "label": "千问Go",
        "order": 26,
        "capabilities": {
            "chat": true,
            "stateful": false,
            "refresh": false,
            "model_refresh": true,
            "usage": true,
            "checkin": false,
            "claims": true,
            "web_login": false,
            "sse_model_rewrite": true,
            "sse_strip_newline_chunks": false,
            "anonymous_default_session": false,
            "system_proxy_when_unset": false,
            "refresh_uses_account": false,
            "supports_default_model": true,
            "env_credentials": false
        },
        "login_methods": [
            {
                "kind": "browser",
                "button": "手机号短信验证码登录",
                "hint": "填手机号收短信验证码登录（未注册自动注册），窗口内完成不跳网页。"
            },
            {
                "kind": "token",
                "label": "粘贴网页 Cookie",
                "placeholder": "tongyi_sso_ticket=...; tongyi_sso_ticket_hash=...",
                "extra_fields": [
                    { "key": "name", "label": "备注名（可选）", "optional": true }
                ]
            }
        ],
        "account_features": {
            "usage": true,
            "claim": true,
            "credit_detail": false,
            "identifier": ["userId"],
            "long_lived": true
        },
        "default_models": [],
        "checkin": {
            "description": "千问Go 福利任务与邀请进度只读查询（需绑定客户端 kps）；签到与领取需官方客户端原生签名，请在官方客户端活动页手动完成",
            "daily": false,
            "modes": [],
            "onboarding": false,
            "plans": false
        }
    });
    attach(
        meta,
        vec![
            class("auth", &[401], &["qwengo_token_expired"]),
            class("quota", &[429, 402], &["qwengo_quota_limited"]),
            class("content", &[], &["qwengo_content_blocked"]),
        ],
        vec![],
    )
}

fn handle(method: &str, params: Value) -> Result<Value> {
    if params.get("provider").is_some_and(|p| p != "qwen-go") {
        return Err(Error::http(400, "provider 不匹配（本插件是 qwen-go）"));
    }
    match method {
        "init" => Ok(json!([metadata()])),
        "ping" => Ok(json!(true)),
        "provider.info" => Ok(metadata()),
        "provider.manifest" => Ok(metadata()),
        "settings.schema" => Ok(Value::Null),
        "admin.action" if params["action"] == "auth.methods" => Ok(login::methods(
            params["payload"]["locale"].as_str().unwrap_or("zh-CN"),
        )),
        "admin.action" if {
            let a = params["action"].as_str().or_else(|| params["payload"]["action"].as_str()).unwrap_or("");
            a == "activity.status" || a == "claim.status" || a == "activity.query"
        } => welfare::status(&params),
        "login.start" => login::start(&params),
        "login.submit" => login::submit(&params),
        "login.poll" => login::poll(&params),
        "login.cancel" => {
            let flow = login_state::flow(&params)?;
            login_state::cancel(flow)
        }
        "account.normalize" => account::normalize(&params),
        "account.view" => Ok(account::view(&params["secret"])),
        "account.identity" => Ok(json!(account::identity(&params["secret"])?)),
        "token.ensure" => Ok(json!(account::ensure()?)),
        "token.refresh" => Ok(json!(account::refresh()?)),
        "token.expiring" => Ok(json!(account::expiring(&params)?)),
        "models.list" => models::list(&params),
        "models.refresh" => models::refresh(&params),
        "usage.query" => usage::query(),
        "claim.status" => welfare::status(&params),
        "claim" | "claim.claim" => Ok(welfare::claim()),
        "conversation" => {
            chat::forward(params)?;
            Ok(Value::Null)
        }
        "images.capabilities" => Ok(json!({ "generation": false, "editing": false })),
        "classify" => Ok(errors::classify(
            params["status"].as_u64().and_then(|v| u16::try_from(v).ok()).unwrap_or(502),
            &params["body"],
        )),
        "is_error_response" => Ok(json!(params["status"].as_u64().unwrap_or(200) >= 400)),
        "error.policy" => Ok(Value::Null),
        "retry.decision" => Ok(json!({ "action": "default" })),
        "retry_advice" => Ok(Value::Null),
        "cooldown_models" => Ok(json!({ "models": [] })),
        "refusal_markers" => Ok(json!({ "finishes": [], "markers": [] })),
        "reasoning_patch" => Ok(json!({ "action": "skip", "reason": "千问Go 模型自动路由推理档位，由 model_tier 控制" })),
        _ => Err(Error::unsupported()),
    }
}
