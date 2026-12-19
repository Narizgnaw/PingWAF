# 系统设置

入口：左侧导航底部/账号菜单进入 **Settings**（或直接访问 `/settings`）。设置页左侧为页内目录，
右侧为各分组卡片，修改后按分组保存。

![Settings](images/13-settings.png)

## 设置分组

| 分组 | 说明 |
| --- | --- |
| Appearance | 主题（Light / Dark / System）与界面语言（English / 中文 / 日本語） |
| Passkeys | 部署级 Passkey 登录开关；关闭后登录页不再提供 Passkey 入口，已有凭据保留但暂停可用 |
| Control plane HTTPS | 控制台自身 HTTPS 证书来源（自签生成 / 上传证书）、下载当前证书；右侧显示 `HTTPS` 状态 |
| Observation mode | 观察（仅记录不拦截）模式相关设置 |
| API protection | 控制面 API 防护相关选项 |
| Cache ceiling | 全局缓存上限（磁盘配额） |
| Origin TLS verification | 回源 TLS 证书校验的部署级默认（默认接受任意源站证书，可按站点/上游池覆盖） |
| Post-quantum TLS | 后量子密钥交换策略默认值（`prefer` / `require` / `off`） |
| Response Server header | 是否返回/覆盖 `Server` 响应头 |
| Request body limit | 请求体大小上限 |
| AI Assistant | AI 助手相关配置（密钥使用 `PINGWAF_SECRET_KEY` 密封存储） |
| MCP server | MCP 服务开关与配置 |
| Elasticsearch | 全量请求日志外送配置（地址、索引、缓冲） |
| Log retention | 日志保留策略与清理 |
| Custom Pages | 自定义错误/挑战页面（Tera 模板） |
| About | 版本与构建信息 |

## 说明

- **Passkeys**：开启后可在账号安全设置中绑定平台认证器或安全钥匙，登录页的
  `Sign in with a passkey` 按钮随之可用（截图 01）。
- **Control plane HTTPS**：Source 为 `Self-signed (generated)` 时，浏览器会警告；
  可为控制台主机名上传受信任证书，或在启动时通过 `PINGWAF_TLS_SANS` 让自签证书覆盖访问主机名。
- **Origin TLS verification**：默认关闭严格校验以兼容自签/内网源站；对公网源站建议开启。
- **Post-quantum TLS**：仅影响支持的后端（OpenSSL 3.5+ / rustls + aws-lc-rs）；不影响协商回退。
- **配置密钥**：AI 密钥、通知渠道密钥、备份目标凭据都由 `PINGWAF_SECRET_KEY` 密封；
  该变量缺失时这些字段以明文保存，生产环境务必设置并单独备份。
