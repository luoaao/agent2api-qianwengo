# 更新日志

## v0.1.6（2026-12-31）

本版本跟随千问Go 客户端最新模型面板调整目录参数，并修复登录态失效与游客额度错误的分类。

### 主要变化
- **模型目录对齐最新客户端面板（`/api/v1/agent/model/panel`）**
  - 移除上游已隐藏（`show: false`）的内部模型 `mobile-office-assis-flash-l20d`，目录保留 12 个展示模型（3 个智能档 + 9 个具体模型；显式传上游 model code 仍兼容转发）。
  - 标准档（`qwen-go-standard` / tier `standard`）最大输出 tokens 按面板档位上限修正为 `128000`（原误标为 384000）。
  - 客户端接口查询参数版本号 `ve` 更新为 `5.5.3.357`（实测对话、推理与 `tool_choice` 全部 200 正常）。
- **错误分类修复**
  - `COWORK_GUEST_QUOTA_EXCEEDED` / 「游客体验次数已用完」原先归为 `fatal`，现归为 `token_expired`（HTTP 401，`qwengo_token_expired`）并提示重新登录激活会话，避免把已失效游客态会话当可用账号反复调用。
  - `FORCE_LOGOUT_TICKET_INVALID` 等 `force_logout` 错误纳入登录失效分类。
- **质量验证**：16 项单元测试全部通过；真机网关热装验收后发布。


## v0.1.5（2026-12-29）

本版本新增**多模态图片输入**支持：千问Go 客户端原生接口本身支持图片，插件此前保守拦截；现按客户端真实格式透传图片内容，与纯文本/工具调用走同一原生接口。

### 主要变化
- **多模态图片输入**
  - `messages` 的 `content` 支持数组形式：文本块与 `image_url` 块按原顺序透传给上游 `POST https://chat2.qianwen.com/v1/chat/completions`。
  - 图片采用客户端一致的**本地 base64 data URL 内联**（`{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,..."}}`），无独立上传接口、无 multipart；支持单条消息多张图片。
  - 兼容 `image_url` 直接为字符串以及 `input_image` 写法；缺少图片地址时返回 HTTP 400 `qwengo_image_invalid`。
  - 纯文本消息（仅文本块）仍合并为字符串发送，与旧版请求体保持一致。
- **模型能力标记**
  - 按客户端模型面板真实多模态标记声明 `supportsImages`：`deepseek-v4-pro` 为 `false`，其余 12 个模型（含 3 个智能档）为 `true`。
- **质量验证**：14 项本地单元测试通过；网关实测 `qwen3.8-flash` 单图非流式/流式均正确识别图片内容（200，`image_tokens` 计入 usage），`host.ready=true`、无崩溃。


## v0.1.4（2026-12-29）

本版本将对话通道从千问网页工作台接口切换为**客户端原生 OpenAI 兼容接口**，彻底解决网页版上下文长度受限与工具文本模拟的问题（此前 0.1.3 只在本地使用，本次一并合入仓库发布）。

### 主要变化
- **对话接口改为客户端原生 `POST https://chat2.qianwen.com/v1/chat/completions`**
  - 纯 HTTP 即可调用：请求头只需 `Content-Type: application/json`、`Accept: text/event-stream`、`User-Agent: OpenAI/JS 6.26.0` 与网页双 Cookie（`tongyi_sso_ticket` + `tongyi_sso_ticket_hash`）。
  - URL 查询参数携带 `biz_id=ai_qwen`、`pr=qwen`、`fr=win`、`device=pc`、`chat_client=h5`、`la=zh-CN`、`ve=5.4.7.340`、`ch`、`pf`、`bi` 以及非空 `ut`（如 `ut=abc`）。
  - **不带 `sign_type` / `sign` 与无线保镖头**（带 `sign_type` 时服务端会校验 `sign` 与 body 绑定；不带则跳过签名校验）。
  - 请求体使用标准 OpenAI `messages` + `stream: true` + `stream_options.include_usage` + `store: false` 及会话标识字段。
