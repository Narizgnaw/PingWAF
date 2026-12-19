# PingWAF for Windows 使用指南

PingWAF 是 Web 应用防火墙（WAF）的反向代理与控制平面一体化产品。Windows 版把原先的「单二进制 + 命令行」封装为桌面软件体验：

> 安装 → 配置向导 → 后台服务自动运行 → 系统托盘「PingWAF 控制中心」→ 浏览器控制台 → 一键诊断 / 日志 → 干净卸载

无需 WSL、无需手动拼命令行参数，日常操作全部可以在控制中心或控制台完成。

---

## 1. 系统要求

| 项目 | 要求 |
| --- | --- |
| 操作系统 | Windows 10 22H2 / Windows 11 / Windows Server 2022 及以上，x64 |
| 权限 | 安装服务、配置防火墙需要管理员权限；普通权限可使用「用户模式」 |
| 浏览器 | Microsoft Edge / Google Chrome 最新版 |
| 数据库 | PostgreSQL 14+（本机或可访问的实例）；需要预先准备一个账号（有 CREATEDB 权限更佳，`setup` 可自动建库） |

---

## 2. 安装

### 2.1 MSI 安装包（推荐）

下载 `PingWAF-<版本>-windows-amd64.msi` 后双击，或使用静默安装：

```powershell
msiexec /i PingWAF-0.33.39-windows-amd64.msi /qn
```

MSI 会：

- 安装程序到 `C:\Program Files\PingWAF\`（`pingwaf.exe`、`pingwaf.ico`、示例 `pingwaf.toml`、`README.md`、`WINDOWS.md`、`LICENSE`）
- 创建数据目录 `C:\ProgramData\PingWAF\{config,logs,data\cache,run,backups}`（卸载时保留数据）
- 注册 Windows 服务 **PingWAF**（显示名 `PingWAF Web Application Firewall`，LocalSystem，手动启动）；之后运行 `pingwaf setup` 或 `pingwaf service install` 会为其配置失败自动恢复策略（5s/10s/30s，24 小时复位）
- 创建开始菜单快捷方式：**PingWAF 控制中心**、**PingWAF 控制台**、**PingWAF 使用指南**；可选创建桌面快捷方式「PingWAF 控制中心」
- 把安装目录加入系统 `PATH`（卸载时移除）

> 服务安装后**不会自动启动**：先运行一次 `setup`（见第 3 节）配置数据库与管理员账号，`setup` 会把服务设为自动启动并拉起。

### 2.2 便携 ZIP

解压 `pingwaf-windows-amd64.zip` 到任意目录，在该目录打开 PowerShell：

```powershell
.\pingwaf.exe setup
```

便携包不写 `Program Files`，但同样默认使用 `%ProgramData%\PingWAF` 作为数据目录（可用 `--data-dir` 改到别处）。

### 2.3 脚本安装（自动下载 + 校验）

```powershell
powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -MsiPath .\PingWAF-0.33.39-windows-amd64.msi -Quiet
```

常用参数：

| 参数 | 说明 |
| --- | --- |
| `-Version latest` | 从 GitHub Releases 下载最新版 MSI 并校验 `.sha256` |
| `-MsiPath <path>` | 使用本地 MSI（同名 `.sha256` 存在时自动校验） |
| `-Quiet` | 静默输出 |
| `-InstallDir <dir>` | 自定义安装目录（传给 `INSTALLFOLDER`） |
| `-Uninstall` | 卸载（配合 `-MsiPath` 或按产品码卸载） |
| `-PurgeData` | **仅与 `-Uninstall` 合用**：同时删除 `%ProgramData%\PingWAF`；静默模式必须同时加 `-Force` |
| `-RunSetup` | 安装完成后立即执行 `pingwaf.exe setup`（默认不执行） |

---

## 3. 首次配置向导 `pingwaf setup`

### 3.1 交互式向导（推荐）

以管理员身份打开 PowerShell：

```powershell
pingwaf setup
```

向导依次询问（回车接受方括号中的默认值）：

1. PostgreSQL 连接串（默认 `postgres://pingwaf:pingwaf@127.0.0.1:5432/pingwaf`）
2. 控制台监听地址（默认 `127.0.0.1:9080`）
3. gRPC 监听地址（默认 `127.0.0.1:9090`）
4. 管理员邮箱（默认 `admin@pingwaf.local`）
5. 管理员密码（留空自动生成 32 位随机密码，仅本次显示）
6. 需要放行的防火墙端口（留空不放行，例如 `9080,80,443`）

