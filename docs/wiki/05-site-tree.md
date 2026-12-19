# 站点树

**Site tree** 把「监听端口 → 站点 → 虚拟站点 → 默认上游池」压缩到一屏，适合在变更前快速确认
每个站点绑定了哪些端口、每个虚拟站点由哪些条件命中以及回源到哪个池。

![站点树](images/07-site-tree.png)

## 页面要素

- **Local listeners 汇总**：右上角显示 `3 sites`、`3 ports`、`3 virtual sites` 计数徽标
  （计数包含系统默认 80/443 站点）。
- **站点节点**：名称、`System` 标签（默认站点）、`Active`/`Paused`、`Synced` 状态、
  监听地址与协议标签（如 `0.0.0.0:80 HTTP`、`0.0.0.0:443 HTTPS`、`127.0.0.1:18380 HTTP`）。
  每个站点行右侧有 `View site` 外链与编辑按钮。
- **虚拟站点子节点**：显示名称、优先级徽标（如 `Priority 200`）、匹配条件摘要
  （`exact: demo.local`、`wildcard: *.demo.local`、`No Host condition`）、
  `Default fallback` 标记与 `Default pool: demo-pool`。每个子节点右侧有编辑按钮。
- 顶部工具：`Refresh`、`Collapse all`、按站点/端口/虚拟站点搜索。
- 系统默认站点当前没有虚拟站点时显示「No virtual sites in this site.」，表示该站点只作为兜底监听存在，
  可为其添加虚拟站点，或忽略（未命中时返回站点级未匹配动作）。

## 使用场景

- 多端口站点（一个站点多个端口）可以在一行中看到全部监听地址，便于核对协议与端口是否正确。
- 修改虚拟站点优先级或删除池之前，先在树里确认引用关系，避免出现「池被删除但路由仍引用」。
- 排查请求落到错误源站时，结合虚拟站点编辑页的 Match simulator 一起使用。
