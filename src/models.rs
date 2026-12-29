//! 千问Go 模型目录（客户端原生模型面板 `/api/v1/agent/model/panel` 抓包结果）。
//!
//! 模型上下文均为 1,000,000 tokens；具体模型/档位与最大输出按客户端面板返回。

use agent2api_wasm_sdk::{self as sdk, json, Result, Value};

pub struct ModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub upstream: &'static str,
    pub tier: Option<&'static str>,
    pub rate: &'static str,
    pub context: u64,
    pub max_output: u64,
    pub images: bool,
}

pub const CATALOG: &[ModelSpec] = &[
    ModelSpec { id: "qwen-go-lite", name: "千问Go 极速档（自动匹配·0.1x）", upstream: "qwen3.8-flash", tier: Some("lite"), rate: "0.1x", context: 1_000_000, max_output: 128_000, images: true },
    ModelSpec { id: "qwen-go-standard", name: "千问Go 标准档（自动匹配·0.3x）", upstream: "deepseek-v4.1-flash-1017", tier: Some("standard"), rate: "0.3x", context: 1_000_000, max_output: 384_000, images: true },
    ModelSpec { id: "qwen-go-advanced", name: "千问Go 高级档（自动匹配·0.5x）", upstream: "qwen4-max", tier: Some("advanced"), rate: "0.5x", context: 1_000_000, max_output: 128_000, images: true },
    ModelSpec { id: "qwen4.0-max-preview", name: "Qwen4-Max（0.45x）", upstream: "qwen4-max", tier: None, rate: "0.45x", context: 1_000_000, max_output: 128_000, images: true },
    ModelSpec { id: "qwen3.8-max", name: "Qwen3.8-Max（0.7x）", upstream: "qwen3.8-max", tier: None, rate: "0.7x", context: 1_000_000, max_output: 128_000, images: true },
    ModelSpec { id: "qwen3.8-flash", name: "Qwen3.8-Flash（0.05x）", upstream: "qwen3.8-flash", tier: None, rate: "0.05x", context: 1_000_000, max_output: 128_000, images: true },
    ModelSpec { id: "MiniMax-M4", name: "MiniMax-M4（0.35x）", upstream: "MiniMax-M4", tier: None, rate: "0.35x", context: 1_000_000, max_output: 128_000, images: true },
    ModelSpec { id: "kimi-k3.2-flash", name: "Kimi-K3.2-Flash（0.11x）", upstream: "kimi-k3.2-flash", tier: None, rate: "0.11x", context: 1_000_000, max_output: 368_000, images: true },
    ModelSpec { id: "kimi-k3.1-pro", name: "Kimi-K3.1-Pro（0.95x）", upstream: "kimi-k3.1-pro", tier: None, rate: "0.95x", context: 1_000_000, max_output: 368_000, images: true },
    ModelSpec { id: "deepseek-v4.1-flash-1017", name: "DeepSeek-V4.1-Flash（0.11x）", upstream: "deepseek-v4.1-flash-1017", tier: None, rate: "0.11x", context: 1_000_000, max_output: 384_000, images: true },
    ModelSpec { id: "glm-5.4", name: "GLM-5.4（0.69x）", upstream: "glm-5.4", tier: None, rate: "0.69x", context: 1_000_000, max_output: 128_000, images: true },
    ModelSpec { id: "deepseek-v4-pro", name: "DeepSeek-V4-Pro（0.46x）", upstream: "deepseek-v4-pro", tier: None, rate: "0.46x", context: 1_000_000, max_output: 384_000, images: false },
    ModelSpec { id: "mobile-office-assis-flash-l20d", name: "Qwen3.8-Flash（L20D·0.05x）", upstream: "mobile-office-assis-flash-l20d", tier: None, rate: "0.05x", context: 1_000_000, max_output: 128_000, images: true },
];

pub fn catalog_models() -> Vec<Value> {
    CATALOG
        .iter()
        .map(|spec| {
            json!({
                "id": spec.id,
                "name": spec.name,
                "label": spec.name,
                "provider": "qwen-go",
                "supportsToolCall": true,
                "toolCallEmulated": false,
                "supportsImages": spec.images,
                "supportsReasoning": true,
                "isDefault": spec.id == "qwen-go-lite",
                "catalogSource": "qwen_go_client_panel",
                "rateLabel": spec.rate,
                "maxInputTokens": spec.context,
                "maxOutputTokens": spec.max_output,
                "kind": "chat"
            })
        })
        .collect()
}

fn outcome(mut list: Value, refreshed: bool) -> Value {
    list["refreshed"] = json!(refreshed);
    list["count"] = json!(list["models"].as_array().map(Vec::len).unwrap_or(0));
    list
}

pub fn list(_params: &Value) -> Result<Value> {
    // 静态目录与账号无关，即使宿主无账号上下文调用也返回完整清单。
    Ok(outcome(json!({ "models": catalog_models(), "meta": { "remote": false, "refreshed_at": sdk::now() } }), false))
}

pub fn refresh(_params: &Value) -> Result<Value> {
    Ok(outcome(json!({
        "models": catalog_models(),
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
    for spec in CATALOG {
        if spec.id == trimmed {
            return (spec.upstream.to_string(), spec.tier.map(str::to_string));
        }
    }
    // qwengo- 前缀去掉后匹配目录 id
    for spec in CATALOG {
        if format!("qwengo-{}", spec.id) == requested.trim() {
            return (spec.upstream.to_string(), spec.tier.map(str::to_string));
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
        assert_eq!(resolve_model("qwen-go-standard"), ("deepseek-v4.1-flash-1017".into(), Some("standard".into())));
        assert_eq!(resolve_model("qwengo-qwen4.0-max-preview"), ("qwen4-max".into(), None));
        assert_eq!(resolve_model("glm-5.4").0, "glm-5.4");
        assert_eq!(catalog_models().len(), 13);
    }

    #[test]
    fn catalog_has_client_context_and_native_tools() {
        let models = catalog_models();
        let first = &models[0];
        assert_eq!(first["maxInputTokens"], 1_000_000);
        assert_eq!(first["maxOutputTokens"], 128_000);
        assert_eq!(first["toolCallEmulated"], false);
        assert_eq!(first["supportsReasoning"], true);
        let flash = models.iter().find(|m| m["id"] == "deepseek-v4.1-flash-1017").unwrap();
        assert_eq!(flash["maxOutputTokens"], 384_000);
        assert_eq!(flash["supportsImages"], true);
        let pro = models.iter().find(|m| m["id"] == "deepseek-v4-pro").unwrap();
        assert_eq!(pro["supportsImages"], false);
    }
}
