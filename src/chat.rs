//! 千问Go 对话：`POST https://chat2.qianwen.com/api/v1/chat`（标准 HTTP SSE）。
//!
//! 已实测（纯 HTTP，不带任何 `clt-acs` 或 baxia 签名头）：
//! - 请求体必须是完整模板（`incremental_strategy:1` 等字段不能随意删，否则返回 200 空流）；
//! - SSE 事件里 `data.messages[]` 的 `mime_type` 为：
//!   - `signal/post` / `heart/iframe`：意图信号与心跳，忽略；
//!   - `multi_load/iframe`：正文快照（`content` 是**累积全量文本**，`status` 为 `processing` 或 `complete`）；
//!   - `claw/lifecycle_end`：结束标记（与最后一帧一起出现）；
//! - 结束判定：`data.extra_info.agent_state == "finished"` 或正文帧 `status == "complete"`；
//! - 若 SSE 流空或未给正文，轮询只读接口 `GET https://chat2-api.qianwen.com/api/v1/session/req/detail`
//!   直到 `data.event == "complete"` / `agent_state == "finished"`，取 `response_messages` 正文与 `chat_error_msg`；
//! - 上游不支持外部 OpenAI `tools` 原生 function calling：按官方 skill「文本工具模拟」规范接入
//!   `sdk::tool_bridge::ToolBridge`（声明工具时注入工具协议，回包解析为标准 tool_calls 流式块；
//!   未声明工具时显式拒绝孤立的 tool/tool_calls 历史之外按可读上下文整理；绝不静默丢弃工具定义）。
//! - 图片输入不支持：显式返回 400，不静默忽略。

use agent2api_wasm_sdk::{self as sdk, http, json, sse::SseDecoder, Error, Result, Value};

use super::{account, client, errors, models, util};

const CHAT_TIMEOUT_MS: u64 = 240_000;
const DETAIL_TIMEOUT_SECS: u64 = 45;
/// 文本模拟工具与上下文总字符预算（官方规范要求的 prompt 字符预算上限）。
pub const MAX_PROMPT_CHARS: usize = 80_000;
const TOOL_EMPHASIS: &str = "\n\n重要：本会话已启用客户端工具桥，你就是通过这些工具工作的，不要回答『我没有工具』。需要调工具时严格只输出规定格式 JSON，不要解释、不要加代码块，也不要去执行你自身的云端工具来代替。";

/// 把 OpenAI messages 整理为完整上下文文本；`tool_mode` 时输出含 tool_call_id / tool_calls 的 JSON 历史供 ToolBridge 使用。
fn flatten_prompt(messages: &Value, tool_mode: bool) -> Result<String> {
    let rows = messages
        .as_array()
        .filter(|rows| !rows.is_empty())
        .ok_or_else(|| Error::http(400, "千问Go 请求缺少 messages"))?;
    if rows.len() > 2000 {
        return Err(Error::http(413, format!("千问Go 单次消息历史过长（{} 条，最多 2000 条）", rows.len())));
    }
    for row in rows {
        if !row.is_object() {
            return Err(Error::http(400, "千问Go messages 项必须是对象"));
        }
        let role = row["role"].as_str().unwrap_or("");
        if !matches!(role, "system" | "developer" | "user" | "assistant" | "tool" | "function") {
            return Err(Error::http(400, format!("千问Go 不支持的消息角色：{role}")));
        }
    }

    if tool_mode {
        // ToolBridge 模式：完整保留角色、tool_call_id、tool_calls 与工具返回，序列化为 JSON 对话。
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let mut item = json!({
                "role": row["role"].as_str().unwrap_or("user"),
                "content": content_text(&row["content"])?,
            });
            if row.get("tool_call_id").is_some_and(|v| !v.is_null()) {
                item["tool_call_id"] = row["tool_call_id"].clone();
            }
            if row.get("name").is_some_and(|v| v.is_string()) {
                item["name"] = row["name"].clone();
            }
            if let Some(calls) = row["tool_calls"].as_array().filter(|a| !a.is_empty()) {
                item["tool_calls"] = json!(calls);
            }
            items.push(item);
        }
        return serde_json::to_string(&items).map_err(|_| Error::http(400, "千问Go 对话历史序列化失败"));
    }

    let mut pieces: Vec<(String, String)> = Vec::with_capacity(rows.len());
    for row in rows {
        let raw_role = row["role"].as_str().unwrap_or("user");
        let label = match raw_role {
            "system" | "developer" => "系统要求",
            "assistant" => "助手",
            "tool" | "function" => "工具执行结果",
            _ => "用户",
        };
        let mut text = content_text(&row["content"])?;
        if let Some(calls) = row["tool_calls"].as_array().filter(|a| !a.is_empty()) {
            text.push_str("\n[历史工具调用] ");
            text.push_str(&Value::Array(calls.clone()).to_string());
        }
        if !text.trim().is_empty() {
            pieces.push((label.to_string(), text));
        }
    }
    if pieces.is_empty() {
        return Err(Error::http(400, "千问Go 请求 messages 中没有有效文本内容"));
    }
    if pieces.len() == 1 {
        return Ok(pieces[0].1.clone());
    }
    // 预算控制：优先保留系统要求与最近对话（预留 tool_mode 指令余量）
    let budget = MAX_PROMPT_CHARS - 8000;
    let mut total: usize = pieces.iter().map(|(_, t)| t.len()).sum();
    let mut start = 0;
    let keep_system = pieces[0].0 == "系统要求";
    while total > budget && start + 1 < pieces.len() {
        if keep_system && start == 0 && pieces.len() > 2 {
            start = 1;
            total = total.saturating_sub(pieces[1].1.len());
            continue;
        }
        total = total.saturating_sub(pieces[start].1.len());
        start += 1;
    }
    let mut out = String::from("请结合以下多轮对话上下文回答最后一轮用户的问题：\n\n");
    for (label, text) in &pieces[start..] {
        out.push('【');
        out.push_str(label);
        out.push_str("】\n");
        out.push_str(text);
        out.push_str("\n\n");
    }
    Ok(out)
}

