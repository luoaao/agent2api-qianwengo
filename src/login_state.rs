//! 登录状态：按宿主 `flow` 隔离 key（支持多账号并发登录互不覆盖），CAS 防迟到覆盖，取消写墓碑。

use agent2api_wasm_sdk::{
    self as sdk,
    state::{Scope, Snapshot},
    Error, Result, Value,
};

pub const TTL: i64 = 600_000;

pub fn flow(params: &Value) -> Result<&str> {
    params["flow"]
        .as_str()
        .filter(|value| {
            value.len() <= 256
                && !value.chars().any(char::is_control)
                && value.starts_with("login_")
        })
        .ok_or_else(|| {
            Error::http(400, "主程序未提供可信千问Go 登录流程").with_code("login_flow_required")
        })
}

fn key(flow_id: &str) -> String {
    format!("qwengo-login-{flow_id}")
}

pub fn load(flow_id: &str) -> Result<Snapshot> {
    let state = sdk::state::get(Scope::Login, &key(flow_id), 1)?;
    if !state.compatible {
        return Err(Error::http(409, "千问Go 登录状态版本已变化，请重新发起"));
    }
    Ok(state)
}

fn alive(state: &Value) -> bool {
    !state.is_null()
        && !matches!(state["phase"].as_str(), Some("done" | "cancelled" | "failed"))
        && state["deadline"].as_i64().is_some_and(|at| at > sdk::now())
}

pub fn save_start(flow_id: &str, previous: &Snapshot, value: Value) -> Result<()> {
    if alive(&previous.value) {
        return Err(Error::http(409, "当前千问Go 登录流程已存在，请重新发起"));
    }
    if !sdk::state::compare_exchange(Scope::Login, &key(flow_id), 1, previous.revision, value, TTL)? {
        return Err(Error::http(409, "千问Go 登录状态已变化，请重新发起"));
    }
    Ok(())
}

pub fn save_next(flow_id: &str, previous: &Snapshot, value: Value) -> Result<()> {
    if !alive(&previous.value) {
        return Err(Error::http(409, "千问Go 登录已结束或过期，未保存迟到结果"));
    }
    if !sdk::state::compare_exchange(Scope::Login, &key(flow_id), 1, previous.revision, value, TTL)? {
        return Err(Error::http(409, "千问Go 登录状态已变化，未覆盖新的步骤"));
    }
    Ok(())
}

pub fn finish(flow_id: &str, previous: &Snapshot, value: Value) -> Result<()> {
    let _ = sdk::state::compare_exchange(Scope::Login, &key(flow_id), 1, previous.revision, value, TTL)?;
    Ok(())
}

pub fn live(state: &Snapshot) -> Result<()> {
    if !alive(&state.value) {
        return Err(Error::http(409, "千问Go 登录已结束或过期，请重新发起"));
    }
    Ok(())
}

pub fn nonce() -> Result<String> {
    super::util::random_hex(8)
}

pub fn cancel(flow_id: &str) -> Result<Value> {
    for _ in 0..3 {
        let previous = load(flow_id)?;
        if sdk::state::compare_exchange(
            Scope::Login,
            &key(flow_id),
            1,
            previous.revision,
            serde_json::json!({ "phase": "cancelled" }),
            TTL,
        )? {
            return Ok(Value::Null);
        }
    }
    Err(Error::http(409, "千问Go 登录状态仍在变化，请稍后取消"))
}
