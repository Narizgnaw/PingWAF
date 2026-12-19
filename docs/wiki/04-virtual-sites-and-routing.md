# 虚拟站点与路由

一个站点可以承载多个**虚拟站点（Virtual Site）**：虚拟站点根据请求特征（Host、Header、Query、
Cookie、Method、来源 IP、SNI 等）把流量分流到不同的上游池与路由。典型用法是在同一组监听端口上
托管多个域名，或为同一域名的不同路径/来源选择不同源站。

## 1. 虚拟站点列表

入口：站点详情 → **Virtual sites**。

![虚拟站点列表](images/05-virtual-sites.png)

- 顶部横幅：`When nothing matches: not_found`，右侧 `Change unmatched action` 可改为自定义响应等动作。
- 每个虚拟站点是一张卡片，包含：
  - 拖拽/排序序号、名称、备注；
  - 匹配条件标签，例如 `Host: demo.local`（精确）或 `Host: *.demo.local`（通配）；
  - `Default pool: demo-pool` 与路由数量（`2 routes`）；
  - `Priority` 数字输入、启用开关、上移/下移、编辑、复制、删除；
  - `Fallback` 带 `Default` 标记：`default / any`，无匹配条件，仅在其它虚拟站点都不匹配时兜底。
- 示例中有三个虚拟站点：`Wildcard Apps`（`*.demo.local`，优先级 200，1 个子域标签通配）、
  `Demo Main`（`demo.local`，优先级 100，2 条路由：`/api` 与 `/app`）、`Fallback`（默认回退，优先级 1000）。
  `Wildcard Apps` 与 `Fallback` 未配置路由，卡片显示 `0 routes`，命中后直接使用各自默认池。

### 匹配与优先级规则

- **Host**：`exact` 精确匹配（大小写不敏感、忽略末尾点与端口）；`wildcard` 通配（`*.demo.local` 只匹配
  一个子域标签，`a.b.demo.local` 不匹配）。
- **Header / Query / Cookie**：按名称/值条件匹配；Header 名称大小写不敏感。
- **Method**、**来源 IP 段**、**SNI**：按配置条件匹配。
- **优先级**：数值越高越先匹配；同优先级时按条件更具体者优先；启用开关关闭的虚拟站点跳过；
  全部未命中时使用 `Fallback`（若存在），否则执行站点级「未匹配动作」。
- 未启用任何虚拟站点或请求未匹配且无 Fallback 时，按未匹配动作处理（默认 `not_found` 404）。

## 2. 编辑虚拟站点与匹配模拟器

点击虚拟站点行进入编辑页（或在列表中直接点编辑图标）。

![编辑虚拟站点](images/06-vsite-edit.png)

### 左侧：Basics 与匹配条件

- `Name`、`Priority`、`Remark`；
- `Enabled`：关闭后该虚拟站点被跳过，请求继续尝试下一个；
- `Set as default (fallback)`：作为默认回退（不要求匹配条件，优先级最低）；
- `Default pool`：虚拟站点内所有路由都未命中时使用的上游池；留空时未命中返回 503。
  下方 `Manage site upstream pools →` 跳转站点级上游池管理。
- 页面继续向下为 Host、Header、Query、Cookie、Method、IP 段等匹配条件与路由列表。

### 右侧：Match simulator（匹配模拟器）

输入一个模拟请求（Host、Method、Path、Query string、Client IP、SNI、Headers 等），
模拟器实时返回命中的虚拟站点、命中的路由以及决策轨迹（Trace），用于在保存前验证匹配逻辑。
E2E 用例 T21 用 10 组样例校验了模拟器与真实数据面行为一致。

## 3. 上游池与上游

- **上游池（Upstream Pool）**：一组上游节点及负载均衡策略（`round_robin`、最少连接、随机、
  一致性哈希等）。演示数据中的 `demo-pool` 为 `round_robin`。
- **上游（Upstream）**：`地址:端口`、权重、是否 TLS、所属池等；演示数据为 `127.0.0.1:18301`。
- 删除上游池前需先处理引用它的虚拟站点默认池与路由。

## 4. 路由

路由决定「虚拟站点命中后把请求发往哪个上游池」。

| 匹配类型 | 说明 | 示例 |
| --- | --- | --- |
| `prefix` 前缀 | 按路径前缀匹配，可选 `strip_prefix` 去掉前缀后回源 | `/api` + `strip_prefix=true` |
| `exact` 精确 | 路径完全相等，可配合 `rewrite_path` 改写回源路径 | `/health` → `/healthz` |
| `regex` 正则 | 正则匹配路径 | `^/v[0-9]+/` |

- 每条路由有 `priority`（越高越先匹配）；同优先级按更具体者优先。
- 路由可选绑定 `pool_id`；支持覆盖回源 `Host`（`upstream_host`）等。
- **注意**：路径为 `/` 的 prefix 路由会被**无条件拒绝**（与是否设置默认池无关）：
  接口返回 `400 a prefix route on '/' conflicts with the default pool fallback`，前端路由对话框同样拦截。
  `/` 的兜底语义由虚拟站点的 `Default pool` 承担，请改用非根前缀（如 `/app`）或 `exact` 路由。
  该行为在 Wiki 演示数据造数时实际触发并验证。
- E2E 用例覆盖：T16 前缀 + strip_prefix、T17 精确 + rewrite_path、T18 正则、T19 优先级与同优先级特例、
  T20 回源 Host 覆盖。

## 5. 上线检查清单

1. 站点监听端口与协议正确，且端口未被占用；
2. 每个虚拟站点至少有一个匹配条件或为 Fallback；
3. 默认池/路由指向的上游池存在且有健康上游；
4. 在 Match simulator 中验证典型 Host 与路径；
5. 保存后等待 `Synced`，用 `curl -H 'Host: ...' http://<地址>:<端口>/<路径>` 实测。