- **原生工具调用（Function Calling）**
  - 直接透传外部 OpenAI `tools`（最多 256 个）、`tool_choice`（透传）、`parallel_tool_calls`。
  - 流式解析上游标准 `delta.tool_calls`（含 `index`/`id`/`function.name`/`function.arguments`），`finish_reason: "tool_calls"`，支持多轮 `role: "tool"` 结果回传。
  - 移除 SDK `ToolBridge` 文本模拟（`toolCallEmulated: false`）。
- **上下文与流式输出**
  - 取消原先 80,000 字符的上下文预算限制（改为 32 MiB 请求体安全上限），模型声明上下文统一为 **1,000,000 tokens**。
  - 流式输出直接转发 `delta.content`、`delta.reasoning_content`、`usage`，结束发送 `[DONE]`；流式开始后出错以标准 OpenAI `error` chunk 下发。
  - 兼容上游非流式 `application/json` 回包（转为标准 SSE chunk）。
- **模型目录更新（按客户端 `/api/v1/agent/model/panel` 面板）**
  - 共 13 个模型（3 个智能档 + 10 个具体模型），最大输出按面板为 128k / 368k / 384k tokens，`supportsReasoning: true`。
  - 智能档上游调整：`standard` → `deepseek-v4.1-flash-1017`（tier `standard`），`advanced` → `qwen4-max`（tier `advanced`），`lite` 仍为 `qwen3.8-flash`（tier `lite`）。
  - 模型映射调整：`qwen4.0-max-preview`（保留原目录 id 兼容既有别名）映射上游 `qwen4-max`。
  - 新增模型：`kimi-k3.2-flash`（0.11x）、`kimi-k3.1-pro`（0.95x）、`mobile-office-assis-flash-l20d`（0.05x）。
- **质量验证**：12 项本地单元测试通过；网关实测普通对话、流式 `[DONE]`、原生 `tool_calls`、工具结果多轮回传全部 HTTP 200，`host.ready=true`、无崩溃。

## v0.1.3（2026-12-28）

- **新增福利与活动进度只读查询（`claim.status`）**
  - 支持查询 `https://coral3.qianwen.com/qwen/points/query`（每周进阶礼各阶段进度、每月免费补给领取状态、会员专享签到状态）与 `https://coral3.qianwen.com/qwen/yearEndBoost/queryHome`（年终活动邀请进度）。
  - 鉴权只需 URL 参数 `kps`（客户端 `kps_wg` 令牌），不需要 Cookie 或签名头；结果长效可复用。
  - 登录表单（短信验证码步骤与粘贴 Cookie 方式）新增可选 `kps` 输入框，支持粘贴 `kps` 原值或直接粘贴含 `kps=` 的整段活动链接（自动提取并 URL 解码），按账号隔离存储 `secret.kps`。
  - 新增 `src/welfare.rs`，`metadata` 声明 `capabilities.claims: true` 与顶层 `checkin` 配置对象，`wasm.json` `origins` 新增 `https://coral3.qianwen.com`、`requires` 新增 `checkin.rolling.v1`。
  - **严格只读**：活动签到、领取积分、邀请助力等写接口因官方强制要求客户端原生安全签名，不做伪造签名与假领取按钮（状态仅使用 `claimed` / `ineligible`），`claim` 调用返回安全兜底说明。

## v0.1.2（2026-12-28）

- `provider_category` 设为 `agent`，并准备社区 topic `agent2api-plugin` 收录条件。
- 修复包元数据（`pack.json` `homepage`/`license` 与发布包对齐）。
- 对话与工具为网页版 `chat2.qianwen.com/api/v1/chat` + ToolBridge 文本工具模拟（已被 0.1.4 替代）。

## v0.1.1（2026-12-28）

- 首个公开版本：接入千问网页版「千问Go!」个人助理工作台（provider `qwen-go`）。
- 支持手机号短信验证码窗口内纯 HTTP 登录（未注册自动注册）与粘贴网页 Cookie 登录，按上游真实数字 `userId` 合并同一账号。
- 支持 10 个模型（3 智能档 + 7 具体模型）、多轮上下文与流式输出；ToolBridge 文本工具模拟（流式/非流式 `tool_calls`、多轮回传）；积分余额与 5H/每周频率用量查询。
- 不支持图片输入（显式 400）；Cookie 不支持自动续期，失效需重新登录或重粘。
