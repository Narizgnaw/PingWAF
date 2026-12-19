# 安装与启动

本页说明 PingWAF 的三种安装方式、运行模式、端口、首次登录与初始化要点。
所有命令与默认值均与仓库 `docs/quick-start.md` / `docs/deployment.md` 保持一致。

## 1. 运行模式

单一二进制 `pingwaf` 支持三种模式（也可用 `PINGWAF_MODE` 指定）：

| 模式 | 进程内包含 | 典型场景 |
| --- | --- | --- |
| `all-in-one` | 控制面 + 数据面 | 单机、评估、小规模部署 |
| `server` | 仅控制面（REST API、控制台、gRPC、PostgreSQL） | 中心管理节点 |
| `agent` | 仅数据面（代理流量、从控制面拉取规则） | 分布式边缘节点 |

## 2. 端口

| 端口 | 用途 | 何时监听 |
| --- | --- | --- |
| `9080` | REST API + 内嵌控制台（HTTPS，自签证书）；`GET /healthz` 在 HTTP/HTTPS 均应答 | 始终（`server` / `all-in-one`） |
| `9090` | gRPC 控制面（Agent 连接） | 始终（`server` / `all-in-one`） |
| `80` / `443` | 被代理站点流量 | **创建至少一个站点后才监听** |
| `5432` | PostgreSQL | 外部数据库，仅内网可达 |

> 本文截图中的实例使用独立端口：控制台 `https://127.0.0.1:19180`、演示站点 `127.0.0.1:18380`，
> 以便与宿主机既有实例隔离（见 `04-构建产物/日志/20261219-wiki-screenshots-wsl.log`）。

## 3. 安装方式

### 方式 A：Docker Compose（推荐）

仓库根目录提供 `docker-compose.yml`（`pingwaf` all-in-one + `postgres:16-alpine`）。

```bash
git clone https://github.com/shuaiZend/PingWAF.git
cd PingWAF
cat > .env <<EOF
POSTGRES_PASSWORD=$(openssl rand -hex 16)
JWT_SECRET=$(openssl rand -hex 32)
PINGWAF_SECRET_KEY=$(openssl rand -hex 32)
ADMIN_EMAIL=admin@pingwaf.local
ADMIN_PASSWORD=$(openssl rand -hex 16)
ALLOW_REGISTRATION=false
EOF
chmod 600 .env
docker compose up -d
curl -sf http://localhost:9080/healthz
```

- 官方安装脚本：`curl -fsSL https://raw.githubusercontent.com/shuaiZend/PingWAF/main/deploy/compose/install.sh | bash`，会生成随机管理员密码（仅打印一次）并写入 `.env`（0600）。
- 生产环境请固定镜像标签（`PINGWAF_TAG=<版本>`），不要长期跟踪可变标签。
- `.env` 含数据库口令、`PINGWAF_SECRET_KEY`、JWT 密钥、管理员口令，必须妥善保管且不要提交到版本库。

### 方式 B：从源码构建

前置要求：Rust ≥ 1.96、Node.js ≥ 26.12.1（`web/.npmrc` 开启 `engine-strict`）、
`protoc`（必需，缺失时构建脚本只打印警告，后续在 `pingwaf-proto` 处报错）、`cmake`、
`clang`/`libclang`、`pkg-config`、OpenSSL 头文件、`nasm`、PostgreSQL ≥ 14。

```bash
# 1) 先构建前端（rust-embed 在编译期把 web/dist 嵌入二进制）
cd web && npm ci && npm run build && cd ..

# 2) 构建二进制（OpenSSL TLS 后端）
cargo build --release --bin pingwaf --features full
# 或使用 rustls 后端
cargo build --release --bin pingwaf --no-default-features --features tls-rustls,full

# 3) 准备数据库（角色需能建表）
sudo -u postgres createuser pingwaf
sudo -u postgres createdb -O pingwaf pingwaf
sudo -u postgres psql -c "ALTER USER pingwaf PASSWORD 'pingwaf';"

# 4) 启动 all-in-one
./target/release/pingwaf all-in-one \
  --db-url "postgres://pingwaf:pingwaf@localhost:5432/pingwaf" \
  --admin-addr 127.0.0.1:9080 \
  --admin-email admin@pingwaf.local
```

启动时自动执行 SeaORM 迁移建表；首次启动会生成管理员账号。

### 方式 C：二进制 + systemd（生产 Linux）

使用 Release 资产中的 Linux 二进制或自编译产物：

```bash
sudo install -m 0755 pingwaf /usr/local/bin/pingwaf
pingwaf --version
```

建议用 systemd 单元托管并注入环境变量（`PINGWAF_DB_URL`、`PINGWAF_ADMIN_ADDR`、
`PINGWAF_ADMIN_PASSWORD`、`PINGWAF_SECRET_KEY`、`PINGWAF_JWT_SECRET` 等），
详细变量表见 `docs/deployment.md` 的配置速查表。

## 4. 首次启动与管理员账号

- 控制面（`all-in-one` / `server`）在空库首次启动时创建管理员（`ADMIN_EMAIL`，默认 `admin@pingwaf.local`）。
- 管理员口令来自 `ADMIN_PASSWORD` / `PINGWAF_ADMIN_PASSWORD`（或 `--admin-password`）；两者都为空时：
  - Docker Compose 与官方安装器**没有默认口令**（为空会导致首次启动失败或由安装器生成随机口令）；
  - 仅裸二进制在未设置 `PINGWAF_ADMIN_PASSWORD` 时会回退到文档中约定的初始口令，**生产环境必须显式设置**。
- 新库首次登录后，在修改口令前所有写操作都会返回 `403 {"code":"password_change_required"}`。
  通过控制台「Profile → Change Password」或 API `PUT /api/v1/auth/password` 修改后重新登录。
- 请单独备份 `PINGWAF_SECRET_KEY`（用于加密通知渠道/AI/备份凭据等，丢失后这些字段不可恢复明文语义）。

## 5. 首次登录

打开控制台（默认 `https://<host>:9080/`，自签证书需在浏览器确认继续）：

![登录页](images/01-login.png)

- 左侧为品牌区与能力简介；右侧为登录表单：邮箱、密码、「Sign in」。
- 支持 **Passkey 登录**（`Sign in with a passkey`，可在注册/绑定后在 Settings 中开关）。
- 页面底部可切换语言（English / 中文 / 日本語），也可进入 Website / GitHub。
- 登录后进入 Dashboard（见 [控制台导览](02-console-guide.md)）。

> REST API 基址为 `https://<host>:9080/api/v1`；用 `http://` 访问会收到 `308` 重定向到 `https://`。

## 6. 自签证书与 HTTPS 控制面

首次启动控制台使用自签证书。可将访问主机名写入 `PINGWAF_TLS_SANS`（`tls_sans`），
或在 **Settings → Control plane HTTPS** 下载当前证书、上传受信任证书。

## 7. 验证清单

```bash
pingwaf --version                              # 例：pingwaf 0.33.39 (...)
curl -sk https://127.0.0.1:9080/healthz        # {"status":"ok","database":"up"}
```

- 看到 `database":"up"` 说明数据库连接与迁移正常。
- 浏览器访问控制台并完成首次登录、修改初始口令后，即可继续 [站点管理](03-sites.md)。
