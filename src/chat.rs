//! 千问Go 对话：客户端原生 OpenAI 兼容接口
//! `POST https://chat2.qianwen.com/v1/chat/completions`（纯 HTTP + Cookie）。
//!
//! 抓包实测（客户端 5.4.7.340，2026-12-29）：
//! - 该接口原生支持 OpenAI `messages` / `tools` / `tool_calls` / `reasoning_content` 流式 SSE；
//! - 纯 HTTP 可调用，不需要 `sign_type`/`sign`（带 `sign_type` 且改 body 会 403 `EX015`）；
//! - 请求参数必须带非空 `ut`（有 Cookie 时任意非空字符串即可，如 `ut=abc`）；
//! - 无线保镖头（`pctb-x-*` / `x-u-*` / `x-bx-*`）均非必需，只需双 Cookie；
//! - 模型面板上下文 1,000,000 tokens，最大输出 128k/368k/384k（见 models.rs）。
//!
//! 因此本插件直接透传外部 `tools` 走原生 function calling，不再使用 ToolBridge 文本模拟。
//! 图片输入（多模态）：透传 OpenAI `content` 数组里的 `image_url`（本地 base64 data URL 内联，
//! 与客户端一致），上游同一接口直接识别；无上传接口、无 multipart。

use agent2api_wasm_sdk::{self as sdk, http, json, sse::SseDecoder, Error, Result, Value};

use super::{account, client, errors, models, util};

const CHAT_TIMEOUT_MS: u64 = 600_000;
const CLIENT_UA: &str = "OpenAI/JS 6.26.0";
const CLIENT_QUERY: &str = "biz_id=ai_qwen&pr=qwen&fr=win&device=pc&chat_client=h5&la=zh-CN&ve=5.5.3.357&ch=pcqwen%40store_lenovo&pf=7002&bi=999&ut=abc";
const MAX_UPSTREAM_BODY_BYTES: usize = 32 * 1024 * 1024;
const MAX_MESSAGES: usize = 2000;
const MAX_TOOLS: usize = 256;

fn content_value(content: &Value) -> Result<Value> {
    match content {
        Value::Null => Ok(json!("")),
        Value::String(s) => Ok(json!(s)),
        Value::Array(parts) => {
            let mut out: Vec<Value> = Vec::with_capacity(parts.len());
            let mut has_image = false;
            for part in parts {
                let kind = part["type"].as_str().unwrap_or("");
                match kind {
                    "text" | "input_text" => {
                        out.push(json!({ "type": "text", "text": part["text"].as_str().unwrap_or("") }));
                    }
                    "image_url" => {
                        let url = part["image_url"]["url"]
                            .as_str()
                            .or_else(|| part["image_url"].as_str())
                            .unwrap_or("");
                        if url.trim().is_empty() {
                            return Err(Error::http(400, "千问Go 图片块缺少 image_url.url").with_code("qwengo_image_invalid"));
                        }
                        out.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                        has_image = true;
                    }
                    "input_image" => {
                        let url = part["image_url"]["url"]
                            .as_str()
                            .or_else(|| part["image_url"].as_str())
                            .unwrap_or("");
                        if url.trim().is_empty() {
                            return Err(Error::http(400, "千问Go 图片块缺少 image_url").with_code("qwengo_image_invalid"));
                        }
                        out.push(json!({ "type": "image_url", "image_url": { "url": url } }));
                        has_image = true;
                    }
                    _ => {}
                }
            }
            if has_image {
                Ok(json!(out))
            } else {
                let mut text = String::new();
                for item in &out {
                    text.push_str(item["text"].as_str().unwrap_or(""));
                }
                Ok(json!(text))
            }
        }
        _ => Err(Error::http(400, "千问Go 消息 content 必须是字符串或文本块数组")),
    }
}

