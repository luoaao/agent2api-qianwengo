//! 用量查询：`GET https://member.qianwen.com/api/entitlement/credits/query`（纯 Cookie 实测 200）。
//!
//! 上游结构：
//! `data.scopes`: `[{scope:"WEEKLY"|"5H", usedPercent, freqBalance, freqTotal, refreshAt}]`（频率窗口，单位次数）
//! `data.creditsDetail`: `[{displayName, balance, total, expireAt}]`（体验积分余额与有效期）
//! `data.totalBalance`: 当前总积分余额。

use agent2api_wasm_sdk::{self as sdk, json, Result, Value};

use super::{account, client};

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_i64().map(|n| n as f64)).filter(|n| n.is_finite())
}

fn percent(remaining: f64, limit: f64) -> f64 {
    if limit <= 0.0 { return 0.0; }
    (remaining / limit * 100.0).clamp(0.0, 100.0)
}

fn window(key: &str, label: &str, kind: &str, limit: f64, remaining: f64, unit: &str, resets_at: Option<i64>) -> Value {
    let remaining_percent = percent(remaining, limit);
    let used = (limit - remaining).max(0.0);
    let mut value = json!({
        "key": key,
        "name": label,
        "label": label,
        "window": kind,
        "group": "千问Go 额度",
        "remaining": remaining,
        "limit": limit,
        "used": used,
        "remainingPercent": remaining_percent,
        "usedPercent": 100.0 - remaining_percent,
        "unit": unit,
        "unlimited": false,
        "view": format!("剩余 {remaining_percent:.0}%")
    });
    if let Some(at) = resets_at {
        value["resetsAt"] = json!(at);
    }
    if remaining <= 0.0 {
        value["exhausted"] = json!(true);
    }
    value
}

pub fn query_with_secret(secret: &Value) -> Result<Value> {
    let cookie = account::cookie_of(secret)?;
    let xsrf = account::xsrf_of_secret(secret);
    let nonce = super::util::random_hex(6).unwrap_or_else(|_| sdk::now().to_string());
    let url = format!(
        "{}/api/entitlement/credits/query?{}",
        client::MEMBER_ORIGIN,
        client::common_query("ai_qwen", &cookie, &nonce, sdk::now())
    );
    let payload = client::get_json(&cookie, &xsrf, &url, 30_000, "积分用量查询")?;
    let data = &payload["data"];

    let total_balance = number(&data["totalBalance"]).unwrap_or(0.0).max(0.0);
    let mut limit_total = 0.0;
    let mut credits = Vec::new();
    let mut detail_labels = Vec::new();
    if let Some(details) = data["creditsDetail"].as_array() {
        for item in details {
            let b = number(&item["balance"]).unwrap_or(0.0).max(0.0);
            let t = number(&item["total"]).unwrap_or(0.0).max(b);
            limit_total += t;
            let name = item["displayName"].as_str().unwrap_or("积分");
            detail_labels.push(name.to_string());
            credits.push(json!({
                "key": item["entitlementCode"].as_str().unwrap_or("credits"),
                "name": name,
                "balance": b,
                "limit": t,
                "unit": "积分",
                "snapshot": true
            }));
        }
    }
    if limit_total <= 0.0 {
        limit_total = total_balance.max(1.0);
    }

    let mut windows = Vec::new();
    let mut quota_sources = Vec::new();
    if let Some(scopes) = data["scopes"].as_array() {
        for scope in scopes {
            let kind = scope["scope"].as_str().unwrap_or("");
            let total = number(&scope["freqTotal"]).unwrap_or(0.0);
            if total <= 0.0 {
                continue;
            }
            // 注意：上游 freqBalance 与 freqTotal 不成比例（两个窗口常同为 67），已用比例以 usedPercent 为准。
            let used_pct = number(&scope["usedPercent"]).unwrap_or(0.0).clamp(0.0, 100.0);
            let remain_pct = (100.0 - used_pct).max(0.0);
            let resets = scope["refreshAt"].as_i64().filter(|at| *at > 0);
            match kind {
                "5H" => {
                    windows.push(window("5h_freq", "5 小时频率额度", "5h", 100.0, remain_pct, "%", resets));
                    quota_sources.push(json!({
                        "id": "5h_freq", "label": "千问Go 5 小时频率额度", "provider": "qwen-go",
                        "unit": "%", "remaining": remain_pct, "total": 100.0, "used": used_pct,
                        "remainingPercent": remain_pct, "unlimited": false, "resetsAt": resets
                    }));
                }
                "WEEKLY" => {
                    windows.push(window("weekly_freq", "每周频率额度", "weekly", 100.0, remain_pct, "%", resets));
                    quota_sources.push(json!({
                        "id": "weekly_freq", "label": "千问Go 每周频率额度", "provider": "qwen-go",
                        "unit": "%", "remaining": remain_pct, "total": 100.0, "used": used_pct,
                        "remainingPercent": remain_pct, "unlimited": false, "resetsAt": resets
                    }));
                }
                _ => {}
            }
        }
    }
    // 积分余额也加一个窗口方便进度条直观看剩余积分比例
    windows.push(window("credits", "体验积分余额", "daily", limit_total, total_balance, "积分", data["creditsDetail"][0]["expireAt"].as_i64()));
    quota_sources.push(json!({
        "id": "credits", "label": format!("千问Go 体验积分（{}）", detail_labels.join("、")), "provider": "qwen-go",
        "unit": "积分", "remaining": total_balance, "total": limit_total, "used": (limit_total - total_balance).max(0.0),
        "remainingPercent": percent(total_balance, limit_total), "unlimited": false
    }));

    Ok(json!({
        "available": total_balance,
        "unit": "积分",
        "windows": windows,
        "credits": credits,
        "quotaSources": quota_sources,
        "wallets": [],
        "warnings": [],
        "raw": payload
    }))
}

pub fn query() -> Result<Value> {
    let record = sdk::account()?;
    query_with_secret(&record["secret"])
}

#[cfg(test)]
mod tests {
    #[test]
    fn percent_bounds() {
        assert_eq!(super::percent(50.0, 100.0), 50.0);
        assert_eq!(super::percent(0.0, 0.0), 0.0);
    }
}
