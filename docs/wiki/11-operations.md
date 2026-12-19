# 运维与已知限制

## 1. 配置版本与回滚

- 每次配置变更都会生成一个版本快照，可在控制台 **Configuration versions** 中：
  - 按时间/操作者筛选版本；
  - 对比相邻版本的表级差异；
  - 在二次确认后回滚到指定版本（回滚后数据面恢复旧行为）。
- 回滚属于配置变更，同样需要等待下发 `Synced` 并复测；E2E 用例 T24 验证了回滚后的行为恢复。

## 2. 备份与升级

- **数据库**：PostgreSQL 定期逻辑备份（`pg_dump`）或快照；升级前先做快照。
- **PINGWAF_SECRET_KEY**：与数据库分开备份；丢失后通知渠道/AI/备份目标等密封字段无法恢复。
- **升级步骤**：
  1. 阅读 Release Notes 与迁移说明；
  2. 备份数据库与当前二进制/镜像标签；
  3. 停止旧版本，替换二进制/镜像，启动并确认 `/healthz` 返回 `{"status":"ok","database":"up"}`；
  4. 检查控制台版本、Agent 心跳、站点下发状态与关键业务请求；
  5. 回滚方式：恢复旧二进制/镜像标签并按需恢复数据库快照。
- 分布式部署先升级控制面再滚动升级 Agent；确认 `LAST SYNC` 更新。

## 3. 日志与容量

- 日志保留策略在 Settings → Log retention 配置；历史日志可用 `Purge old logs` 清理或 `Export JSON` 归档。
- 开启原始请求抓取与 Elasticsearch 外送会显著增加存储占用，按需配置上限与保留时间。

## 4. 已知限制与验证边界（候选版本 v0.34.0-rc.1，2026-12-19 更新）

### 4.1 Cookie 头合并边界（R-CK-01～04）

上游 v0.33.39 按 RFC 9113 §8.2.3 将多个 `Cookie` 请求头合并为单个字段（`merge_cookie_headers`，
入口 `early_request_filter` 与转发前各调用一次）。该项在 `pingap-core` / `pingap-proxy` 的单元测试全部通过。
以下 4 个边界已通过**组件级动态复现测试**确认（PR #5，测试代码 `repro_r_ck_*`，WSL OpenSSL/rustls 与
Windows 原生 location/proxy 均通过）：

| 编号 | 边界 | 影响 | 状态 |
| --- | --- | --- | --- |
| R-CK-01 | Cookie 值含非 UTF-8 字节（obs-text）时，整罐 Cookie 对 `get_cookie_value`/WAF Cookie 规则不可见 | 潜在绕过/漏检（安全相关，细节不在公开文档展开） | 组件级动态复现已确认 |
| R-CK-02 | 合并后总长超 8 KiB 返回 431；两个合法 4 KiB 级 Cookie 头合并后可能触限 | 原本合法请求被拒 | 组件级动态复现已确认 |
| R-CK-03 | 全空 `Cookie` 头在合并后被删除，改变「Cookie 头存在性」条件语义 | 条件匹配结果变化 | 组件级动态复现已确认 |
| R-CK-04 | 针对 `Cookie` 头的条件由「首字段值」变为「整罐合并值」 | 既有规则/路由条件命中变化 | 组件级动态复现已确认 |

上述测试断言的是**当前实际行为**（characterization），不是期望契约；修复策略与断言改写待产品/安全决策后另立变更。
详细分析见工作区 `07-测试验证/20261219-Cookie风险动态复现.md` 与 `20261219-问题清单.md`。

### 4.2 验证环境限制

