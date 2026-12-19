# PingWAF Wiki（仓库内版本）

欢迎来到 PingWAF 产品 Wiki。本 Wiki 以仓库内 Markdown 形式维护（`docs/wiki/`），
所有截图均来自真实运行的 PingWAF 实例（见 [截图与验证](#截图与验证)）。

> 说明：GitHub 的 fork 仓库 Wiki 需要先在网页端创建首个页面才会生成
> `*.wiki.git` 仓库，当前 API/CLI 无法初始化，因此本 Wiki 随代码仓库一起
> 版本化交付，README、Release 与仓库内导航均可直接访问这些页面。

## 导航

| 页面 | 内容 |
| --- | --- |
| [01-安装与启动](01-installation.md) | Docker Compose / 源码构建 / 二进制 + systemd，运行模式、端口、管理员初始化 |
| [02-控制台导览](02-console-guide.md) | 登录、Dashboard、导航结构、语言与主题 |
| [03-站点管理](03-sites.md) | 端口站点（含多端口）、系统默认 80/443 站点、配置下发与状态 |
| [04-虚拟站点与路由](04-virtual-sites-and-routing.md) | 虚拟站点的 Host/Header/Query/Cookie/Method/IP 匹配、优先级、上游池、路由与匹配模拟器 |
| [05-站点树](05-site-tree.md) | 一屏查看监听端口 → 站点 → 虚拟站点 → 默认池 |
| [06-安全防护](06-security.md) | Web Protection 预设与生效态势、站点模式、访问控制、封禁列表 |
| [07-SSL/TLS 证书](07-ssl-tls.md) | 自签证书、ACME 申请、上传、mTLS、全局证书管理 |
| [08-Agents 与 Tunnels](08-agents-and-tunnels.md) | 边缘节点健康、角色、心跳、隧道 |
| [09-日志与可观测性](09-logs.md) | 安全事件、访问日志、控制面日志、搜索语法 |
| [10-系统设置](10-settings.md) | 外观、Passkey、控制面 HTTPS、源站 TLS、缓存、AI/MCP、Elasticsearch 等 |
| [11-运维与已知限制](11-operations.md) | 配置版本回滚、备份升级、Cookie 合并边界（R-CK-01～04）、环境受限项 |
| [12-验证与证据](12-verification.md) | 测试矩阵摘要、截图生成方式与逐图核对 |
| [使用说明（操作手册）](USER-GUIDE.md) | 面向使用者的端到端操作步骤：从登录到上线一个站点 |

## 功能全景

PingWAF 是建立在 [pingap](https://github.com/vicanso/pingap) / Cloudflare
[Pingora](https://github.com/cloudflare/pingora) 之上的分布式 Web 应用防火墙：
单一控制面定义站点、规则与策略，一个或多个边缘 Agent 通过 gRPC 双向流实时同步并执行。

- **站点模型**：一个「站点」对应一组监听端口（每个端口一种协议 HTTP/HTTPS）与一组虚拟站点；
  虚拟站点按 Host / Header / Query / Cookie / Method / IP / SNI 匹配请求，再按路由选择上游池。
- **安全能力**：语义 WAF（SQLi/XSS/RCE/路径穿越/命令注入、libinjection、签名匹配、表达式规则、异常评分）、
  CC 防护、Bot 防护、IP/地理访问控制、Basic Auth、限流、mTLS、ACME 自动证书、后量子 TLS。
- **默认策略**：新建站点默认种入 11 条内置 WAF 规则且站点模式为 `Block`（WAF ON）；
  深度检测、Under Attack 模式、限流与 Bot 防护默认关闭，按站点显式开启。
  站点页可一键查看「Current effective posture（当前生效态势）」。
- **可观测**：请求/安全日志、原始请求响应抓取、分析看板、配置版本与回滚。

## 截图与验证

- 截图目录：`docs/wiki/images/`（13 张 PNG，1440×900，来自真实控制台，WSL Chromium）；
  `docs/wiki/images/windows/` 为 Windows 原生 Edge 159 补充截图集（13 张 + `screenshots.json`，见 `12-verification.md` §4.1）。
- 生成环境：WSL2 内 `unshare -n` 隔离网络命名空间，全新数据库 `pingwaf_wiki`，
  二进制 `pingwaf 0.33.39 (caa007d6…, tls=openssl)`。
- 演示数据：站点 `Demo Edge`（127.0.0.1:18380 HTTP）、上游池 `demo-pool` → `127.0.0.1:18301`、
  虚拟站点 `Demo Main`（exact `demo.local`）、`Wildcard Apps`（wildcard `*.demo.local`）、
  `Fallback`（默认回退）、路由 `/api` 与 `/app`。
- 截图脚本：`03-工具脚本/wiki-seed.py`、`03-工具脚本/wiki-screenshots.mjs`，
  日志 `04-构建产物/日志/20261219-wiki-screenshots-wsl.log`。

完整测试矩阵、问题清单与修复记录见工作区 `07-测试验证/` 下的
`20261219-全量测试报告.md`、`20261219-问题清单.md`、`20261219-修复记录.md`。
