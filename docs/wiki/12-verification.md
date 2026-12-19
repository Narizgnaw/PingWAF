# 验证与证据

本页汇总候选版本 `v0.34.0-rc.1`（发布基线 `7158eee`，截图环境 `caa007d6`，workspace 版本 `0.33.39`）的验证结果，
2026-12-19 发布后补充验证（`main@2a486136`：Cookie 动态复现测试 PR #5、Windows OpenSSL 修复 PR #7），
以及最终 `main@f2abd96f`（产品代码同 `2a486136`，其后仅文档提交）上的 WSL 全量回归复测；
并说明 Wiki 截图（WSL Chromium 与 Windows Edge 原生两套）的生成方式与逐图核对结论。原始日志保存在工作区 `04-构建产物/日志/`，
详细报告见 `07-测试验证/20261219-全量测试报告.md`、`20261219-问题清单.md`、`20261219-修复记录.md`。

## 1. 构建与检查（WSL2，Linux）

| 检查 | 结果 | 证据 |
| --- | --- | --- |
| `cargo metadata --locked` | 通过 | `20261219-issue2-postmerge-verify.log` |
| `cargo check --locked --features=full --all-targets` | 通过（`caa007d6` Finished 1m27s；合并提交 `2a486136` 复测 Finished 1m07s） | `20261219-issue2-postmerge-verify.log`、`20261219-postmerge-pr7-wsl.log` |
| `cargo fmt --all --check` | 通过 | 同上 |
| `cargo build --locked --features=full --bin pingwaf` | 通过（dev profile 46.79s）；release 构建 `cargo build --locked --release --features full --bin pingwaf`（`7158eee`）10m30s EXIT 0；`pingwaf 0.33.39 (…, tls=openssl)` | `20261219-build-pingwaf-wsl.log`、`20261219-release-build-wsl.log`、`20261219-release-smoke-wsl.log`（版本串与 `/healthz` 冒烟） |

### 1.1 发布后补充验证（`main@2a486136`，2026-12-19 11:5x）

| 项 | 结果 | 日志 |
| --- | --- | --- |
| WSL 合并后回归 | check EXIT 0（Finished 1m07s）；`pingap-certificate` 17 passed；`pingwaf-vhost` 20 passed；Cookie 复现 3+3+1+1 passed | `20261219-postmerge-pr7-wsl.log` |
| Windows 原生 OpenSSL 后端（含 PR #7 修复的源码树 `win-src`） | `cargo check --locked --features=full --all-targets` EXIT 0；`pingap-certificate` 17、`pingwaf-vhost` 20、root `port_site listener_reconcile` 7 passed；`cargo build --locked --features full --bin pingwaf`（dev profile）成功（默认 features = OpenSSL，`tls=openssl`）；rustls 变体 `cargo check --locked --no-default-features --features tls-rustls,full --all-targets` EXIT 0（清理 hickory 构建残留后重跑，首跑 EXIT 101 为环境残留） | `20261219-windows-check-openssl-7.log`、`…certificate-tests-openssl.log`、`…vhost-tests-openssl-2.log`、`…tests-openssl-2.log`、`…build-openssl.log`、`20261219-windows-check-rustls-2.log` |
| Windows 原生运行时 + Edge 159 无头 UI | `/healthz` 200；seed 成功；13/13 PNG + `screenshots.json`；重启后 18380 监听并反代 `/app/hello`、`/api/hello` 200；apply 新端口暴露平台限制（Issue #8，`Not support restart`） | `20261219-windows-ui-smoke.log`、`20261219-windows-native-restart-check.log` |
| Windows 原生 Cookie 复现测试 | `pingap-location` 3 passed、`pingap-proxy` 1 passed；`pingap-core`/`pingap-plugin` 因既有测试代码 Unix 专属 API 无法编译（Issue #9） | `20261219-windows-cookie-repro-tests-openssl-3.log`、`…-openssl.log`、`…-2.log` |

> 说明：合并提交 `2a486136` 上执行的是 check + `pingap-certificate`/`pingwaf-vhost`/Cookie 复现定向回归；
> 随后在最终基线 `main@f2abd96f`（仅文档差异，产品代码同 `2a486136`）上**重跑了全 workspace**：
> **2653 passed / 0 failed / 11 ignored，EXIT 0**（64 个测试目标：36 个测试二进制 + 28 个 doc-test，经测试专用 DNS 中继，含 PR #5 的
> 8 条 `repro_r_ck_*`，日志 `20261219-workspace-tests-wsl-final.log`，`TEST_SHA=f2abd96f`）。
> 此前 `7158eee`（PR #5 合入前）全量为 `2645 passed / 0 failed / 11 ignored`（见 §2 说明）。
> WSL rustls 变体验证分别在 `7158eee`（root 7）与 `1e727fac`（Cookie 复现 8）上完成，同样见 §2。

