# 站点管理

在 PingWAF 中，**站点（Site）** 是最外层管理单元：它拥有一组监听端口
（每个端口绑定一种协议：HTTP 或 HTTPS）、一组虚拟站点（Virtual Sites）、上游池与上游，
以及安全、缓存、SSL/TLS 等站点级策略。**端口管理已合并进站点管理**：新建站点或编辑站点时
直接维护监听端口列表，不再需要单独维护「端口」对象。

## 1. 站点列表

![站点列表](images/03-sites.png)

入口：左侧导航 **Sites**。页面显示受 PingWAF 保护的全部站点。

- **列**：`SITE`（名称）、`LISTENING PORTS`（监听地址:端口 + 协议标签）、
  `VIRTUAL SITES`（虚拟站点数量）、`STATUS`（Active/Paused）、`APPLY STATUS`（配置下发状态）、
  `HTTPS`（证书状态）、`REQUESTS`（请求计数）等。
- **系统默认站点**：`默认 HTTP (80)` 与 `默认 HTTPS (443)` 带 `System` 标签，随实例创建而存在，
  作为未匹配流量的兜底监听。系统站点不可删除、不可勾选批量操作，也不接受端口修改。
- **演示站点** `Demo Edge`：监听 `127.0.0.1:18380 HTTP`，有 3 个虚拟站点，状态 `Active`、
  `Synced`，HTTPS 列显示 `Self-signed`（HTTPS 监听使用自签证书，浏览器会告警）。
- 右上角 `+ New site` 新建站点；列表支持搜索、排序（点击列标题）、分页与勾选批量操作
  （批量操作只作用于非系统站点）。

### 端口规则

- 一个站点可配置**多个监听端口**，每个端口只能属于一种协议（HTTP 或 HTTPS）；
  同一端口不能被两个站点同时占用，冲突时接口返回 `409 site.listener_conflict`，前端就地提示。
- 端口以 `site_ports` 关系持久化，变更后随站点配置一起下发到数据面。
- 通配地址（`0.0.0.0` / `[::]`）建议用于对外服务；本地验证可用 `127.0.0.1`。

## 2. 新建站点

点击 `+ New site` 打开创建对话框，填写：

| 字段 | 说明 |
| --- | --- |
| 名称 | 站点显示名，如 `Demo Edge` |
| 监听端口 | 至少一个「地址 + 端口 + 协议（HTTP/HTTPS）」；可继续添加端口 |
| 状态 | `Active`（启用）或 `Paused`（暂停：返回 503 维护页，证书仍可用） |
| 未匹配动作 | 虚拟站点全部未命中时的动作（如 `not_found` 或自定义响应） |
| 其他 | 标签、静态站点、Socket 选项、IP ACL 默认策略等（可在站点设置中继续完善） |

创建成功后会自动生成配置并进入下发流程（页面可能弹出 Apply 确认，按提示确认即可）；
返回列表可看到 `APPLY STATUS` 变为 `Synced`。

## 3. 站点详情（Basic）

点击站点行进入站点详情。顶部为站点头部信息，下方为标签页导航。

![站点 Basic 页](images/04-site-basic.png)

### 顶部信息

- 站点名、`Active`/`Synced` 状态、`Visit site` 快捷入口、监听地址标签（`127.0.0.1:18380 HTTP`）与套餐标签（`Free`）。
- 右侧计数：`WAF`（当前生效的 WAF 预设数，截图为 11）、`Rate Limiting`、`SSL/TLS`、`Upstreams`，
  以及 `Pause` / 恢复按钮。
- 若 HTTPS 监听仍使用自签证书，会显示横幅提示，并提供 `Apply for a free certificate`（ACME）
  与 `Configure the certificate`（上传/选择证书）快捷入口。

### 标签页

`Basic`、`Virtual sites`、`Web Protection`、`Rate Limiting`、`Bot Protection`、`Access control`、
`Caching`、`SSL/TLS`、`Traffic`、`Rewrite Rules` 等；窄屏下标签栏可横向滚动。

### Basic 页（流量入口）

- **Traffic Ingress**：描述客户端到边缘的信任边界。
  - `Trusted Proxy`：开启 `CDN / reverse proxy in front` 后，客户端 IP 从指定头部解析
    （用于真实 IP 还原；IP 封禁、CC 规则、访问日志都依赖它）。默认关闭，直接取 TCP 对端地址。
  - `Forwarded headers`：`Append (default)` / `Replace with client IP` / `Do not send`，
    控制回源时附加的 `X-Forwarded-For` / `X-Real-IP` / `X-Forwarded-Proto` 等头部；
    默认 `Append` 会把客户端 IP 追加到可信链并丢弃不可信前缀。
- 右上角 `Add pool` 新建上游池、`Add route` 新建路由；页面下方继续列出上游池、路由与超时等设置。

### 配置下发（Apply）

站点配置保存后进入下发状态机：`pending → applying → synced`（失败时带错误信息）。
- 列表与头部显示当前下发状态；Agent 离线或下发失败会在状态中体现。
- 可通过 `GET /api/v1/sites/<id>/apply-status` 查询进度；E2E 用例 T25 覆盖了该状态机，
  T24 覆盖了配置版本回滚后的行为恢复。

## 4. 暂停站点

点击头部 `Pause` 后，站点进入 `Paused` 状态：所有请求返回 `503` 维护页面，证书仍继续提供服务，
流量仍被记录。适用于割接、演练或紧急下线，恢复后立即生效。

## 5. 站点级配置版本

每次配置变更生成一个版本快照；可在 **Configuration versions** 查看差异并回滚（详见 [运维](11-operations.md)）。