/// 把入站 OpenAI messages 规范化为客户端接口可接收的消息数组（保留原生 tool_calls / tool 角色）。
fn build_messages(messages: &Value) -> Result<Vec<Value>> {
    let rows = messages
        .as_array()
        .filter(|rows| !rows.is_empty())
        .ok_or_else(|| Error::http(400, "千问Go 请求缺少 messages"))?;
    if rows.len() > MAX_MESSAGES {
        return Err(Error::http(413, format!("千问Go 单次消息历史过长（{} 条，最多 {MAX_MESSAGES} 条）", rows.len())));
    }
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        if !row.is_object() {
            return Err(Error::http(400, "千问Go messages 项必须是对象"));
        }
        let raw_role = row["role"].as_str().unwrap_or("");
        let role = match raw_role {
            "system" | "user" | "assistant" | "tool" => raw_role,
            "developer" => "system",
            "function" => "tool",
            _ => return Err(Error::http(400, format!("千问Go 不支持的消息角色：{raw_role}"))),
        };
        let has_tool_calls = row["tool_calls"].as_array().is_some_and(|calls| !calls.is_empty());
        let mut item = json!({ "role": role });
        if row["content"].is_null() && has_tool_calls {
            item["content"] = Value::Null;
        } else {
            item["content"] = content_value(&row["content"])?;
        }
        if let Some(tool_call_id) = row.get("tool_call_id").filter(|v| v.is_string()) {
            item["tool_call_id"] = tool_call_id.clone();
        }
        if let Some(name) = row.get("name").filter(|v| v.is_string()) {
            item["name"] = name.clone();
        }
        if has_tool_calls {
            item["tool_calls"] = row["tool_calls"].clone();
        }
        out.push(item);
    }
    Ok(out)
}

fn build_upstream_body(requested_model: &str, messages: Vec<Value>, body: &Value) -> Result<Value> {
    let (model_code, model_tier) = models::resolve_model(requested_model);
    let mut out = json!({
        "model": model_code,
        "messages": messages,
        "stream": true,
        "stream_options": { "include_usage": true },
        "store": false,
        "enable_thinking": body["enable_thinking"].as_bool().unwrap_or(false),
        "session_id": util::uuid_v4()?,
        "query_id": format!("workbench_{}", util::random_hex(16)?),
        "job_id": "",
        "task_id": "",
        "scene": "chat",
        "pr": "qwen",
        "fr": "win",
        "ext": { "query_index": 1 },
        "request_id": util::uuid_v4()?,
        "turn_id": "1"
    });
    if let Some(tier) = model_tier {
        out["model_tier"] = json!(tier);
    }
    if let Some(tools) = body.get("tools").filter(|v| !v.is_null()) {
        let rows = tools.as_array().ok_or_else(|| Error::http(400, "千问Go tools 必须是数组"))?;
        if rows.len() > MAX_TOOLS {
            return Err(Error::http(400, format!("千问Go tools 最多 {MAX_TOOLS} 个")));
        }
        if !rows.is_empty() {
            out["tools"] = tools.clone();
        }
    }
    if let Some(choice) = body.get("tool_choice").filter(|v| !v.is_null()) {
        out["tool_choice"] = choice.clone();
    }
    if let Some(parallel) = body.get("parallel_tool_calls").filter(|v| v.is_boolean()) {
        out["parallel_tool_calls"] = parallel.clone();
    }
    for key in ["max_tokens", "max_completion_tokens", "temperature", "top_p", "stop", "reasoning_effort"] {
        if let Some(value) = body.get(key).filter(|v| !v.is_null()) {
            out[key] = value.clone();
        }
    }
    Ok(out)
}

fn chunk_error(value: &Value) -> Option<Error> {
    if value.get("error").is_some_and(|error| !error.is_null()) {
        return Some(errors::http_error(502, value));
    }
    if value.get("success").is_some_and(|v| v == &Value::Bool(false)) {
        return Some(errors::http_error(502, value));
    }
    let code = value.get("error_code").or_else(|| value.get("err_code")).or_else(|| value.get("errorCode"));
    let nonzero = match code {
        Some(Value::Number(number)) => number.as_i64() != Some(0),
        Some(Value::String(text)) => !text.is_empty() && text != "0",
        _ => false,
    };
    if nonzero {
        return Some(errors::http_error(502, value));
    }
    None
}

