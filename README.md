# 千问Go（agent2api-wasm-qwen-go）

接入千问网页版 **「千问Go!」个人助理工作台**（`https://www.qianwen.com/chat/workbench`）的 Agent2API 第三方 WASM Provider 插件（Rust + `agent2api-wasm-sdk`，`wasm32-unknown-unknown` 零 WASI）。

> 非官方第三方插件，与阿里巴巴/千问官方无关。当前为本地自用版本，代码与社区收录规则保持独立。

## 功能特性

- **分组**：`provider_category: "agent"`（agent 分组，provider id `qwen-go`）。
- **两种登录入口**（均走宿主原生登录表单，无自带 `ui/`）：
  - **手机号短信验证码登录**：窗口内纯 HTTP 交互（`sendSms.do` → `login.do`），未注册号码自动注册，全程不跳外部网页；多个账号并发登录按 flow 隔离状态互不覆盖。
  - **粘贴网页 Cookie**：从已登录 `qianwen.com` 的浏览器复制 Cookie（至少含 `tongyi_sso_ticket` 和 `tongyi_sso_ticket_hash`）粘贴导入。
  - 登录后用官方只读接口 `member/info` 在线校验并取真实数字 `userId` 作为账号唯一身份，同一账号用不同方式重复添加会自动合并。
- **客户端原生 OpenAI 兼容对话（0.1.4）**：`POST https://chat2.qianwen.com/v1/chat/completions`（纯 HTTP + 双 Cookie + 非空 `ut` 参数，不带 `sign_type`/`sign` 与无线保镖头即可）；原生支持 OpenAI `messages`、流式 SSE（`content` / `reasoning_content` / `usage`），上下文 1,000,000 tokens。
- **原生工具调用（0.1.4）**：直接透传外部 OpenAI `tools`（含 `tool_choice` / `parallel_tool_calls`），解析上游标准 `delta.tool_calls` 与 `finish_reason: "tool_calls"`，支持多轮 `role: "tool"` 工具结果回传；模型元数据声明 `supportsToolCall: true`、`toolCallEmulated: false`、`supportsReasoning: true`，不再使用 ToolBridge 文本模拟。
- **多模态图片输入（0.1.5）**：透传 OpenAI `content` 数组中的 `image_url`（本地 base64 data URL 内联，与客户端一致；支持单条消息多图），同一原生接口直接识别，无需上传接口；`deepseek-v4-pro` 上游不支持图片（模型元数据 `supportsImages: false`），其余 12 个模型均支持。
- **用量查询**：查询积分余额与 5 小时 / 每周频率额度窗口（按上游 `usedPercent` 换算剩余百分比）。

## 模型与积分倍率

| 目录模型 ID | 上游模型 / 档位 | 类型 | 积分倍率 |
| --- | --- | --- | --- |
| `qwen-go-lite` | 智能·极速（`model_tier: lite`） | 智能档 | 0.1x |
| `qwen-go-standard` | 智能·标准（`model_tier: standard`） | 智能档 | 0.3x |
| `qwen-go-advanced` | 智能·高级（`model_tier: advanced`） | 智能档 | 0.5x |
| `qwen4.0-max-preview` | Qwen4-Max | 具体模型 | 0.45x |
| `qwen3.8-max` | Qwen3.8-Max | 具体模型 | 0.7x |
| `qwen3.8-flash` | Qwen3.8-Flash | 具体模型 | 0.05x |
| `MiniMax-M4` | MiniMax-M4 | 具体模型 | 0.35x |
| `deepseek-v4.1-flash-1017` | DeepSeek-V4.1-Flash | 具体模型 | 0.11x |
| `glm-5.4` | GLM-5.4 | 具体模型 | 0.69x |
| `deepseek-v4-pro` | DeepSeek-V4-Pro | 具体模型 | 0.46x |
| `kimi-k3.2-flash` | Kimi-K3.2-Flash（0.1.4 新增） | 具体模型 | 0.11x |
| `kimi-k3.1-pro` | Kimi-K3.1-Pro（0.1.4 新增） | 具体模型 | 0.95x |

模型 ID 建议添加 `qwengo-` 前缀的专属映射别名（如 `qwengo-qwen-go-lite`、`qwengo-qwen4.0-max-preview`）并在客户端调用别名，避免与其它供应商的同名模型抢路由。刷模型接口：`POST /api/models/refresh`，请求体 `{"accounts":{},"providers":["qwen-go"]}`。

## 限制说明

