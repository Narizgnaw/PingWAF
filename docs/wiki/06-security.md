# 安全防护

PingWAF 的安全能力按站点配置。新建站点默认种入 11 条内置 WAF 规则并将站点模式设为 `Block`
（WAF ON）；深度检测、Under Attack 模式、限流与 Bot 防护等默认关闭，按需显式开启。
站点详情的 `Web Protection`、`Rate Limiting`、`Bot Protection`、`Access control` 标签页分别管理
WAF、限流、Bot 防护与访问控制。

## 1. Web Protection（WAF）

入口：站点详情 → **Web Protection**。

![Web Protection](images/08-protection-waf.png)

### 子标签

`Overview`、`WAF Engine · Detection`、`Managed rules`、`Custom rules`、`Path exceptions`、
`Rate limiting & challenge`。它们分别控制引擎检测参数、托管规则集、自定义规则、路径白名单与限流挑战联动。

### 当前生效态势（Current effective posture）

页面用彩色胶囊标签汇总数据面此刻真正执行的策略，点击可跳到对应设置：

- **站点模式**（`Site mode`）：截图中为 `Block`；
- **引擎开关**：`WAF ON`、`Deep inspection OFF`、`Under Attack Mode OFF`；
- **规则类别生效状态**：`CRLF injection`、`Insecure deserialization`、`Local file inclusion`、
  `Remote code execution`、`SQL injection`、`Server-side request forgery`、`Template injection (SSTI)`、
  `Cross-site scripting`、`XML external entity (XXE)`、`Custom rules` 均显示 `Block`；
- **其它**：`Rate limiting & challenge OFF`、`Bot protection OFF`。

> 橙色胶囊表示该类规则会对命中请求执行拦截；灰色胶囊表示未开启/仅检测。
> 该态势条是核对「预设是否符合预期」的最快入口。站点头部 `WAF` 计数（截图 04 中为 11）
> 对应新建站点默认种入的 11 条内置 WAF 规则（`pingwaf-server/src/defaults.rs` 的 `waf_rules()`），
> 它们作为站点规则写在 `rule` 表中，可在 `Custom rules` 面板逐条查看与启停
> （`Managed rules` 管理的是内置 PINGWAF-10xx 托管规则目录）。

### Protection mode（站点模式）

- `Off`：引擎不评估流量（包括托管规则）；
- `Monitor`：只检测并记录，不拦截；
- `Block`：完全拦截命中规则的请求（默认预设展示为选中 `Block`）。

### 托管规则与自定义规则

- **Managed rules**：按类别启用/停用内置规则集（SQLi、XSS、RCE、LFI、SSRF、SSTI、XXE、CRLF、
  反序列化等），并支持按规则动作（`Block` / `Monitor` 等）与异常评分阈值调整。
- **Custom rules**：基于规则的表达式匹配（路径、Header、方法、IP 等），
  可设置动作与评分；也可用于观察和灰度。
- **Path exceptions**：为特定路径配置例外，避免误拦截（如管理后台、健康检查）。
- **WAF Engine · Detection**：引擎检测参数与异常评分灵敏度。

> 说明：演示实例的日志页（见 [日志](09-logs.md)）中出现了 `SSRF-005` 且动作显示 `Monitor`、`WAF SCORE 4`。
> 该规则命中回环地址 `127.0.0.1`（签名权重 4），低于引擎默认的聚合评分阈值（40），
> 因此按「低于阈值但已命中」记录为 `Monitor`；这不改变站点模式 `Block` 对其余超阈值命中的拦截行为。
> 调优时请以站点模式、规则类别开关、评分阈值与单规则权重的组合为准。

### 演练建议

1. 新站点先以 `Monitor` 观察一段时间，查看安全事件与误报；
2. 对确认无影响的类别切换为 `Block`，并配置 `Path exceptions`；
3. 用 `curl` 发送带测试载荷的请求（如带 `<script>` 的查询串）确认返回码与日志动作符合预期。

## 2. Rate Limiting（限流）

位于站点标签 `Rate Limiting`：按 IP、Host、路径、ASN、国家或请求头/Cookie/查询参数等维度限流，
支持 `Block`、`Challenge` 等动作，以及 `Rate limiting & challenge` 联动配置（见 Web Protection 子标签）。

## 3. Bot Protection（Bot 防护）

位于站点标签 `Bot Protection`：验证型 Bot 白名单、已知浏览器放行、其余流量动作等。
演示环境中未开启（态势条显示 `Bot protection OFF`）。

## 4. Access control（访问控制）

入口：站点详情 → **Access control**。

![访问控制](images/09-access-control.png)

子标签：

| 子标签 | 作用 |
| --- | --- |
| `IP rules` | 按 IP/CIDR 配置放行、封禁、挑战等规则；支持批量导入与命名规则 |
| `Geo restrictions` | 按国家/地区与 ASN 放行或拦截，可选「未知国家封禁」 |
| `Basic auth` | 为站点或路径启用 HTTP Basic 认证 |
| `Sign-in` | 站点登录/身份认证相关配置 |

页面下方 **Auto-blocked IPs** 显示边缘根据 WAF / 限流裁决自动封禁的 IP 及其攻击记录，
列表为空时显示「No auto-blocked IPs」及说明（IP 由 Agent 心跳上报同步）。
右上角 `Refresh` 与 `+ Add rule`。

### 站点级 vs 虚拟站点级策略

访问控制与防护策略可同时在站点级和虚拟站点级设置，**站点级策略优先于虚拟站点级**
（E2E 用例 T12 覆盖该优先级）。修改站点级策略后需等待下发 `Synced` 生效。

## 5. 核对预设逻辑的要点

- 新建站点默认种入 11 条内置 WAF 规则，站点模式为 `Block`（WAF ON）；但 `Under Attack Mode`、
  `Deep inspection`、限流与 Bot 防护默认 `OFF`，按需显式开启。
- `WAF` 计数为站点的 WAF 规则行数（按 `site_id` 统计 `rule` 表，无启用状态过滤；
  新建站点默认种入 11 条且均启用；截图 04/05/06/08 均为 11）。
- 未配置任何规则时访问控制页显示空状态，不显示伪造数据。
- 预设的生效状态会随开关实时变化（保存后刷新页面/重新进入标签页即可再次核对）。
