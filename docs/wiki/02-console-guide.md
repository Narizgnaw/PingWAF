# 控制台导览

登录成功后进入内嵌控制台。界面支持 English / 中文 / 日本語，外观支持 Light / Dark / System，
语言与主题保存在个人偏好中（见 [系统设置](10-settings.md)）。

## 1. Dashboard（总览）

![Dashboard](images/02-dashboard.png)

- **顶部栏**：面包屑（`PingWAF > Dashboard`）、全局搜索「Search or jump to…」、语言/主题切换、通知与账号菜单。
- **筛选行**：`Auto-refresh` 自动刷新开关、站点范围（`All sites`）、时间窗口（`24h`）、`Refresh`。
- **指标卡片**（每张卡片右上角有说明图标，部分可 `View details` 下钻）：
  - `Requests`、`Egress`、`Cache hit rate`、`Avg latency`：选定时间窗口内的流量与性能；
  - `Live Visitors`：当前在线访客；
  - `Blocked`：被拦截请求数；
  - `Security events`：安全事件数（命中 WAF/CC/Bot 等规则产生）；
  - `Active agents`：在线 Agent 数 / 总数（截图中 `1/1`，`1 online`）；
  - `Total sites`：站点总数与启用数（截图中 `3`，`3 active`，其中包含系统默认 80/443 两个站点）；
  - `Process CPU`：控制面进程 CPU、主机 CPU 与核心数、RSS 内存。
- 无数据时卡片显示「No data in this window」，表示该时间窗口尚无对应遥测，不影响配置功能。

> 截图中的实例是全新演示库：站点、Agent 与登录用户已存在，因此站点数、Agent 数与
> CPU 指标有值；尚无业务流量，所以请求、拦截、延迟等显示无数据。

## 2. 左侧导航

| 分组 | 入口 | 用途 |
| --- | --- | --- |
| OVERVIEW | Dashboard | 总览指标 |
| TRAFFIC & LOGS | Traffic | 流量分析 |
|  | Logs | 安全事件 / 访问日志 / 控制面日志（见 [日志](09-logs.md)） |
|  | Request lifecycle | 单请求生命周期检索与重放 |
| SECURITY ASSETS | Sites | 站点列表与新建（见 [站点管理](03-sites.md)） |
|  | Site tree | 站点树（见 [站点树](05-site-tree.md)） |
|  | Site auth | 站点认证相关配置 |
|  | IP Groups | 全局 IP 组（订阅/定时同步的 CIDR 列表） |
|  | IP Blacklist | 全局 IP 黑名单 |
|  | SSL/TLS | 全局证书管理（见 [SSL/TLS](07-ssl-tls.md)） |
| PLATFORM | Agents | 边缘节点与隧道（见 [Agents](08-agents-and-tunnels.md)） |
|  | Notifications | 通知渠道 |
|  | Configuration versions | 配置版本与回滚（见 [运维](11-operations.md)） |
|  | Console auth | 控制台登录/认证方式 |
|  | API keys | API 密钥管理 |

导航底部固定 `Website`、`GitHub` 外链与 `Collapse` 折叠按钮；导航过长时可滚动。

## 3. 常见界面约定

- **状态徽标**：`Active`（启用）/ `Paused`（暂停）；`Synced`（配置已下发并生效）/ 其他下发状态；
  安全与 HTTPS 状态使用彩色圆点/胶囊标签（如 `Self-signed`、`No HTTPS`）。
- **保存**：表单修改后由页面右上角或分区内的 `Save` 提交；站点级变更在「Apply」后进入下发流程。
- **空状态**：列表无数据时给出说明与主操作按钮（例如证书页的「Apply or upload」）。
- **危险操作**（删除、回滚、封禁）均有二次确认。

## 4. 下一步

- 新建并启用第一个站点：[站点管理](03-sites.md)
- 配置虚拟站点与路由：[虚拟站点与路由](04-virtual-sites-and-routing.md)
- 打开防护并核对生效态势：[安全防护](06-security.md)