## 2. 测试矩阵（WSL2，基线 `caa007d6`，合并后/变体见标注）

| 范围 | 结果 | 日志 |
| --- | --- | --- |
| 全 workspace `cargo test --locked --workspace --features full --no-fail-fast` | 原始（`caa007d6`）64 个测试目标（36 个测试二进制 + 28 个 doc-test）：2643 passed / 2 failed / 11 ignored（2 个失败为 `pingap-discovery` DNS 单测，UDP 53 被环境阻断）；测试专用 DNS 中继后（`7158eee`，PR #5 前）**2645 passed / 0 failed / 11 ignored，EXIT 0**；最终基线 `main@f2abd96f`（产品代码同 `2a486136`，含 PR #5 的 8 条 `repro_r_ck_*`）全量复测 **2653 passed / 0 failed / 11 ignored，EXIT 0**（64 个测试目标） | `20261219-workspace-tests-wsl.log`（原始保留）、`20261219-workspace-tests-wsl-dnsrelay-2.log`、`20261219-workspace-tests-wsl-final.log` |
| `pingwaf-vhost` | 20 passed（合并后 `2a486136` 复测通过） | `20261219-issue2-postmerge-verify.log`、`20261219-postmerge-pr7-wsl.log` |
| root `port_site` / `listener_reconcile` | 7 passed（143 filtered，`caa007d6`） | `20261219-issue2-postmerge-verify.log` |
| `pingap-certificate --lib`（合并后 `2a486136`） | 17 passed | `20261219-postmerge-pr7-wsl.log` |
| `port_sites_api` / `schema_matches_models` / `vhost_migration`（DB 契约） | 5 / 1 / 2 passed | `20261219-db-tests-wsl.log` |
| `pingwaf-server --lib` | 852 passed / 1 ignored | 同上 |
| `pingwaf-agent --lib` | 132 passed | 同上 |
| 上游 Cookie 合并单测：`pingap-core`（`get_cookie_value` 4、`merge_cookie_headers` 4）、`pingap-proxy --lib cookie` 4 | 全部 passed | `20261219-upstream-cookie-tests.log` |
| Cookie 动态复现（PR #5 `repro_r_ck_*`） | 8 条：core 3、location 3、proxy 1、plugin 1 全部 passed（`7158eee`/`1e727fac`；rustls 变体 `1e727fac` 同样 8 passed；合并后 `2a486136` 复测 3+3+1+1；Windows location 3 + proxy 1 passed） | `20261219-cookie-repro-tests-wsl-final.log`、`20261219-wsl-rustls-cookie-tests-3.log`、`20261219-postmerge-pr7-wsl.log` |
| WSL rustls 变体（`7158eee`） | check `--no-default-features --features tls-rustls,full --all-targets` 通过（2m32s）；root 7 passed；Cookie 复现 8 passed（`1e727fac`） | `20261219-wsl-rustls-verify.log`、`20261219-wsl-rustls-cookie-tests-3.log` |
| Web：`npm run lint` | 0 errors / 17 warnings（通过） | `20261219-web-ci-wsl.log` |
| Web：`npm test`（Vitest） | **73 files / 512 tests passed** | 同上 |
| Web：`npm run build` | 通过（6.17s） | 同上 |
| 功能 E2E（`tests/e2e/run.py`，隔离 netns） | **40 passed / 0 failed / 0 skipped**（B01–V04，158.1s） | `20261219-e2e-wsl-netns.log` |

说明：

- 全量测试原始 2 个 DNS 失败已定位为环境受限（`8.8.8.8:53` UDP 超时，HTTPS 正常），未修改产品/测试代码；
  测试专用中继（`dns_relay.py` + `dns_preload.so`，含响应源地址回写）后全量 2645/0/11 通过；
- 首次直接自启动 E2E 得到 3 passed / 37 failed，原因是宿主机既有实例占用 0.0.0.0:80/443，
  原始日志 `20261219-e2e-wsl.log` 保留；随后在 `unshare -n` 隔离网络命名空间 + 新库
  `pingwaf_r1_e2e` 下复测 40/40 通过；
