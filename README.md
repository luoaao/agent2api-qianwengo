# 千问Go（agent2api-wasm-qwen-go）

接入千问网页版 **「千问Go!」个人助理工作台**（`https://www.qianwen.com/chat/workbench`）的 Agent2API 第三方 WASM Provider 插件（Rust + `agent2api-wasm-sdk`，`wasm32-unknown-unknown` 零 WASI）。

> 非官方第三方插件，与阿里巴巴/千问官方无关。当前为本地自用版本，代码与社区收录规则保持独立。

## 功能特性

- **分组**：`provider_category: "agent"`（agent 分组，provider id `qwen-go`）。
- **两种登录入口**（均走宿主原生登录表单，无自带 `ui/`）：
  - **手机号短信验证码登录**：窗口内纯 HTTP 交互（`sendSms.do` → `login.do`），未注册号码自动注册，全程不跳外部网页；多个账号并发登录按 flow 隔离状态互不覆盖。
  - **粘贴网页 Cookie**：从已登录 `qianwen.com` 的浏览器复制 Cookie（至少含 `tongyi_sso_ticket` 和 `tongyi_sso_ticket_hash`）粘贴导入。
  - 登录后用官方只读接口 `member/info` 在线校验并取真实数字 `userId` 作为账号唯一身份，同一账号用不同方式重复添加会自动合并。
- **纯 HTTP SSE 对话**：`chat2.qianwen.com/api/v1/chat`，仅需上述双 Cookie，不需要客户端安全签名头；多轮上下文整理（带长度预算裁剪），正文快照流 + `req/detail` 兜底补全。
- **工具调用（文本模拟）**：上游不提供面向外部函数的原生 function calling，插件按官方规范使用 SDK `ToolBridge` 做文本工具模拟：
  - 支持 `tools`、`tool_choice`、流式 `tool_calls` delta 与 `finish_reason: "tool_calls"`，支持多轮 `role: "tool"` 工具结果回传。
  - 模型元数据声明 `supportsToolCall: true`、`toolCallEmulated: true`；上下文总字符预算 80,000 字符，超限显式返回 400，绝不静默丢弃工具定义。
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

模型 ID 建议添加 `qwengo-` 前缀的专属映射别名（如 `qwengo-qwen-go-lite`、`qwengo-qwen4.0-max-preview`）并在客户端调用别名，避免与其它供应商的同名模型抢路由。刷模型接口：`POST /api/models/refresh`，请求体 `{"accounts":{},"providers":["qwen-go"]}`。

## 限制说明

- Cookie 无上游自动续期接口（`refresh: false`）：失效后需重新短信登录或重新粘贴 Cookie，插件会明确提示重新登录。
- 不支持图片输入：携带图片的请求显式返回 HTTP 400。
- 工具调用为文本模拟：模型按提示词协议输出结构化调用再转换为 `tool_calls`，不等同于上游原生 function calling。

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
cd /tmp/qwgo-dist && zip -r ../agent2api-wasm-qwen-go-0.1.2-wasm32-unknown-unknown.zip .
```

## License

AGPL-3.0-only（与内置官方 WASM SDK 保持一致；`sdk/` 来自 [ProvidersPlugin/Agent2Providers](https://github.com/ProvidersPlugin/Agent2Providers)）。