fn extract_delta(choice: &Value) -> Option<Value> {
    let delta = choice.get("delta")?.as_object()?;
    let mut out = serde_json::Map::new();
    if let Some(role) = delta.get("role").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        out.insert("role".into(), json!(role));
    }
    if let Some(content) = delta.get("content").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        out.insert("content".into(), json!(content));
    }
    if let Some(reasoning) = delta.get("reasoning_content").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        out.insert("reasoning_content".into(), json!(reasoning));
    }
    if let Some(calls) = delta.get("tool_calls").and_then(|v| v.as_array()).filter(|rows| !rows.is_empty()) {
        let mut normalized = Vec::with_capacity(calls.len());
        for (index, call) in calls.iter().enumerate() {
            let mut item = call.clone();
            if item.is_object() && item.get("index").is_none() {
                item["index"] = json!(index);
            }
            normalized.push(item);
        }
        out.insert("tool_calls".into(), Value::Array(normalized));
    }
    if out.is_empty() {
        None
    } else {
        Some(Value::Object(out))
    }
}

struct StreamOut {
    id: String,
    created: i64,
    model: String,
    started: bool,
    role_sent: bool,
    meaningful: bool,
    usage: Option<Value>,
}

impl StreamOut {
    fn new(model: &str) -> Self {
        Self {
            id: format!("chatcmpl-qwgo-{}", util::random_hex(12).unwrap_or_else(|_| sdk::now().to_string())),
            created: sdk::now() / 1000,
            model: model.to_string(),
            started: false,
            role_sent: false,
            meaningful: false,
            usage: None,
        }
    }

    fn emit(&mut self, mut delta: Value, finish: Option<&str>) -> Result<()> {
        if !self.started {
            sdk::stream_head(200)?;
            self.started = true;
        }
        if !self.role_sent {
            if let Some(object) = delta.as_object_mut() {
                if !object.contains_key("role") {
                    object.insert("role".into(), json!("assistant"));
                }
                self.role_sent = true;
            } else {
                delta = json!({ "role": "assistant" });
                self.role_sent = true;
            }
        }
        let mut chunk = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }]
        });
        if finish.is_some() {
            if let Some(usage) = self.usage.take() {
                chunk["usage"] = usage;
            }
        }
        sdk::stream_event(&chunk)
    }

    fn emit_usage_only(&mut self) -> Result<()> {
        if let Some(usage) = self.usage.take() {
            if !self.started {
                sdk::stream_head(200)?;
                self.started = true;
            }
            let chunk = json!({
                "id": self.id,
                "object": "chat.completion.chunk",
                "created": self.created,
                "model": self.model,
                "choices": [],
                "usage": usage
            });
            sdk::stream_event(&chunk)?;
        }
        Ok(())
    }
}

fn handle_event(data: &str, out: &mut StreamOut, finished: &mut bool, done: &mut bool) -> Result<()> {
    let trimmed = data.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    if trimmed == "[DONE]" {
        *done = true;
        return Ok(());
    }
    for line in trimmed.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let value: Value = serde_json::from_str(line)
            .map_err(|_| Error::http(502, "千问Go 流式事件不是有效 JSON"))?;
        if let Some(error) = chunk_error(&value) {
            return Err(error);
        }
        if let Some(usage) = value.get("usage").filter(|u| u.is_object()) {
            out.usage = Some(usage.clone());
        }
        let Some(choices) = value.get("choices").and_then(|v| v.as_array()) else { continue; };
        if choices.is_empty() {
            if *finished {
                out.emit_usage_only()?;
            }
            continue;
        }
        for choice in choices {
            if let Some(delta) = extract_delta(choice) {
                let meaningful = delta.get("content").is_some()
                    || delta.get("reasoning_content").is_some()
                    || delta.get("tool_calls").is_some();
                if meaningful {
                    out.meaningful = true;
                }
                out.emit(delta, None)?;
            }
            let finish = choice
                .get("finish_reason")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty() && *s != "null");
            if let Some(reason) = finish {
                if !*finished {
                    out.emit(json!({}), Some(reason))?;
                    *finished = true;
                }
            }
        }
    }
    Ok(())
}