- 上游 Cookie 合并的 4 个边界（R-CK-01～04）已由 8 条动态复现用例确认当前行为（characterization，非期望契约）；
  修复策略待决策（见 [运维与已知限制](11-operations.md)）。

## 3. Wiki 截图生成方式

1. 在 WSL2 `unshare -n` 隔离命名空间中启动 `pingwaf all-in-one`（全新库 `pingwaf_wiki`，
   控制台 `https://127.0.0.1:19180`，数据面 `127.0.0.1:18180/18543`）；
2. `03-工具脚本/wiki-seed.py` 通过 REST API 创建演示数据：站点 `Demo Edge`
   （`127.0.0.1:18380 HTTP`）、上游池 `demo-pool` → `127.0.0.1:18301`、
   虚拟站点 `Demo Main`（`demo.local`）、`Wildcard Apps`（`*.demo.local`）、`Fallback`（默认回退）、
   路由 `/api`（`strip_prefix`）与 `/app`；`POST /sites/<id>/apply` 返回 `listener_state=synced`；
3. `03-工具脚本/wiki-screenshots.mjs` 使用 Playwright Chromium（1440×900，headless）真实登录后
   按路由截图 13 张，输出 `screenshots.json`；
4. 原始日志：`04-构建产物/日志/20261219-wiki-screenshots-wsl.log`；
   截图副本：`07-测试验证/wiki-screenshots/` 与本目录 `images/`。

## 4. 逐图核对（界面与预设逻辑）

| 截图 | 页面 | 核对结论 |
| --- | --- | --- |
| `01-login.png` | 登录 | 邮箱/密码表单、Passkey 登录、语言切换（English/中文/日本語）齐全 |
| `02-dashboard.png` | Dashboard | 指标卡片完整；站点数 `3`（含系统默认 80/443）、Agent `1/1 1 online`、`Process CPU` 有值；无流量时显示「No data in this window」 |
| `03-sites.png` | 站点列表 | `Demo Edge` 监听 `127.0.0.1:18380 HTTP`、3 个虚拟站点、`Active/Synced`、`Self-signed`；系统默认 HTTP(80)/HTTPS(443) 为 `System` 站点且无虚拟站点 |
| `04-site-basic.png` | 站点 Basic | 头部徽标、`WAF 11 / Rate Limiting 0 / SSL-TLS 1 / Upstreams 1`、`Pause`；自签 HTTPS 提示横幅；`Trusted Proxy` 默认关闭；`Forwarded headers` 默认 `Append (default)` |
| `05-virtual-sites.png` | 虚拟站点列表 | 3 个虚拟站点与条件标签、优先级、默认池、路由数（`2 routes`）、`Fallback Default`、未匹配动作 `not_found` 均正确 |
| `06-vsite-edit.png` | 编辑虚拟站点 | Basics 字段完整（Enabled 开、默认池 `demo-pool`），右侧 Match simulator 可输入 Host/Method/Path/Query/Client IP/SNI/Headers |
| `07-site-tree.png` | 站点树 | 汇总 `3 sites / 3 ports / 3 virtual sites`；系统站点显示无虚拟站点；`Demo Edge` 下三个虚拟站点与优先级、默认池正确 |
| `08-protection-waf.png` | Web Protection | 子标签完整；生效态势显示 `Site mode Block`、`WAF ON`、`Deep inspection OFF`、`Under Attack Mode OFF`、10 类规则 `Block`、限流挑战与 Bot 防护 `OFF`；Protection mode 三档中 `Block` 选中 |
| `09-access-control.png` | 访问控制 | 子标签 IP rules / Geo restrictions / Basic auth / Sign-in；空状态「No auto-blocked IPs」 |
| `10-ssl.png` | SSL/TLS | 统计卡片全 0、`Certificates` / `Application log` 标签、过滤与空状态「No certificates」及主操作按钮 |
| `11-agents.png` | Agents | 统计 `1/1/0/0`；节点 `ZIRAN-HOMEPC`、版本 `0.33.39`、`Online`、角色 `Issuer`、心跳 `this minute` |
| `12-logs.png` | Logs | 三个日志标签、搜索字段提示与语法说明；2 条演示探测产生的安全事件（`SSRF-005` / `Monitor` / 分数 4）与预设一致 |
| `13-settings.png` | Settings | Appearance（主题三档、语言三档）、Passkeys 开关、Control plane HTTPS（自签提示与 `HTTPS` 状态）及完整页内目录 |