fn content_text(content: &Value) -> Result<String> {
    match content {
        Value::Null => Ok(String::new()),
        Value::String(s) => Ok(s.clone()),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                let kind = part["type"].as_str().unwrap_or("");
                match kind {
                    "text" | "input_text" => {
                        out.push_str(part["text"].as_str().unwrap_or(""));
                    }
                    "image_url" | "image" | "input_image" => {
                        return Err(Error::http(400, "千问Go 插件当前不支持图片输入，请去掉图片后重试").with_code("qwengo_images_unsupported"));
                    }
                    _ => {}
                }
            }
            Ok(out)
        }
        _ => Err(Error::http(400, "千问Go 消息 content 必须是字符串或文本块数组")),
    }
}

/// 去掉 Agent 过程话术里的 `[(turn_N)]` 内部轮次标记：优先取最后一个标记后的正文，无标记则取全文。
pub fn clean_answer(raw: &str) -> String {
    let s = raw.trim();
    let mut result = s;
    if let Some(pos) = s.rfind("[(turn_") {
        if let Some(end_rel) = s[pos..].find(']') {
            let after = s[pos + end_rel + 1..].trim();
            if !after.is_empty() {
                result = after;
            }
        }
    }
    // 移除任何残留的 [(turn_X)] 标记
    let mut cleaned = String::with_capacity(result.len());
    let mut rest = result;
    while let Some(pos) = rest.find("[(turn_") {
        cleaned.push_str(&rest[..pos]);
        if let Some(end_rel) = rest[pos..].find(']') {
            rest = &rest[pos + end_rel + 1..];
        } else {
            rest = &rest[pos..];
            break;
        }
    }
    cleaned.push_str(rest);
    cleaned.trim().to_string()
}

