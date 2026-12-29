//! 福利与活动进度只读查询（`claim.status`）。
//!
//! 实测协议（来自客户端抓包报告 + 本机复核）：
//! - `GET https://coral3.qianwen.com/qwen/points/query?appId=_dft_qwen_free_points_act&kps=<kps>`
//!   只认 URL 参数 `kps`（客户端 `kps_wg` 令牌），不需要 Cookie 或签名头即可返回该账号真实任务进度。
//! - `GET https://coral3.qianwen.com/qwen/yearEndBoost/queryHome?appId=qwen_year_end_boost_play&kps=<kps>`
//!   同样只认 `kps`，返回邀请码填写状态与已邀请人数。
//! - 所有提交类写接口（签到 `signin/signIn`、领取 `receivePoints`、邀请助力 `invite/assist`）均强制
//!   要求客户端原生无线保镖 `sign`（非客户端环境官方 H5 直接抛「当前客户端不支持活动签名」）。
//!   因此本模块严格遵守规范：**只做只读查询，绝不标 `claimable` 出死领取按钮，绝不伪造签名提交写请求**。

use agent2api_wasm_sdk::{self as sdk, http, json, Result, Value};

use super::{client, util};

const ACT_APP_ID: &str = "_dft_qwen_free_points_act";
const BOOST_APP_ID: &str = "qwen_year_end_boost_play";

fn num(v: &Value) -> i64 {
    v.as_i64().or_else(|| v.as_f64().map(|n| n as i64)).unwrap_or(0)
}

fn get_kps(secret: &Value) -> String {
    secret["kps"].as_str().unwrap_or("").trim().to_string()
}

fn points_get(endpoint: &str, kps: &str, app_id: &str) -> Result<Value> {
    let url = format!(
        "https://coral3.qianwen.com{endpoint}?appId={}&kps={}",
        app_id,
        util::url_encode(kps)
    );
    let headers = json!({
        "User-Agent": client::UA,
        "Accept": "application/json, text/plain, */*",
        "Origin": "https://b.qianwen.com",
        "Referer": "https://b.qianwen.com/"
    });
    let resp = http::open_timeout("GET", &url, headers, None, 20_000)?;
    let status = resp.status;
    let bytes = resp.bytes(2 * 1024 * 1024)?;
    if !(200..300).contains(&status) {
        return Err(sdk::Error::http(502, format!("福利进度查询 HTTP {status}")));
    }
    let payload: Value = serde_json::from_slice(&bytes)
        .map_err(|_| sdk::Error::http(502, "福利进度查询返回非 JSON"))?;
    Ok(payload)
}

fn campaign(id: &str, title: &str, desc: &str, status: &str, amount: i64, ends_at: Option<i64>) -> Value {
    let mut c = json!({
        "campaignId": id,
        "title": title,
        "description": desc,
        "status": status,
        "startsAt": null,
        "expiresAt": null,
        "claimedAt": null,
        "validDays": null
    });
    if amount > 0 {
        c["amount"] = json!(amount);
        c["unit"] = json!("积分");
    }
    c["endsAt"] = json!(ends_at.unwrap_or(0));
    c
}

fn is_rewarded(node: &Value) -> bool {
    node["rewarded"].as_bool() == Some(true) || node["state"].as_str() == Some("Rewarded")
}

fn is_reachable_claimable(node: &Value) -> bool {
    let state = node["state"].as_str().unwrap_or("");
    let reward = node["rewardStatus"].as_str().unwrap_or("");
    matches!(state, "Claimable" | "CanReward" | "Finished" | "Success" | "Completed")
        || matches!(reward, "CLAIMABLE" | "REWARDABLE" | "READY")
}