- Cookie 无上游自动续期接口（`refresh: false`）：失效后需重新短信登录或重新粘贴 Cookie，插件会明确提示重新登录。
- 图片输入仅支持 `image_url`（base64 data URL 或可访问的图片 URL 内联）；`deepseek-v4-pro` 不支持图片。

## 安装

### 方式一：直接安装 Release 包（推荐）

在 [Releases](https://github.com/luoaao/agent2api-qianwengo/releases) 下载 `agent2api-wasm-qwen-go-<版本>-wasm32-unknown-unknown.zip`，在 Agent2API 面板「插件」页上传安装即可。安装后添加 `qwen-go` 账号并刷新模型。

### 方式二：从源码构建

本仓库为独立 Cargo 工程，已内置官方 `agent2api-wasm-sdk`（`sdk/` 目录），clone 后即可直接构建：

```bash
git clone https://github.com/luoaao/agent2api-qianwengo.git
cd agent2api-qianwengo
rustup target add wasm32-unknown-unknown
cargo test
cargo build --release --target wasm32-unknown-unknown
```

打包为网关可安装的平铺 ZIP（注意把编译产物改名为 `pack.json` 中声明的 `qwen-go.wasm`）：

```bash
mkdir -p /tmp/qwgo-dist
cp target/wasm32-unknown-unknown/release/agent2api_wasm_qwen_go.wasm /tmp/qwgo-dist/qwen-go.wasm
cp pack.json wasm.json /tmp/qwgo-dist/
cp -r assets /tmp/qwgo-dist/
cd /tmp/qwgo-dist && zip -r ../agent2api-wasm-qwen-go-0.1.5-wasm32-unknown-unknown.zip .
```

## License

AGPL-3.0-only（与内置官方 WASM SDK 保持一致；`sdk/` 来自 [ProvidersPlugin/Agent2Providers](https://github.com/ProvidersPlugin/Agent2Providers)）。

- **福利与活动进度只读查询（0.1.3 新增，`claim.status` / 活动福利查询）**：`GET https://coral3.qianwen.com/qwen/points/query` 与 `/qwen/yearEndBoost/queryHome`（鉴权只需客户端 `kps` 令牌 URL 参数，无需 Cookie 或签名头）。
  - 绑定方式：在登录表单（短信验证码步骤或粘贴 Cookie 方式）的**可选 `kps` 字段**中粘贴客户端 `kps` 值，**也可直接粘贴包含 `kps=` 的整段活动链接**（插件自动 URL 解码提取）；`kps` 存入账号 `secret.kps` 按账号隔离查询。
  - 展示活动：每周进阶礼各阶段进度（带 `+积分` 奖励数字徽章）、每月免费补给是否已领、会员专享签到状态、年终邀请码是否已填/已邀人数。
  - **严格只读**：签到与领取因官方强制校验客户端无线保镖原生签名，插件不伪造签名、不出死领取按钮（状态仅用 `claimed` / `ineligible`），`claim` 调用返回安全兜底说明。


- **0.1.4 客户端原生对话接口**：对话从网页 `/api/v1/chat` 切换为客户端原生 OpenAI 兼容接口 `POST https://chat2.qianwen.com/v1/chat/completions`（查询参数 `ut=abc` 等，不带 `sign_type`/`sign`，仅双 Cookie + 最小请求头），上下文提升至 1,000,000 tokens，支持原生 `tools`/`tool_calls`/`reasoning_content`/`usage` 与 `stream: true` SSE；模型目录按客户端 `/api/v1/agent/model/panel` 更新（最大输出 128k/368k/384k），新增 kimi-k3.2-flash、kimi-k3.1-pro、mobile-office-assis-flash-l20d。

- **0.1.5 多模态图片输入**：`messages` 的 `content` 支持数组形式并透传 `image_url`（`{"type":"image_url","image_url":{"url":"data:image/...;base64,..."}}`，也兼容 `image_url` 直接为字符串与 `input_image`），纯文本消息仍合并为字符串；模型元数据按客户端面板真实多模态标记 `supportsImages`（`deepseek-v4-pro` 为 `false`，其余为 `true`）。

## 0.1.6 更新（2026-12-31）

- 模型目录对齐最新客户端模型面板：移除上游已隐藏（`show: false`）的 `mobile-office-assis-flash-l20d`（目录 12 个模型），标准档最大输出修正为面板档位上限 128k；接口 `ve` 参数更新为 `5.5.3.357`。
- 错误分类修复：`COWORK_GUEST_QUOTA_EXCEEDED`（游客体验次数已用完）与 `FORCE_LOGOUT_TICKET_INVALID` 归为 `token_expired`（401），提示重新登录激活会话，不再当可用账号反复重试。