fn build_upstream_body(requested_model: &str, prompt: &str) -> Result<(Value, String, String, String)> {
    let (model_code, model_tier) = models::resolve_model(requested_model);
    let ts = sdk::now();
    let nonce: String = util::random_hex(6)?.chars().take(11).collect();
    let cookie = account::cookie_of(&sdk::account()?["secret"])?;
    let qs = client::common_query("ai_workassist", &cookie, &nonce, ts);
    let req_id = util::random_hex(16)?;
    let session_id = format!("agent:main:{}", util::random_hex(16)?);
    let topic_id = super::util::random_hex(12)?;
    let biz_data = json!({
        "origin_entrance": "chat_common",
        "gen_doc_card": true,
        "long_text_enable": true
    })
    .to_string();

    let mut body = json!({
        "req_id": req_id,
        "parent_req_id": "0",
        "messages": [{
            "mime_type": "text/plain",
            "content": prompt,
            "meta_data": { "ori_query": prompt, "is_default_query": "0" },
            "status": "complete"
        }],
        "scene": "chat",
        "sub_scene": "chat",
        "scene_param": "continue_chat",
        "session_id": session_id,
        "biz_id": "ai_assistant",
        "topic_id": format!("{}{}", "qw", topic_id),
        "model": model_code,
        "from": "kkframenew_office_assistant",
        "protocol_version": "v2",
        "messages_merge": false,
        "chat_client": "native",
        "bucket": {},
        "chat_entry": "home",
        "chat_mode": "office_assistant",
        "client_tm": ts.to_string(),
        "debug": "",
        "display_ext": "",
        "incremental_strategy": 1,
        "intent_scene": "",
        "is_nu": "0",
        "new_install": "0",
        "session_type": Value::Null,
        "timestamp": ts,
        "transfer_memory_info": "",
        "deep_search": 0,
        "ai_tool_scene": "",
        "temporary": false,
        "biz_data": biz_data,
        "session_scene": "office_assistant",
        "params_extra": { "supports_cowork": "true" }
    });
    if let Some(tier) = model_tier {
        body["model_tier"] = json!(tier);
    }
    Ok((body, qs, session_id, req_id))
}

struct StreamOut {
    id: String,
    created: i64,
    model: String,
    started: bool,
}

impl StreamOut {
    fn new(model: &str) -> Self {
        Self {
            id: format!("chatcmpl-qwgo-{}", util::random_hex(12).unwrap_or_else(|_| sdk::now().to_string())),
            created: sdk::now() / 1000,
            model: model.to_string(),
            started: false,
        }
    }
    fn emit(&mut self, delta: Value, finish: Option<&str>) -> Result<()> {
        if !self.started {
            sdk::stream_head(200)?;
            self.started = true;
        }
        let chunk = json!({
            "id": self.id,
            "object": "chat.completion.chunk",
            "created": self.created,
            "model": self.model,
            "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }]
        });
        sdk::stream_event(&chunk)
    }
}

fn emit_text_as_stream(model: &str, text: &str) -> Result<()> {
    let mut out = StreamOut::new(model);
    out.emit(json!({ "role": "assistant", "content": "" }), None)?;
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let end = (i + 32).min(chars.len());
        let piece: String = chars[i..end].iter().collect();
        out.emit(json!({ "content": piece }), None)?;
        i = end;
    }
    out.emit(json!({}), Some("stop"))?;
    sdk::stream_bytes(b"data: [DONE]\n\n")?;
    Ok(())
}

fn emit_tool_bridge_stream(model: &str, text: &str, bridge: &sdk::tool_bridge::ToolBridge) -> Result<()> {
    let mut message = bridge.message(text)?;
    let reason = if message["tool_calls"].as_array().is_some_and(|a| !a.is_empty()) {
        if let Some(calls) = message["tool_calls"].as_array_mut() {
            for (index, call) in calls.iter_mut().enumerate() {
                call["index"] = json!(index);
            }
        }
        "tool_calls"
    } else {
        "stop"
    };
    if message.get("role").is_none() {
        message["role"] = json!("assistant");
    }
    let mut out = StreamOut::new(model);
    out.emit(message, None)?;
    out.emit(json!({}), Some(reason))?;
    sdk::stream_bytes(b"data: [DONE]\n\n")?;
    Ok(())
}

