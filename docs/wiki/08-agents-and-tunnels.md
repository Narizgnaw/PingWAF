# Agents 与 Tunnels

**Agents** 页面展示边缘数据面节点的健康状态、角色、版本与心跳；**Tunnels** 标签管理
无需公网入站的隧道连接器（`pingwaf-tunnel`）。

## 1. Agents 页面

![Agents](images/11-agents.png)

- 顶部标签：`Edge agents`（当前页）与 `Tunnels`。
- 统计卡片：`Total agents`、`Online`、`Degraded`、`Offline`。
- 汇总行：`Requests`、`Blocked`、`Avg latency`（来自 Agent 心跳上报）。
- 筛选：搜索框、状态（`Any status`）、站点（`All sites`）、标签（`All tags`）与 `Refresh`。
- 表格列：`HOSTNAME`、`SITE`、`VERSION`、`STATUS`、`ROLE`、`TAGS`、`LAST HEARTBEAT`、`LAST SYNC` 及操作按钮。

截图中的实例为 `all-in-one` 模式：Agent 与 `server` 同进程，主机名 `ZIRAN-HOMEPC`，版本 `0.33.39`，
状态 `Online`，角色 `Issuer`（内置签发/控制角色），`LAST HEARTBEAT: this minute`，
`LAST SYNC: Config: this minute / Rules: —`（尚无独立规则包）。

## 2. 分布式部署中的 Agent

- 服务端以 `server` 模式运行，边缘节点运行 `pingwaf agent`，通过 gRPC（默认 9090）连接控制面；
- 新 Agent 在 `+ Add node` 获取接入信息（地址、令牌/证书），接入后出现在列表并开始心跳；
- 站点配置与规则变更通过下发状态驱动 Agent 同步，`LAST SYNC` 与站点 `APPLY STATUS` 可判断是否生效；
- 节点离线、心跳中断或下发失败会在 `STATUS` 与站点下发状态中体现，可结合 [日志](09-logs.md) 排查。

## 3. Tunnels

`+ Create tunnel` 创建隧道：在私有网络内运行 `pingwaf-tunnel` 连接器主动拨号到边缘，
将内网服务暴露给站点上游池使用，无需公网 IP 或入站端口；隧道的配对与管理位于 `Tunnels` 标签。
流量仍经过正常的站点请求路径（WAF、限流、缓存、日志、证书）。

## 4. 运维建议

- 关注 `Degraded`/`Offline` 节点数量与最近心跳时间，结合通知渠道（`Notifications`）配置告警；
- 升级 Agent 后确认 `VERSION` 与 `LAST SYNC` 更新；
- 分布式场景下确保控制面 gRPC 端口只对可信网络开放：二进制/CLI 的 `--grpc-addr` 默认是
  `0.0.0.0:9090`；Docker Compose 默认把宿主机 9090 发布到 `127.0.0.1`（`PINGWAF_GRPC_BIND`），
  官方安装器在未开启 `--listen-public` 时同样只绑本机。远程 Agent 接入时按需改绑为内网地址，
  并配合防火墙或隧道限制来源。