> 布局说明：`03-sites.png` 在 1440 宽度下最右侧 `REQUESTS` 列需横向滚动查看；
> `13-settings.png` 右下角悬浮助手按钮局部遮挡底部按钮（可滚动）。均为视口/浮层布局，非功能缺陷。
>
> 截图中的实例为演示库，未配置业务上游（`127.0.0.1:18301` 未监听），因此对 `18380` 的探测返回 503
> 并产生上述安全事件记录；这不影响控制台页面与预设核对。

### 4.1 Windows 原生控制台截图（Edge 159，补充证据）

除上表的 WSL 截图（主截图集，嵌入各功能页）外，Windows 原生 `pingwaf.exe`（`tls=openssl`，debug 构建）
在独立库 `pingwaf_win_ui` 上以同一套演示数据（`03-工具脚本/win-wiki-seed.py`）与
`03-工具脚本/win-wiki-screenshots.mjs`（Playwright 驱动系统 Edge 159.0.4402.55，无头，1440×900）
重新截取 13 张截图：副本位于本目录 `images/windows/`（含 `screenshots.json`），
原始日志 `04-构建产物/日志/20261219-windows-ui-smoke.log`（`HEALTH_OK=True`、`SEED_EXIT=0`、`PNG_COUNT=13`）。

截图时 Windows 上“变更监听端口集合”的 apply 返回 `Not support restart`（Issue #8，见 [运维与已知限制](11-operations.md)），
因此该组截图中站点状态显示 `Apply failed` 徽标与 `1 node(s) offline or degraded` 提示；
这是 Windows 平台限制的真实呈现，重启进程后数据面 18380 监听与反代已验证通过
（`20261219-windows-native-restart-check.log`，`RESULT=PASS`）。页面结构与 WSL 截图集一致，
已逐图核对关键页面：

| 截图（`images/windows/`） | 页面 | 核对结论（相对 §4 预设） |
| --- | --- | --- |
| `02-dashboard.png` | Dashboard | 指标卡片与站点数 `3`（3 active）一致；Agent 卡片因 apply 失败显示 `0/1 Active agents`、`0 online`（WSL 版为 `1/1`、`1 online`）；无流量卡片显示 `No data in this window` |
| `06-vsite-edit.png` | 编辑虚拟站点 | Basics 字段（Enabled、默认池 `demo-pool`）与右侧 Match simulator 可见 Host / Method / Path / Query string / Client IP / SNI（`Headers` 输入在视口折叠下方） |
| `08-protection-waf.png` | Web Protection | 头部 `WAF 11 / Rate Limiting 0 / SSL-TLS 1 / Upstreams 1`；生效态势 `Site mode Block`、`WAF ON`、10 类规则 `Block`、限流挑战/Bot 防护 `OFF` 均一致；`Protection mode` 卡片因页面顶部多了 3 条警示横幅，选中项 `Block` 位于视口折叠下方 |

其余 10 张与 §4 表同名页面一一对应（`01-login`～`13-settings`）：除上文的 `Apply failed` / 离线节点提示与顶部警示横幅外，
apply 未生效还带来三处可见的连带差异——`11-agents.png` 节点状态为 `Degraded`（`Online 0 / Degraded 1`，WSL 版为 `Online`、`1/1/0/0`）；
`12-logs.png` 为空状态 `0 results` / `No log entries`（数据面未应用新监听集、无探测流量，WSL 版有 2 条 `SSRF-005` 事件）；
`04-site-basic.png` 的 `Forwarded headers` 默认值位于视口折叠下方未截到。其余页面结构与预设计数一致。
功能页主图仍引用 WSL 截图集 `images/*.png`。

## 5. 复现命令（节选）

```bash
# 隔离环境启动演示实例并截图（WSL root）
unshare -n bash /mnt/e/PINGWAF/04-构建产物/tmp/wiki-demo-run.sh

# E2E（隔离网络命名空间）
unshare -n bash -c 'ip link set lo up; ... python3 tests/e2e/run.py --binary <pingwaf> --db-url <dsn>'
```

脚本与完整参数见 `04-构建产物/tmp/wiki-demo-run.sh`、`tests/e2e/README.md`。