fn poll_detail_fallback(cookie: &str, xsrf: &str, session_id: &str, req_id: &str) -> Result<String> {
    let extra_q = format!(
        "&session_id={}&req_id={}",
        util::url_encode(session_id),
        util::url_encode(req_id)
    );
    for _ in 0..22 {
        let url = format!(
            "{}/api/v1/session/req/detail?{}{}",
            client::CHAT2_API_ORIGIN,
            client::common_query("ai_workassist", cookie, "detailpoll", sdk::now()),
            extra_q
        );
        match client::get_json(cookie, xsrf, &url, 20_000, "查询千问Go 结果详情") {
            Ok(payload) => {
                let data = &payload["data"];
                let ei = &data["extra_info"];
                let done = data["event"].as_str() == Some("complete")
                    || ei["agent_state"].as_str() == Some("finished")
                    || (data["response_messages"].as_array().is_some_and(|arr| !arr.is_empty()
                        && arr.iter().all(|m| m["status"].as_str() == Some("complete"))));
                if done {
                    let err_code = data["chat_error_code"].as_str().unwrap_or("0").to_string();
                    let err_msg = data["chat_error_msg"].as_str().unwrap_or("").trim().to_string();
                    if (err_code != "0" && !err_code.is_empty()) || !err_msg.is_empty() {
                        return Err(errors::http_error(400, &json!({ "error_msg": if err_msg.is_empty() { format!("code {err_code}") } else { err_msg } })));
                    }
                    let mut out = String::new();
                    if let Some(rows) = data["response_messages"].as_array() {
                        for m in rows {
                            if m["mime_type"].as_str() == Some("multi_load/iframe") || m["content"].is_string() {
                                if let Some(c) = m["content"].as_str().filter(|s| !s.trim().is_empty()) {
                                    if !out.is_empty() { out.push_str("\n\n"); }
                                    out.push_str(c);
                                }
                            }
                        }
                    }
                    let cleaned = clean_answer(&out);
                    if !cleaned.is_empty() {
                        return Ok(cleaned);
                    }
                    return Err(Error::http(502, "千问Go 任务已完成但未返回文本内容（可能是纯文件/卡片任务）").with_code("qwengo_empty_result"));
                }
            }
            Err(e) => {
                if account::is_auth_error(&e) {
                    return Err(e);
                }
            }
        }
        sdk::sleep(2000)?;
    }
    Err(Error::http(504, format!("千问Go 结果查询超过 {DETAIL_TIMEOUT_SECS} 秒未完成，请稍后再试")).with_code("qwengo_detail_timeout"))
}

