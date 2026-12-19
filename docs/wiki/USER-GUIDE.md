# PingWAF 使用说明（操作手册）

本手册以一次完整的「从零上线一个站点」为主线，串联控制台全部常用页面。
截图均来自真实运行的 PingWAF 实例（详见 [验证与证据](12-verification.md)）。

## 目录

1. [登录控制台](#1-登录控制台)
2. [了解 Dashboard](#2-了解-dashboard)
3. [新建站点与监听端口](#3-新建站点与监听端口)
4. [配置上游池与上游](#4-配置上游池与上游)
5. [配置虚拟站点](#5-配置虚拟站点)
6. [使用匹配模拟器](#6-使用匹配模拟器)
7. [配置路由](#7-配置路由)
8. [下发配置并验证流量](#8-下发配置并验证流量)
9. [开启与调优安全防护](#9-开启与调优安全防护)
10. [配置访问控制](#10-配置访问控制)
11. [配置 HTTPS 证书](#11-配置-https-证书)
12. [查看站点树与 Agent 状态](#12-查看站点树与-agent-状态)
13. [查看日志与排障](#13-查看日志与排障)
14. [全局设置与回滚](#14-全局设置与回滚)
15. [日常运维清单](#15-日常运维清单)

---

## 1. 登录控制台

浏览器打开 `https://<控制台地址>:9080/`（本手册截图实例为 `https://127.0.0.1:19180/`）。

![登录页](images/01-login.png)

1. 输入管理员邮箱（默认 `admin@pingwaf.local`）与启动时设置的口令；
2. 点击 **Sign in**；如页面提供 `Sign in with a passkey` 且已绑定 Passkey，可直接免密登录；
3. 首次登录新库后先到 **Profile → Change Password** 修改初始口令（否则写操作返回
   `403 password_change_required`），再重新登录；
4. 右下角 Toast「Welcome back」表示登录成功并已进入 Dashboard。

## 2. 了解 Dashboard

![Dashboard](images/02-dashboard.png)

- 通过右上角站点范围、时间窗口（`24h`）和 `Refresh` 查看流量、拦截、安全事件、缓存命中、延迟、
  Agent 与站点数量、进程 CPU；
- 左侧导航按业务分组：`TRAFFIC & LOGS`（Traffic / Logs / Request lifecycle）、
  `SECURITY ASSETS`（Sites / Site tree / Site auth / IP Groups / IP Blacklist / SSL/TLS）、
  `PLATFORM`（Agents / Notifications / Configuration versions / Console auth / API keys）。

## 3. 新建站点与监听端口

1. 左侧 **Sites** → 右上角 **+ New site**；
2. 填写站点名称（如 `Demo Edge`），在监听端口列表中添加「监听地址 + 端口 + 协议」：

   | 字段 | 示例 | 说明 |
   | --- | --- | --- |
   | 监听地址 | `127.0.0.1` 或 `0.0.0.0` | 对外服务用 `0.0.0.0` |
   | 端口 | `18380` | 不能与已有站点端口冲突 |
   | 协议 | `HTTP` / `HTTPS` | 每个端口只能一种协议 |

3. 可继续添加多个端口（多端口站点），例如同时监听 8080 HTTP 与 8443 HTTPS；
4. 选择状态 `Active` 与未匹配动作（默认 `not_found`），保存；按页面提示确认 Apply 使配置下发。

![站点列表](images/03-sites.png)

列表中出现新站点，`LISTENING PORTS` 显示各端口与协议标签，`APPLY STATUS` 变为 `Synced` 表示已下发生效。
带 `System` 标签的 `默认 HTTP (80)` / `默认 HTTPS (443)` 为系统内置站点，不可删除或修改端口。

进入站点详情可看到头部徽标（`Active`、`Synced`、端口、`WAF/Rate Limiting/SSL-TLS/Upstreams` 计数）与各标签页：

![站点 Basic](images/04-site-basic.png)

- HTTPS 监听若仍用自签证书，顶部会出现提示横幅，可直接 `Apply for a free certificate` 或 `Configure the certificate`；
- `Traffic Ingress` 中按需开启 `CDN / reverse proxy in front`（可信代理真实 IP 还原）；
- `Forwarded headers` 默认 `Append (default)`，会把客户端 IP 追加到可信链；如需改写可选
  `Replace with client IP` 或 `Do not send`。

## 4. 配置上游池与上游

在站点详情 Basic 页右上角点击 **Add pool**：

1. 输入池名称（如 `demo-pool`），选择负载均衡算法（默认 `round_robin`），保存；
2. 在池中添加**上游**：`地址:端口`（如 `127.0.0.1:18301`）、权重（如 `1`）、是否 TLS，保存。

> 上游不可达时，请求会返回 503，但控制台配置与日志仍可正常使用。

## 5. 配置虚拟站点

进入站点 → **Virtual sites** → **+ Add virtual site**。

![虚拟站点列表](images/05-virtual-sites.png)

一个虚拟站点由匹配条件 + 默认上游池 +（可选）默认回退标记组成：

- **Host 条件**：
  - `exact`：`demo.local` —— 只匹配该主机名；
  - `wildcard`：`*.demo.local` —— 只匹配一个子域标签（`a.demo.local` 命中，`a.b.demo.local` 不命中）；
- **其它条件**（按需添加）：Header、Query、Cookie、Method、来源 IP 段、SNI；
- **Priority**：数字越大越先匹配；同优先级时条件更具体者优先；
- **Set as default (fallback)**：作为兜底虚拟站点，不需要匹配条件，优先级最低；
- **Enabled** 关闭后该虚拟站点被跳过；
- **Default pool**：虚拟站点内路由都未命中时的回退池（留空则返回 503）。

示例：`Demo Main`（`demo.local`，优先级 100）、`Wildcard Apps`（`*.demo.local`，优先级 200）、
`Fallback`（默认回退，优先级 1000）。保存后列表卡片中的条件标签、优先级与路由数会即时更新。

## 6. 使用匹配模拟器

点击虚拟站点进入编辑页，右侧为 **Match simulator**：

![编辑虚拟站点](images/06-vsite-edit.png)

1. 在 Basics 中确认名称、优先级、启用状态、默认池；
2. 在右侧填写 Host（如 `demo.local`）、Method、Path、Query、Client IP、SNI、Headers；
3. 查看模拟器给出的命中虚拟站点、路由与决策轨迹，确认与预期一致后再保存。
4. 左下 `Manage site upstream pools →` 可跳转站点上游池管理。

## 7. 配置路由

在站点详情或虚拟站点编辑页添加路由：

| 类型 | 用法 |
| --- | --- |
| `prefix` | `/api`，可开启 `strip_prefix` 去掉前缀后回源 |
| `exact` | 精确路径，可配合 `rewrite_path` 改写 |
| `regex` | 正则路径匹配 |

- 设置 `priority`（数值大者先匹配），选择 `pool_id`，必要时填写回源 `Host` 覆盖；
- **注意**：不要创建路径为 `/` 的 prefix 路由，接口会无条件返回
  `400 a prefix route on '/' conflicts with the default pool fallback`（前端同样拦截）；
  `/` 的兜底由虚拟站点 `Default pool` 承担，请改用 `/app` 等非根前缀或 `exact` 路由。

## 8. 下发配置并验证流量

1. 保存站点配置后，观察站点头部/列表 `Synced`；
2. 用 `curl` 验证：

   ```bash
   curl -sv -H 'Host: demo.local' http://127.0.0.1:18380/
   curl -sv -H 'Host: a.demo.local' http://127.0.0.1:18380/
   curl -sv -H 'Host: other.local' http://127.0.0.1:18380/
   ```

   分别应命中 `Demo Main`、`Wildcard Apps`，未匹配的 Host 走 `Fallback` 或未匹配动作；
3. 若结果不符：核对 Host 拼写、端口、优先级与默认池，再回到匹配模拟器验证。

## 9. 开启与调优安全防护

![Web Protection](images/08-protection-waf.png)

1. 进入站点 → **Web Protection**，先看 **Current effective posture**：
   - `Site mode`（Off / Monitor / Block）、`WAF ON`、`Deep inspection`、`Under Attack Mode`；
   - 各类规则（SQLi、XSS、RCE、LFI、SSRF、SSTI、XXE、CRLF、反序列化、自定义规则）的 Block/未开启状态；
   - `Rate limiting & challenge` 与 `Bot protection` 状态。
2. 调整 **Protection mode**：新站点建议先 `Monitor` 观察，再切 `Block`；
3. 在 **Managed rules** 按类别启停规则、调整动作；在 **Custom rules** 增加表达式规则；
   误报路径加入 **Path exceptions**；
4. 保存后确认生效态势随之变化，并用测试请求验证：低于默认聚合阈值（40）的命中记为 `Monitor`
   （如 `SSRF-005` 分值 4），超过阈值的拦截类规则返回 403 拦截页；
5. 按需配置 **Rate Limiting** 与 **Bot Protection** 标签页。

## 10. 配置访问控制

![访问控制](images/09-access-control.png)

站点 → **Access control**：

- `IP rules`：添加允许/封禁/挑战规则的 CIDR，支持命名与批量导入；
- `Geo restrictions`：按国家/地区与 ASN 放行或拦截；
- `Basic auth`：为站点或路径设置 HTTP Basic 认证；
- `Sign-in`：站点登录相关配置；
- **Auto-blocked IPs**：查看 WAF/限流自动封禁的 IP 与攻击记录（由 Agent 心跳上报）。

站点级策略优先于虚拟站点级策略；保存后等待 `Synced` 再用不同来源 IP 验证。

## 11. 配置 HTTPS 证书

![SSL/TLS](images/10-ssl.png)

1. 左侧 **SSL/TLS** 查看全局证书统计与列表（`Certificates` / `Application log`）；
2. 点击 **+ Apply or upload**：
   - **ACME 免费证书**：填写域名并选择 HTTP-01 或 DNS-01（DNS 服务商），等待签发并在 `Application log` 查看进度；
   - **上传证书**：粘贴/上传证书链与私钥；
3. 回到站点 → **SSL/TLS** 标签，为 HTTPS 监听选择证书与 TLS 策略（强制 HTTPS、HSTS、最低版本、后量子策略、mTLS）；
4. 多域名站点可为不同虚拟站点绑定覆盖对应 SNI 的证书；
5. 控制台自身证书在 **Settings → Control plane HTTPS** 管理（下载自签证书或上传受信任证书）。

## 12. 查看站点树与 Agent 状态

![站点树](images/07-site-tree.png)

- **Site tree** 一屏核对所有监听端口、站点、虚拟站点、优先级与默认池；`View site` 直达站点详情；
- **Agents** 查看节点在线情况、版本、角色与最近心跳/同步时间：

![Agents](images/11-agents.png)

分布式部署时用 `+ Add node` 接入边缘 Agent，用 `Tunnels` / `+ Create tunnel` 建立内网隧道。

## 13. 查看日志与排障

![日志](images/12-logs.png)

1. 左侧 **Logs** → `Security events` / `Access logs` / `Control plane`；
2. 搜索框输入条件（空格为 AND、同字段逗号为 OR），例如 `status:4xx path:/api client_ip:203.0.113.*`，
   可用字段：`client_ip path host site rule type action country status request_id`；
3. 选择时间范围与站点，查看命中规则、动作与评分；`Export JSON` 导出，`Purge old logs` 清理；
4. `Sync now` 立即从边缘同步日志；需要复现攻击时结合 **Request lifecycle** 与原始请求抓取/重放。

## 14. 全局设置与回滚

![Settings](images/13-settings.png)

- 左侧 **Settings** 调整主题、语言、Passkey 开关、控制面 HTTPS、源站 TLS 校验、缓存上限、后量子 TLS、
  请求体上限、AI/MCP、Elasticsearch、日志保留与自定义页面等；
- 左侧 **Configuration versions** 查看历史配置、对比差异并在确认后回滚；
- 每次变更后确认相关站点 `Synced` 并复测关键请求。

## 15. 日常运维清单

- 首次登录后修改管理员口令，妥善保存 `PINGWAF_SECRET_KEY` 并单独备份；
- HTTPS 站点尽快替换自签证书，开启自动续期并关注过期提示；
- 新规则先 `Monitor` 观察再 `Block`，为误报路径配置例外；
- 变更前备份数据库，变更后检查 `Synced`、Agent 心跳、日志与关键业务请求；
- 定期查看 `Notification` 告警与 `Configuration versions`，遵循 [运维与已知限制](11-operations.md) 中的升级步骤。