fn emit_json_completion(value: &Value, out: &mut StreamOut) -> Result<()> {
    if let Some(error) = chunk_error(value) {
        return Err(error);
    }
    if let Some(usage) = value.get("usage").filter(|u| u.is_object()) {
        out.usage = Some(usage.clone());
    }
    let choices = value
        .get("choices")
        .and_then(|v| v.as_array())
        .ok_or_else(|| Error::http(502, "千问Go 响应缺少 choices"))?;
    for choice in choices {
        let mut delta = if choice["message"].is_object() {
            choice["message"].clone()
        } else if choice["delta"].is_object() {
            choice["delta"].clone()
        } else {
            continue;
        };
        if let Some(calls) = delta["tool_calls"].as_array_mut() {
            for (index, call) in calls.iter_mut().enumerate() {
                if call.is_object() && call.get("index").is_none() {
                    call["index"] = json!(index);
                }
            }
        }
        let meaningful = delta.get("content").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty())
            || delta.get("reasoning_content").and_then(|v| v.as_str()).is_some_and(|s| !s.is_empty())
            || delta["tool_calls"].as_array().is_some_and(|calls| !calls.is_empty());
        if meaningful {
            out.meaningful = true;
        }
        out.emit(delta, None)?;
        let finish = choice
            .get("finish_reason")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty() && *s != "null")
            .unwrap_or("stop");
        out.emit(json!({}), Some(finish))?;
    }
    out.emit_usage_only()?;
    sdk::stream_bytes(b"data: [DONE]\n\n")?;
    Ok(())
}

fn consume_response(mut response: http::Response, out: &mut StreamOut) -> Result<()> {
    let content_type = response.headers["content-type"].as_str().unwrap_or("").to_ascii_lowercase();
    if content_type.contains("application/json") {
        let bytes = response.bytes(8 * 1024 * 1024)?;
        let value: Value = serde_json::from_slice(&bytes)
            .map_err(|_| Error::http(502, "千问Go 返回的不是合法 JSON"))?;
        return emit_json_completion(&value, out);
    }
    if content_type.contains("text/html") {
        return Err(Error::http(502, "千问Go 返回了网页而不是模型回答"));
    }
    let mut decoder = SseDecoder::default();
    let mut finished = false;
    let mut done = false;
    while let Some(bytes) = response.read()? {
        for data in decoder.push(&bytes)? {
            handle_event(&data, out, &mut finished, &mut done)?;
            if done {
                break;
            }
        }
        if done {
            break;
        }
    }
    if !done {
        for data in decoder.push(b"\n\n")? {
            handle_event(&data, out, &mut finished, &mut done)?;
            if done {
                break;
            }
        }
    }
    if !out.meaningful {
        return Err(Error::http(502, "千问Go 未返回文本或工具调用内容").with_code("qwengo_empty_result"));
    }
    if !finished {
        out.emit(json!({}), Some("stop"))?;
    }
    out.emit_usage_only()?;
    sdk::stream_bytes(b"data: [DONE]\n\n")?;
    Ok(())
}

fn finalize_error(mut error: Error, cookie: &str) -> Error {
    if account::is_auth_error(&error) {
        error.status = Some(401);
        error.code = Some("qwengo_token_expired".to_string());
        error.message = format!("{}（千问 Cookie 已失效，请重新短信登录或更新 Cookie）", error.message);
    }
    error.message = error.message.replace(cookie, "[凭据已隐藏]");
    error
}