pub fn forward(mut params: Value) -> Result<()> {
    let wire_model = params["wire_model"].as_str().map(str::to_string);
    let body = sdk::take_body(&mut params).unwrap_or(Value::Null);
    if !body.is_object() {
        return Err(Error::http(400, "千问Go 请求体必须是 JSON 对象"));
    }
    // ToolBridge 文本工具模拟：校验并解析 tools / tool_choice（最多 256 个 function 工具）
    let bridge = sdk::tool_bridge::ToolBridge::new(&body)?;
    let requested_model = wire_model
        .or_else(|| body["model"].as_str().map(str::to_string))
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| Error::http(400, "千问Go 请求缺少模型 model"))?;
    let history_text = flatten_prompt(&body["messages"], bridge.active())?;
    let prompt = if bridge.active() {
        format!("{}{}\n\n以下为完整客户端对话历史（JSON）：\n{}", bridge.instruction(), TOOL_EMPHASIS, history_text)
    } else {
        history_text
    };
    let prompt_chars = prompt.chars().count();
    if prompt_chars > MAX_PROMPT_CHARS {
        return Err(Error::http(
            400,
            format!("千问Go 单次上下文超出字符预算（{prompt_chars} 字符，上限 {MAX_PROMPT_CHARS} 字符，含工具声明），请缩短上下文或减少工具数量"),
        )
        .with_code("qwengo_prompt_budget_exceeded"));
    }

    let record = sdk::account()?;
    let secret = &record["secret"];
    let cookie = account::cookie_of(secret)?;
    let xsrf = account::xsrf_of_secret(secret);

    let (body_json, qs, session_id, req_id) = build_upstream_body(&requested_model, &prompt)?;
    let url = format!("{}/api/v1/chat?{qs}", client::CHAT2_ORIGIN);
    let mut headers = client::base_headers(&cookie, &xsrf);
    headers["Content-Type"] = json!("application/json");
    headers["Accept"] = json!("application/json, text/event-stream, text/plain, */*");
    headers["prod_id"] = json!("tongyi");

    let result = (|| -> Result<String> {
        let mut response = http::open_timeout("POST", &url, headers, Some(&body_json), CHAT_TIMEOUT_MS)?;
        if !(200..300).contains(&response.status) {
            let status = response.status;
            let bytes = response.bytes(4 * 1024 * 1024)?;
            return Err(errors::from_bytes(status, &bytes));
        }
        let ct = response.headers["content-type"].as_str().unwrap_or("").to_ascii_lowercase();
        let mut last_text = String::new();
        let mut finished = false;

        if ct.contains("application/json") {
            let bytes = response.bytes(4 * 1024 * 1024)?;
            return Err(errors::from_bytes(502, &bytes));
        }

        let start = sdk::now();
        let mut decoder = SseDecoder::default();
        let handle_event = |data: &str, last_text: &mut String, finished: &mut bool| -> Result<()> {
            let trimmed = data.trim();
            if trimmed.is_empty() || trimmed == "[DONE]" {
                return Ok(());
            }
            for sub in trimmed.lines().map(str::trim).filter(|l| !l.is_empty()) {
                let Ok(value) = serde_json::from_str::<Value>(sub) else { continue; };
                let err_code = value.get("err_code").or_else(|| value.get("error_code"));
                if let Some(ec) = err_code {
                    let is_err = match ec { Value::Number(n) => n.as_i64() != Some(0), Value::String(s) => s != "0" && !s.is_empty(), _ => false };
                    if is_err {
                        return Err(errors::http_error(502, &value));
                    }
                }
                let data_obj = &value["data"];
                let agent_state = data_obj["extra_info"]["agent_state"].as_str().unwrap_or("");
                if agent_state == "finished" {
                    *finished = true;
                }
                if let Some(msgs) = data_obj["messages"].as_array() {
                    for m in msgs {
                        if m["mime_type"].as_str() == Some("multi_load/iframe") {
                            if let Some(c) = m["content"].as_str().filter(|s| !s.is_empty()) {
                                *last_text = c.to_string();
                                if m["status"].as_str() == Some("complete") {
                                    *finished = true;
                                }
                            }
                        }
                    }
                }
            }
            Ok(())
        };

        while !finished && sdk::now().saturating_sub(start) < (CHAT_TIMEOUT_MS as i64) {
            match response.read() {
                Ok(Some(bytes)) => {
                    for d in decoder.push(&bytes)? {
                        handle_event(&d, &mut last_text, &mut finished)?;
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    if last_text.is_empty() {
                        return Err(e);
                    }
                    break;
                }
            }
        }
        for d in decoder.push(b"\n\n")? {
            handle_event(&d, &mut last_text, &mut finished)?;
        }
        if finished && !last_text.trim().is_empty() {
            return Ok(clean_answer(&last_text));
        }
        // SSE 空或未完成 → 详情接口兜底
        poll_detail_fallback(&cookie, &xsrf, &session_id, &req_id)
    })();

    match result {
        Ok(final_text) if !final_text.trim().is_empty() && bridge.active() => emit_tool_bridge_stream(&requested_model, &final_text, &bridge),
        Ok(final_text) if !final_text.trim().is_empty() => emit_text_as_stream(&requested_model, &final_text),
        Ok(_) => Err(Error::http(502, "千问Go 未返回文本答案").with_code("qwengo_empty_result")),
        Err(mut e) => {
            if account::is_auth_error(&e) {
                e.status = Some(401);
                e.code = Some("qwengo_token_expired".to_string());
                e.message = format!("{}（千问 Cookie 已失效，请重新短信登录或更新 Cookie）", e.message);
            }
            e.message = e.message.replace(&cookie, "[凭据已隐藏]");
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_turn_markers_and_prefix() {
        assert_eq!(clean_answer("收到，为你准备。[(turn_1)]杭州很美。"), "杭州很美。");
        assert_eq!(clean_answer("秋是风凉叶落。"), "秋是风凉叶落。");
        assert_eq!(clean_answer("plain [(turn_2)] 最后答案"), "最后答案");
    }

    #[test]
    fn flatten_plain_and_tool_modes() {
        assert!(flatten_prompt(&json!([{"role":"user","content":"你好"}]), false).unwrap().contains("你好"));
        let multi = json!([
            {"role":"user","content":"查天气"},
            {"role":"assistant","content":null,"tool_calls":[{"id":"c1","type":"function","function":{"name":"w","arguments":"{}"}}]},
            {"role":"tool","tool_call_id":"c1","content":"晴"}
        ]);
        let t = flatten_prompt(&multi, true).unwrap();
        assert!(t.contains("tool_call_id") && t.contains("晴"));
        let plain = flatten_prompt(&multi, false).unwrap();
        assert!(plain.contains("工具执行结果"));
    }
}
