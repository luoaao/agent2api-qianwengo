//! 千问Go 模型目录：静态映射（参数均来自拦截官方前端真实 chat 请求，零积分拦截获取）。

use agent2api_wasm_sdk::{self as sdk, json, Result, Value};

/// (对外模型 id, 展示名, 上游 model 参数, 上游 model_tier 参数, 积分倍率说明)
pub const CATALOG: &[(&str, &str, &str, Option<&str>, &str)] = &[
    ("qwen-go-lite", "千问Go 极速档（自动匹配·0.1x）", "qwen3.8-flash", Some("lite"), "0.1x"),
    ("qwen-go-standard", "千问Go 标准档（自动匹配·0.3x）", "glm-5.2", Some("standard"), "0.3x"),
    ("qwen-go-advanced", "千问Go 高级档（自动匹配·0.5x）", "qwen3.7-max", Some("advanced"), "0.5x"),
    ("qwen4.0-max-preview", "Qwen4-Max（0.45x）", "qwen4.0-max-preview", None, "0.45x"),
    ("qwen3.8-max", "Qwen3.8-Max（0.7x）", "qwen3.8-max", None, "0.7x"),
    ("qwen3.8-flash", "Qwen3.8-Flash（0.05x）", "qwen3.8-flash", None, "0.05x"),
    ("MiniMax-M4", "MiniMax-M4（0.35x）", "MiniMax-M4", None, "0.35x"),
    ("deepseek-v4.1-flash-1017", "DeepSeek-V4.1-Flash（0.11x）", "deepseek-v4.1-flash-1017", None, "0.11x"),
    ("glm-5.4", "GLM-5.4（0.69x）", "glm-5.4", None, "0.69x"),
    ("deepseek-v4-pro", "DeepSeek-V4-Pro（0.46x）", "deepseek-v4-pro", None, "0.46x"),
];

pub fn catalog_models() -> Vec<Value> {
    CATALOG
        .iter()
        .map(|(id, name, upstream, tier, rate)| {
            let m = json!({
                "id": id,
                "name": name,
                "label": name,
                "provider": "qwen-go",
                "supportsToolCall": true,
                "toolCallEmulated": true,
                "supportsImages": false,
                "supportsReasoning": false,
                "isDefault": *id == "qwen-go-lite",
                "catalogSource": "qwen_go_static",
                "rateLabel": rate
            });
            let _ = tier;
            let _ = upstream;
            m
        })
        .collect()
}


fn outcome(mut list: Value, refreshed: bool) -> Value {
    list["refreshed"] = json!(refreshed);
    list["count"] = json!(list["models"].as_array().map(Vec::len).unwrap_or(0));
    list
}

fn build_models() -> Vec<Value> {
    catalog_models()
        .into_iter()
        .map(|mut m| {
            m["kind"] = json!("chat");
            m["maxInputTokens"] = json!(128_000);
            m["maxOutputTokens"] = json!(16_384);
            m
        })
        .collect()
}

pub fn list(_params: &Value) -> Result<Value> {
    // 静态目录与账号无关，即使宿主无账号上下文调用也返回完整清单。
    Ok(outcome(json!({ "models": build_models(), "meta": { "remote": false, "refreshed_at": sdk::now() } }), false))
}

pub fn refresh(_params: &Value) -> Result<Value> {
    Ok(outcome(json!({
        "models": build_models(),
        "meta": { "remote": true, "refreshed_at": sdk::now() }
    }), true))
}

/// 把网关请求模型名（支持 qwengo- 别名前缀或直接模型 id/上游 code）映射到 (上游 model, model_tier)。
pub fn resolve_model(requested: &str) -> (String, Option<String>) {
    let mut trimmed = requested.trim();
    for prefix in ["qwengo-", "qwen-go-alias-"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if !rest.is_empty() {
                trimmed = rest;
                break;
            }
        }
    }
    // 先精确匹配目录 id
    for (id, _, upstream, tier, _) in CATALOG {
        if *id == trimmed {
            return ((*upstream).to_string(), tier.map(str::to_string));
        }
    }
    // qwengo- 前缀去掉后匹配目录 id
    for (id, _, upstream, tier, _) in CATALOG {
        if format!("qwengo-{id}") == requested.trim() {
            return ((*upstream).to_string(), tier.map(str::to_string));
        }
    }
    // 若直接传了上游 model code 也允许（model_tier 不带）
    if !trimmed.is_empty() && trimmed.len() <= 128 && !trimmed.chars().any(char::is_control) {
        return (trimmed.to_string(), None);
    }
    ("qwen3.8-flash".to_string(), Some("lite".to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_ids_and_aliases() {
        assert_eq!(resolve_model("qwen-go-lite"), ("qwen3.8-flash".into(), Some("lite".into())));
        assert_eq!(resolve_model("qwengo-qwen4.0-max-preview").0, "qwen4.0-max-preview");
        assert_eq!(resolve_model("glm-5.4").0, "glm-5.4");
        assert_eq!(catalog_models().len(), 10);
    }
}