向导随后自动完成：检查数据库（目标库不存在且账号有 CREATEDB 权限时自动建库）→ 原子写入 `config\pingwaf.toml` 与 `config\install.json` → 安装/更新并启动 Windows 服务 → 轮询 `https://127.0.0.1:9080/healthz` 直到 `status=ok, database=up` → 输出摘要（控制台地址、管理员邮箱、一次性密码、配置路径、日志目录）。

### 3.2 静默配置（适合脚本/CI）

```powershell
pingwaf setup --yes `
  --db-url "postgres://pingwaf:密码@127.0.0.1:5432/pingwaf" `
  --admin-email "admin@example.com" `
  --admin-addr "127.0.0.1:9080" `
  --firewall "9080,80,443" `
  --open
```

常用参数：

| 参数 | 说明 |
| --- | --- |
| `--config <path>` | 配置文件路径（默认 `<数据目录>\config\pingwaf.toml`） |
| `--data-dir <dir>` | 数据目录（默认 `%ProgramData%\PingWAF`，或环境变量 `PINGWAF_DATA_DIR`） |
| `--db-url <url>` | PostgreSQL 连接串 |
| `--admin-addr` / `--grpc-addr` | 监听地址，默认 `127.0.0.1:9080` / `127.0.0.1:9090` |
| `--admin-email` / `--admin-password` | 初始管理员；密码为空则生成随机密码 |
| `--jwt-secret <s>` | JWT 密钥（为空则生成 64 位随机 hex） |
| `--tls-sans <csv>` | 自签证书 SAN，默认 `127.0.0.1,localhost` |
| `--no-service` | 强制用户模式（不安装 Windows 服务，无需管理员） |
| `--service` | 强制安装/更新 Windows 服务 |
| `--no-start` | 只写配置，不启动 |
| `--firewall <ports>` | 添加仅限 `pingwaf.exe` 的入站规则 `PingWAF Console (TCP n)` / `PingWAF Data (TCP n)` |
| `--open` | 就绪后打开默认浏览器 |
| `--yes` / `-y` | 非交互模式 |
| `--force` | 重新生成密钥并覆盖已有配置 |
| `--json` | 以 JSON 输出摘要（脚本友好） |

> 安全提示：`--db-url` 会出现在进程命令行中，生产环境更推荐用交互式向导输入；所有输出、日志与诊断都会把连接串密码打码为 `***`。`setup` 在写入任何密钥之前会用 `icacls` 把整个数据目录树（`config` / `logs` / `run` / `data` / `backups`）收紧为仅 SYSTEM、Administrators 与当前用户可访问，条目为可继承的 `(OI)(CI)F`，之后在其中创建的文件自动继承同样权限（收紧失败会给出明确告警与手工修复命令，目录与文件分别使用 `:(OI)(CI)F` 与 `:F`）。由于权限已收紧，其他本机标准用户无法再以用户模式共用同一数据目录；如需多用户共用请改用 Windows 服务模式，或让每个用户用自己的 `--data-dir`。详见 [§7.1 数据目录权限模型](#71-数据目录权限模型)。

### 3.3 用户模式（无管理员权限）

```powershell
pingwaf setup --yes --no-service --db-url "postgres://user:pass@127.0.0.1:5432/pingwaf"
```

此时不注册服务，PingWAF 以当前用户身份作为分离进程运行（PID 记录在 `run\user-mode.json`，日志在 `logs\pingwaf-user.log`）。`pingwaf service start|stop|restart|status` 会在未安装服务时自动操作该用户模式进程。

---

## 4. PingWAF 控制中心（托盘 + 原生窗口）

运行 `pingwaf desktop`（或开始菜单/桌面快捷方式「PingWAF 控制中心」）：

- **原生窗口**：彩色状态点（`● 服务运行中` / `● 运行中（用户模式）` / `● 服务已停止` / `● 未运行`，健康检查未通过时变橙并提示）、控制台地址、版本、数据目录，以及按钮：打开控制台（默认）、启动服务 / 停止服务、重启服务、运行诊断、打开日志目录、打开数据目录。
- **系统托盘**：左键单击/双击打开控制中心；右键菜单：打开控制中心、打开控制台、启动/停止服务、重启服务、运行诊断、打开数据目录、打开日志目录、开机自启动（勾选写入 `HKCU\...\Run\PingWAF Desktop`）、关于 PingWAF、退出。
- 关闭窗口只是隐藏到托盘；选择「退出」才会结束托盘程序（后台服务继续运行）。
- 键盘：`Esc` 隐藏窗口到托盘，`Enter` 打开控制台。
- 单实例：重复启动只会提示已在托盘中运行。
- 状态每 2 秒自动刷新；启动/停止/重启/诊断在后台线程执行，命令完成前操作按钮禁用、界面与托盘保持响应；错误以中文对话框说明下一步。

---

## 5. 命令速查

### 5.1 服务与运行控制

```powershell
pingwaf service install --config "C:\ProgramData\PingWAF\config\pingwaf.toml"   # 安装/更新服务（需管理员）
pingwaf service uninstall --remove-firewall                                     # 停止并删除服务，同时清理防火墙规则
pingwaf service start | stop | restart [--config <path>] [--timeout 30]         # 服务优先，无服务时回退用户模式
pingwaf service status [--json]                                                # installed/mode/state/pid/admin_addr/healthy（查询服务失败时 installed=null、mode=unknown 并提供 service_error，不误报“未安装”；另含 user_mode_state=not_running|running|unreachable，不可达时 state=unreachable_user_mode 且 pid 为 run\user-mode.json 记录值）
pingwaf service host --name PingWAF --config <path> [--console]                 # 服务宿主（SCM 调用；--console 前台监督便于排障）
```

服务宿主行为：

- 以子进程运行 `pingwaf.exe all-in-one --config <config>`，注入 `PINGWAF_SERVICE_CHILD=1`；输出追加到 `logs\pingwaf-service.log`（启动前超过 10 MiB 会轮转为 `.1/.2/.3`）。
- 工作进程退出码 `86`（请求重启，如控制台「重启服务」或监听端口变更 apply）→ 300ms 后立即拉起。
- 异常退出 → 300ms 后重启，短时间内连续崩溃按 1s → 2s → 4s → 8s 退避；稳定运行 30 秒后重置。
- 停止服务 → 先结束子进程，再报告 `STOPPED`。
- 取消管理员运行或直接用 `--console` 时，`service host` 自动降级为前台监督模式（Ctrl+C 退出）。

### 5.2 诊断 `pingwaf doctor`

```powershell
pingwaf doctor            # 中文清单：[✓]/[!]/[✗] + 每项修复建议
pingwaf doctor --json     # { "ok": true/false, "checks": [ {id,title,status,detail,fix} ] }
```

检查项：`platform`（平台/版本/后端）、`config`（配置可解析）、`data_dir`（可写）、`database`（连接 + `SELECT 1`）、`control_plane`（`/healthz` 返回 ok/up）、`runtime`（服务或用户模式状态与 PID）、`ports`（控制台/gRPC 是否监听）、`tls`（HTTPS 握手）、`logs`（日志大小）、`firewall`（入站规则，仅提示）、`acl`（数据目录树 ACL 审计，仅警告：发现 `BUILTIN\Users` / `Everyone` / `Authenticated Users` / `Guests` 仍有访问权时输出完整的 `icacls` 修复命令）。存在 `fail` 时退出码为 1；`acl` 只产生警告，`doctor` **绝不修改**任何权限。

### 5.3 端口变更如何生效（Issue #8）

在控制台修改站点监听端口并点击「应用」时，PingWAF 会检测到监听集合变化并**自动重启工作进程**使其生效：

- Windows 服务模式：工作进程以退出码 86 退出，服务宿主立即启动新进程，新的监听集合从数据库重新编译并绑定；
- 用户模式：通过隐藏的 `__restart-helper` 等待旧进程退出后拉起新进程（日志写入 `logs\pingwaf-restart.log`）；
- 与 Linux 的差异：Linux 使用 `SO_REUSEPORT` + Unix 套接字做**零停机**监听交接；Windows 为**秒级重启生效**（期间连接会短暂中断）。控制台会短暂显示 applying，新进程就绪后变为 synced。

---

## 6. 目录、日志与备份

| 路径 | 内容 |
| --- | --- |
| `C:\Program Files\PingWAF\` | 程序文件（升级/卸载不影响数据） |
| `C:\ProgramData\PingWAF\config\pingwaf.toml` | 主配置（`[server]` / `[agent]` 表，首轮由 setup 生成） |
| `C:\ProgramData\PingWAF\config\install.json` | 安装元数据（版本、服务名、配置路径、管理员地址、安装时间；不含密钥） |
| `C:\ProgramData\PingWAF\logs\pingwaf-service.log` | 服务/宿主输出（含工作进程 stdout/stderr 与宿主重启记录） |
| `C:\ProgramData\PingWAF\logs\pingwaf-user.log` | 用户模式输出 |
| `C:\ProgramData\PingWAF\logs\pingwaf-restart.log` | 自动重启助手输出 |
| `C:\ProgramData\PingWAF\data\cache\` | 规则缓存 |
| `C:\ProgramData\PingWAF\run\` | `user-mode.json`、`desktop.instance`（运行时状态） |
| `C:\ProgramData\PingWAF\backups\` | 预留的备份目录 |

数据目录可用 `--data-dir` 或环境变量 `PINGWAF_DATA_DIR` 覆盖。

---

## 7. 安全与端口

- 默认仅监听 `127.0.0.1:9080`（控制台）与 `127.0.0.1:9090`（gRPC），不对局域网暴露。
- 控制台默认启用 TLS，首次启动生成自签证书；浏览器首次访问提示「您的连接不是私密连接」时点击「高级 → 继续访问」即可，或在「设置 → 控制面 HTTPS」上传正式证书。
- 需要局域网访问时，把 `--admin-addr` 改为 `0.0.0.0:9080` 并显式放行防火墙端口（推荐用 `pingwaf setup --firewall 9080`，规则仅允许 `pingwaf.exe`）：规则名为 `PingWAF Console (TCP <端口>)` / `PingWAF Data (TCP <端口>)`。
- 管理员密码初始随机生成且只在 setup 摘要中显示一次；`pingwaf.toml` 内的 JWT 密钥与密码请按密钥管理；不要把该文件提交进版本库。
- 卸载服务时如带 `--remove-firewall` 会清理上述防火墙规则；`install.ps1 -Uninstall -PurgeData -Force` 可彻底删除 `%ProgramData%\PingWAF`。

### 7.1 数据目录权限模型

- **只有 `pingwaf setup` 会收紧权限。** 它在写入任何密钥之前，对数据目录树（`data_dir` 本身、`config`、`logs`、`run`、`data`、`data\cache`、`backups`）执行：
  `icacls "<dir>" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F <当前用户>:(OI)(CI)F`
  每个受托人单独一个参数；`(OI)(CI)F` 让之后新建的文件/子目录继承同样权限。配置文件 `pingwaf.toml` 用文件形式 `:F`。
- **其他创建路径不收紧**：MSI 安装（`packaging/windows/pingwaf.wxs` 的 `CreateFolder`）以及 `pingwaf service start` / 用户模式 / 控制中心调用的 `ensure_dirs`（服务宿主以 LocalSystem 运行）都只创建目录，不改 ACL —— 在这些路径上收紧会把安装它的用户锁在自己的数据之外。因此**全新安装后、首次 `pingwaf setup` 之前**，以及**旧版本升级后只执行 `pingwaf service start`（未重跑 `setup`）**时，`logs\`、`run\user-mode.json` 等仍会继承 `%ProgramData%` 的 `BUILTIN\Users` 访问权。
- **`pingwaf doctor` 的 `acl` 项只读审计**（`icacls <path>` 解析，不做任何修改）：当数据目录树中任一目录/文件仍授予 `BUILTIN\Users`、`Everyone`、`Authenticated Users` 或 `Guests` 访问权时给出**警告**（不影响退出码），并打印可直接复制的修复命令；当 `icacls` 执行失败或遇到无法识别的本地化账户名时同样警告并提示人工确认；全部干净时显示“仅 SYSTEM、Administrators 与当前用户可访问”。
- **修复方式**（按需任选其一）：
  1. 以管理员身份重新运行 `pingwaf setup`（会重新收紧整个数据目录树；已存在的旧文件若保留了显式 ACE，可用下面的 `/T` 形式补一次）；
  2. 手工执行 `doctor` 打印的命令，对每个子目录重复；需要连同既有子文件一起处理时在命令末尾加 `/T`。
- **多用户**：收紧后只有 SYSTEM、Administrators 与运行 `setup` 的账号可访问数据目录树。其他本机标准用户需要共用同一实例时请使用 **Windows 服务模式**（服务以 LocalSystem 运行）；若各自以用户模式运行，请为每个用户指定独立的 `--data-dir`（或 `PINGWAF_DATA_DIR`）。
- 收紧只作用于 ACL：目录所有者、继承自父级的对象以及 `%ProgramData%` 本身的权限均不受影响，卸载与 `install.ps1 -PurgeData` 行为不变。

### 7.2 用户模式进程的身份与可达性

`run\user-mode.json` 只记录 PID，而 Windows 会很快复用 PID，因此所有停止/重启路径在动手前都会核对该进程的身份：

- **身份校验**：只有当记录的进程映像**完整路径**（大小写不敏感）与当前 `pingwaf.exe` 路径一致时，才视为本程序并允许终止；同名但位于其他目录的 `pingwaf.exe` 会被当作陈旧记录丢弃（不会被终止）。若升级或迁移了安装目录，请先手工结束旧的运行实例。
- **不可达（权限更高）**：当用户模式 PingWAF 以高于当前调用者的权限运行时，`pingwaf service status` 文本输出为「无法确定（用户模式进程 PID n 权限更高，无法查询；请以相同权限运行）」，不再显示「未运行」；`--json` 中 `user_mode_state` 为 `unreachable`、`state` 为 `unreachable_user_mode`。
- **`pingwaf doctor`** 对该情况给出**警告**（非失败）：「用户模式进程 PID n 存在但无法查询（权限不足），无法确认其状态」。
- **托盘控制中心**显示「无法确认用户模式进程（权限不足）」（橙色），停止按钮保持禁用；此时 `pingwaf service stop` 仍返回错误并保留 `run\user-mode.json`，**不会**结束该进程。请改用相同权限的终端操作，或手工结束该进程后重试。

---

## 8. 升级

1. MSI 升级：下载新版本 MSI 直接安装（MajorUpgrade 会先停止旧服务、替换文件并保留 `%ProgramData%\PingWAF` 数据与配置）。安装后服务为手动启动类型，请运行 `pingwaf setup --yes`（会保留已有密钥并更新服务为自动启动）或 `pingwaf service start`。
2. 便携版：停止服务/用户模式进程（`pingwaf service stop`）→ 替换 `pingwaf.exe` → `pingwaf service start`。
3. 升级后运行 `pingwaf doctor` 确认数据库迁移、控制台与监听端口正常。

---

## 9. 卸载与数据清理

- 「设置 → 应用 → 已安装的应用 → PingWAF → 卸载」：停止并删除服务、把工作进程结束、删除程序文件/快捷方式/开始菜单项、移除 PATH、清理 PingWAF 防火墙规则；**默认保留 `%ProgramData%\PingWAF`**（配置、日志、缓存、备份）。
- PowerShell 卸载：

```powershell
powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -Uninstall -Quiet
# 连同数据目录一起删除（必须 -Force）：
powershell -ExecutionPolicy Bypass -File scripts\install.ps1 -Uninstall -PurgeData -Force -Quiet
```

- `-PurgeData` 的安全护栏：数据目录本身或其**任意后代**为 junction/symlink（reparse point）时拒绝删除并以退出码 1 结束（提示只出现一次），以免 PowerShell 5.1 的 `Remove-Item -Recurse` 跟随链接删除目录外的内容；无法扫描目录树时同样拒绝。需要清理时请先手工移除这些链接。
- 手工清理：`pingwaf service uninstall --remove-firewall` 后，如确认不再需要数据，手工删除 `C:\ProgramData\PingWAF` 以及开机自启动项（控制中心菜单取消「开机自启动」或删除 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 下的 `PingWAF Desktop`）。

---

## 10. 常见问题

| 现象 | 原因与处理 |
| --- | --- |
| `setup` 提示数据库连接失败 | PostgreSQL 服务未启动/端口不可达/账号密码错误/目标库不存在且账号无 CREATEDB 权限。按提示修复后重跑 `pingwaf setup`；可用 `pg_isready -h 127.0.0.1` 检查。 |
| `setup` 或 `service install` 提示需要管理员权限 | 以管理员身份打开 PowerShell 重新运行；或改用 `pingwaf setup --no-service` 用户模式。 |
| 服务启动后马上停止 | 查看 `logs\pingwaf-service.log`：常见为端口被占用（9080/9090）或配置错误。修改监听端口或释放占用后 `pingwaf service start`。`pingwaf doctor` 会指出未监听的端口。 |
| 浏览器提示「不安全」/证书错误 | 自签证书属正常现象：选择「继续访问」；或上传受信任证书；访问地址需与证书 SAN（默认 `127.0.0.1`、`localhost`）一致。 |
| 健康检查 status=degraded database=down | 数据库不可达：检查 PostgreSQL 服务与连接串，运行 `pingwaf doctor` 查看 `database` 项。 |
| 控制台「应用」后短暂断开/显示 applying | Windows 下监听端口变更通过自动重启生效（Issue #8 修复），数秒内恢复为 synced；若长时间失败，查看日志与 `run` 状态后运行 `pingwaf doctor`。 |
| 控制中心打不开控制台 | 确认服务/用户模式正在运行（窗口状态点是否为绿色），再点击「运行诊断」。 |
| 托盘没有图标 | 检查是否被 Windows 折叠到隐藏图标区；重新运行「PingWAF 控制中心」会显示已在运行的提示。 |
| 如何卸载开机自启动 | 控制中心托盘右键菜单取消「开机自启动」，或删除注册表 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的 `PingWAF Desktop`。 |
| 想彻底重置 | 停止并卸载服务，删除 `C:\ProgramData\PingWAF`（含数据库连接串与密钥），重新运行 `pingwaf setup`。 |
