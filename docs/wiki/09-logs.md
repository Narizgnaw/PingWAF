# 日志与可观测性

## 1. Logs 页面

入口：左侧导航 **Logs**。

![日志](images/12-logs.png)

- 顶部操作：`Sync now`（立即从边缘同步日志）、`Refresh`、`Export JSON`、`Purge old logs`（按保留策略清理）。
- 标签：`Security events`（安全事件，当前页）、`Access logs`（访问日志）、`Control plane`（控制面日志）。
- **搜索区**：
  - 搜索框支持结构化条件，示例占位：`status:4xx path:/api client_ip:203.0.113.*`；
  - 可用字段：`client_ip`、`path`、`host`、`site`、`rule`、`type`、`action`、`country`、`status`、`request_id`；
  - 语法：空格分隔的条件为 AND；同一字段逗号分隔多值为 OR；支持 `*` 通配与引号值；
    不支持 `and` / `or` / `not` 运算符或 `!` 取反；
  - 时间范围（`Last 24h` 等）、起止时间与站点过滤；`Reset` 清空条件。
- **结果表格**：`TIME`、`CLIENT IP`、`METHOD`、`PATH`、`RULE`、`ACTION`、`WAF SCORE` 等
  （访问日志还会显示状态码、耗时、字节数等）。底部显示总数与分页。
- 截图中的 2 条记录来自演示时对 `http://127.0.0.1:18380/` 的探测：
  `RULE=SSRF-005`、`ACTION=Monitor`、`WAF SCORE=4`，与站点 `Web Protection → Current effective posture`
  中「低于阈值的命中记录为 Monitor」的预设一致。

## 2. 请求级可观测

- **Request lifecycle**：检索单个请求的完整生命周期（匹配的虚拟站点、路由、上游选择、WAF 阶段与耗时）；
- **Traffic**：按站点/时间的流量与拦截趋势；
- **原始请求/响应抓取**：可保存请求头、响应头与体前缀（含截断标记），并在控制台按日志重放为 `curl`；
  请求头按原样保存（含 Cookie），用于复现攻击；
- **Elasticsearch 输出**：可在 Settings 中开启全量请求日志外送（带 WAL 缓冲与截断策略）。

## 3. Action 与 Score 的含义

| 字段 | 说明 |
| --- | --- |
| `ACTION` | `Pass` 放行、`Monitor` 仅记录、`Block` 拦截、`Challenge` 挑战 |
| `WAF SCORE` | 本次请求命中的规则权重聚合分；默认聚合阈值 40，低于阈值但命中的规则以 `Monitor` 记录 |
| `RULE` | 命中的规则 ID（内置如 `SSRF-005`，或自定义规则名） |

## 4. 排障流程

1. 在 `Logs → Security events` 用 `request_id` 或 `client_ip` 定位请求；
2. 查看命中规则与动作，对照 `Web Protection` 的生效态势与 `Path exceptions`；
3. 需要复现时使用原始请求抓取/重放；
4. 若某规则误报，调整规则类别、评分阈值或添加例外，保存并等待下发 `Synced` 后复测。