pub fn status(params: &Value) -> Result<Value> {
    let record = sdk::account().unwrap_or(json!({}));
    let secret = if !record["secret"].is_null() { record["secret"].clone() } else { params["secret"].clone() };
    let kps = get_kps(&secret);
    if kps.is_empty() {
        return Ok(json!({
            "campaigns": [],
            "notice": "未配置客户端 kps：请在添加/更新账号的 kps 字段中粘贴客户端抓包里的 kps 值（或直接粘贴含 kps 参数的活动链接），保存后再点「查询活动」即可显示福利进度。"
        }));
    }

    let payload = points_get("/qwen/points/query", &kps, ACT_APP_ID)?;
    let code = payload["code"].as_str().unwrap_or("");
    if !payload["success"].as_bool().unwrap_or(false) || code != "OK" {
        let msg = payload["msg"].as_str().or_else(|| payload["message"].as_str()).unwrap_or(code);
        return Ok(json!({
            "campaigns": [],
            "notice": format!("福利接口返回 {msg}（若提示 NEED_LOGIN 说明 kps 已过期，请重新复制最新 kps 更新到账号）")
        }));
    }

    let data = &payload["data"];
    let ends_at = data["endTime"].as_i64();
    let mut campaigns = Vec::new();

    // 2. 福利任务（每月免费补给 MONTHLY / 每周进阶礼 ADVANCE 子任务）
    if let Some(tasks) = data["tasks"].as_array() {
        for t in tasks {
            let ttype = t["taskType"].as_str().unwrap_or("");
            if ttype == "MONTHLY" {
                let rewarded = is_rewarded(t);
                let amount = num(&t["amount"]);
                let title = t["title"].as_str().unwrap_or("每月免费补给");
                let desc = if rewarded {
                    format!("本月 {} 积分已领取到账，下月再来（手动领取于客户端活动页）", amount)
                } else if is_reachable_claimable(t) || t["completed"].as_bool() == Some(true) {
                    format!("本月 {} 积分已满足领取条件！因官方要求客户端原生签名，请前往千问客户端/APP 活动页手动点领取", amount)
                } else if t["state"].as_str() == Some("NEED_LOGIN") {
                    "任务进度需客户端完整令牌识别，请在客户端活动页查看".to_string()
                } else {
                    t["subTitle"].as_str().unwrap_or("每月可手动领取一次积分补给").to_string()
                };
                campaigns.push(campaign(
                    &format!("monthly_{}", t["taskId"].as_i64().unwrap_or(0)),
                    title,
                    &desc,
                    if rewarded { "claimed" } else { "ineligible" },
                    amount,
                    ends_at,
                ));
            } else {
                // ADVANCE 周进阶礼主任务显示总进度，子任务分阶段列出
                let subs = t.get("subTasks").and_then(Value::as_array).cloned().unwrap_or_default();
                if subs.is_empty() {
                    continue;
                }
                for s in &subs {
                    let rewarded = is_rewarded(s);
                    let amount = num(&s["amount"]);
                    let progress = num(&s["progress"]).max(num(&t["progress"]));
                    let target = num(&s["target"]);
                    let st_title = s["title"].as_str().unwrap_or("阶段奖励");
                    let desc = if rewarded {
                        format!("已领取到账（本周累计消耗 {progress} 积分）")
                    } else if is_reachable_claimable(s) || progress >= target {
                        format!("本周已消耗 {progress}/{target} 积分，已达标！请在千问客户端/APP 活动页手动领取（需客户端原生签名）")
                    } else {
                        format!("本周已消耗 {progress}/{target} 积分（还差 {} 积分达标，去客户端千问Go 对话消耗达标后手动领）", (target - progress).max(0))
                    };
                    let st = if rewarded { "claimed" } else { "ineligible" };
                    campaigns.push(campaign(
                        &format!("task_{}", s["taskId"].as_i64().unwrap_or(0)),
                        &format!("{} · {}", t["title"].as_str().unwrap_or("每周进阶礼"), st_title),
                        &desc,
                        st,
                        amount,
                        ends_at,
                    ));
                }
            }
        }
    }

    // 1. 会员每日签到状态（只读）
    let sign = &data["signInStatus"];
    if sign.is_object() {
        let title = sign["signAwardTitle"].as_str().unwrap_or("会员每日签到");
        let today_finish = sign["todayFinish"].as_bool().unwrap_or(false);
        let today_pt = num(&sign["todaySignPoint"]);
        let can_sign = data["canSignIn"].as_bool().unwrap_or(false);
        let desc = if !data["member"].as_bool().unwrap_or(false) {
            "该活动为付费会员专享，当前免费号不可参与签到（开通会员后可在客户端活动页签到）".to_string()
        } else if today_finish {
            "今日已完成签到".to_string()
        } else if can_sign {
            "今日可签到，请前往千问客户端/APP 活动页手动签到".to_string()
        } else {
            sign["signAwardText"].as_str().unwrap_or("当前不可签到").to_string()
        };
        campaigns.push(campaign(
            "daily_sign",
            title,
            &desc,
            if today_finish { "claimed" } else { "ineligible" },
            today_pt,
            ends_at,
        ));
    }


    // 3. 年终邀请福利（纯 kps 只读，失败不影响主列表）
    if let Ok(boost) = points_get("/qwen/yearEndBoost/queryHome", &kps, BOOST_APP_ID) {
        if boost["code"].as_str() == Some("OK") {
            let info = &boost["data"]["inviteInfo"];
            let filled = info["inviteCodeFilled"].as_bool().unwrap_or(false);
            let invited = num(&info["invitedCount"]);
            let max_inv = num(&info["maxInviteCount"]).max(10);
            let desc = format!(
                "当前账号{}填写过好友邀请码；已成功邀请 {}/{} 人（新用户首次登录客户端/APP 后可在活动页手动填写邀请码，需原生签名插件不代填）",
                if filled { "已" } else { "尚未" },
                invited,
                max_inv
            );
            campaigns.push(campaign("year_end_invite", "年终邀请状态", &desc, "ineligible", 0, boost["data"]["endTime"].as_i64()));
        }
    }

    Ok(json!({
        "campaigns": campaigns,
        "notice": "福利进度为实时只读查询（走客户端 kps 令牌）。官方签到/领取强制要求客户端原生安全签名，插件不伪造签名代领，达标后请在千问电脑版/APP 活动页手动点领取，积分到账同一账号后 API 可直接使用。"
    }))
}

/// 安全兜底：即便上游调用方触发了 `claim`，也绝不发起任何写请求。
pub fn claim() -> Value {
    json!({
        "outcome": "inactive",
        "message": "插件仅提供福利进度只读查询；签到与领取需官方客户端原生签名，请在千问电脑版/APP 活动页手动完成。"
    })
}