- **DNS 出站**：WSL 环境无法访问外网 UDP 53（`8.8.8.8:53` 超时，HTTPS 正常），原始全量测试中
  `pingap-discovery` 的 2 个 DNS 单元测试失败（2643 passed / 2 failed / 11 ignored，原始日志保留）。
  使用**测试专用** DNS 中继（不改产品/测试代码）复跑后为 **2645 passed / 0 failed / 11 ignored**
  （`7158eee`，PR #5 前），最终基线 `main@f2abd96f` 全量复测为 **2653 passed / 0 failed / 11 ignored，EXIT 0**；
  属环境受限，不是产品缺陷。
- **端口占用**：宿主机存在既有 PingWAF 实例占用 80/443 时，自启动 E2E 需在隔离网络命名空间
  （`unshare -n`）或以独立端口运行；本轮最终结果以隔离环境 40/40 通过为准。
- **ACME**：公共 ACME 签发依赖公网域名解析与 80/443 可达，本环境未对真实 CA 做签发验证；
  证书页面、自签流程、SNI 多证书选择已由 E2E 与截图覆盖。
- **Windows 原生**：已完成 `check`（OpenSSL 与 rustls 两种后端变体）、OpenSSL 侧的针对性单元测试、
  debug 构建（`cargo build --locked --features full --bin pingwaf`，默认 features 即 OpenSSL）、
  原生 `pingwaf.exe` 启动、Edge 159 无头 13 张控制台截图、
  重启后数据面 18380 反代演示后端验证。Windows 原生截图副本见 `12-verification.md` §4.1。
  已知限制：
  - **变更监听端口集合的 apply 不支持零停机**：Windows 上返回
    `listener replacement failed: Not support restart`，控制台显示 `Apply failed`；需重启进程使新配置生效
    （重启后配置生效与代理已验证）。Issue
    [#8](https://github.com/Narizgnaw/PingWAF/issues/8)。
  - **部分测试代码仅 Unix**：`pingap-core` 与 `pingap-plugin` 的 lib 测试辅助代码使用
    `SocketDigest::from_raw_fd(-1)`、`std::fs::Metadata::size()` 等 Unix 专属 API，导致这两个 crate 的
    lib 测试无法在 Windows 编译（不影响产品运行时）；`pingap-location`/`pingap-proxy` 的 Cookie 复现测试
    与 `pingap-certificate`/`pingwaf-vhost`/root 测试在 Windows 原生通过。Issue
    [#9](https://github.com/Narizgnaw/PingWAF/issues/9)。
  - Windows 上未运行 40 项 `unshare -n` 网络命名空间 E2E 套件；完整测试矩阵见
    工作区 `07-测试验证/20261219-全量测试报告.md` 与 `20261219-环境矩阵.md`。

## 5. 故障排查速查

| 现象 | 排查方向 |
| --- | --- |
| 新库写入返回 `403 password_change_required` | 首次登录后先修改管理员口令，再重新登录 |
| 站点端口保存返回 `409 site.listener_conflict` | 端口已被其他站点或系统站点占用，换端口或先释放 |
| 创建 `/` 前缀路由返回 `400 conflicts with the default pool fallback` | prefix `/` 被无条件拒绝（与默认池无关）；改用 `/app` 等非根前缀或 exact 路由，`/` 兜底由 Default pool 承担 |
| 站点 `APPLY STATUS` 非 `Synced` | 查看 Agent 是否在线、下发错误信息与 `Logs → Control plane` |
| Windows 上新增/修改站点端口后 apply 失败并提示 `Not support restart` | 这是当前 Windows 平台的已知限制（Issue #8）：变更监听端口集合需要进程替换，Windows 不支持零停机替换；重启 PingWAF 进程后新配置生效，重启后监听端口与反代已验证 |
| 请求返回 404/503 | 检查虚拟站点匹配条件/优先级、未匹配动作、默认池或上游健康 |
| 浏览器证书告警 | HTTPS 监听仍为自签；申请 ACME 证书或上传证书，并确认证书覆盖 SNI 主机名 |
| 规则命中却未拦截 | 查看站点模式、规则类别开关、评分是否低于阈值（低于阈值记为 `Monitor`） |