pub fn forward(mut params: Value) -> Result<()> {
    let wire_model = params["wire_model"].as_str().map(str::to_string);
    let body = sdk::take_body(&mut params).unwrap_or(Value::Null);
    if !body.is_object() {
        return Err(Error::http(400, "千问Go 请求体必须是 JSON 对象"));
    }
    let requested_model = wire_model
        .or_else(|| body["model"].as_str().map(str::to_string))
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| Error::http(400, "千问Go 请求缺少模型 model"))?;
    let messages = build_messages(&body["messages"])?;
    let upstream_body = build_upstream_body(&requested_model, messages, &body)?;
    let serialized_len = upstream_body.to_string().len();
    if serialized_len > MAX_UPSTREAM_BODY_BYTES {
        return Err(Error::http(
            413,
            format!("千问Go 请求体过大（{serialized_len} 字节，上限 {MAX_UPSTREAM_BODY_BYTES} 字节），请缩短上下文"),
        )
        .with_code("qwengo_prompt_budget_exceeded"));
    }

    let record = sdk::account()?;
    let cookie = account::cookie_of(&record["secret"])?;
    let url = format!("{}/v1/chat/completions?{CLIENT_QUERY}", client::CHAT2_ORIGIN);
    let headers = json!({
        "Content-Type": "application/json",
        "Accept": "text/event-stream",
        "User-Agent": CLIENT_UA,
        "Cookie": cookie
    });
    let response = match http::open_timeout("POST", &url, headers, Some(&upstream_body), CHAT_TIMEOUT_MS) {
        Ok(response) => response,
        Err(error) => return Err(finalize_error(error, &cookie)),
    };
    if !(200..300).contains(&response.status) {
        let status = response.status;
        let bytes = response.bytes(4 * 1024 * 1024)?;
        let error = errors::from_bytes(status, &bytes);
        return Err(finalize_error(error, &cookie));
    }
    let mut out = StreamOut::new(&requested_model);
    match consume_response(response, &mut out) {
        Ok(()) => Ok(()),
        Err(error) => {
            let error = finalize_error(error, &cookie);
            if out.started {
                sdk::stream_event(&errors::event(&error))?;
            }
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_messages_preserves_native_tool_roles() {
        let messages = json!([
            {"role": "system", "content": "sys"},
            {"role": "user", "content": [{"type": "text", "text": "查天气"}]},
            {"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function", "function": {"name": "w", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "晴"}
        ]);
        let out = build_messages(&messages).unwrap();
        assert_eq!(out.len(), 4);
        assert_eq!(out[1]["content"], "查天气");
        assert_eq!(out[2]["content"], Value::Null);
        assert_eq!(out[2]["tool_calls"][0]["id"], "c1");
        assert_eq!(out[3]["role"], "tool");
        assert_eq!(out[3]["tool_call_id"], "c1");
    }

    #[test]
    fn forwards_image_content_parts() {
        let msgs = json!([{"role": "user", "content": [
            {"type": "text", "text": "看图"},
            {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}},
            {"type": "text", "text": "这啥"}
        ]}]);
        let out = build_messages(&msgs).unwrap();
        let content = out[0]["content"].as_array().unwrap();
        assert_eq!(content.len(), 3);
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image_url");
        assert_eq!(content[1]["image_url"]["url"], "data:image/png;base64,AAAA");
        assert_eq!(content[2]["text"], "这啥");
    }

    #[test]
    fn accepts_image_url_string_and_rejects_missing_url() {
        let ok = json!([{"role": "user", "content": [{"type": "image_url", "image_url": "data:image/jpeg;base64,BBBB"}]}]);
        let out = build_messages(&ok).unwrap();
        assert_eq!(out[0]["content"][0]["image_url"]["url"], "data:image/jpeg;base64,BBBB");
        let bad = json!([{"role": "user", "content": [{"type": "image_url", "image_url": {}}]}]);
        let err = build_messages(&bad).unwrap_err();
        assert_eq!(err.status, Some(400));
        assert_eq!(err.code.as_deref(), Some("qwengo_image_invalid"));
    }

    #[test]
    fn plain_text_parts_stay_string() {
        let msgs = json!([{"role": "user", "content": [{"type": "text", "text": "你好"}]}]);
        let out = build_messages(&msgs).unwrap();
        assert_eq!(out[0]["content"], "你好");
    }

    #[test]
    fn extracts_reasoning_and_tool_calls() {
        let choice = json!({
            "index": 0,
            "delta": {
                "reasoning_content": "想一想",
                "content": "你好",
                "tool_calls": [{"id": "call_1", "type": "function", "function": {"name": "CurrentTime", "arguments": "{}"}}]
            },
            "finish_reason": "null"
        });
        let delta = extract_delta(&choice).unwrap();
        assert_eq!(delta["reasoning_content"], "想一想");
        assert_eq!(delta["content"], "你好");
        assert_eq!(delta["tool_calls"][0]["index"], 0);
        assert_eq!(delta["tool_calls"][0]["function"]["name"], "CurrentTime");
    }

    #[test]
    fn detects_error_chunks_but_not_success_msg() {
        let ok = json!({"error_code": 0, "error_msg": "request process success!"});
        assert!(chunk_error(&ok).is_none());
        let bad = json!({"error_code": 500, "error_msg": "模型服务繁忙"});
        assert!(chunk_error(&bad).is_some());
        let bad2 = json!({"error": {"message": "bad request"}});
        assert!(chunk_error(&bad2).is_some());
    }
}
