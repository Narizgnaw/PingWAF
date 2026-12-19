# SSL/TLS 证书

PingWAF 的证书分为两类管理入口：

- **全局 SSL/TLS 页**（左侧导航 `SSL/TLS`）：跨站点查看与管理所有证书、ACME 申请记录；
- **站点 → SSL/TLS 标签**：为某个站点选择证书与 TLS 策略（HSTS、强制 HTTPS、最低版本、后量子策略等）。

## 1. 全局 SSL/TLS 页面

![SSL/TLS 证书](images/10-ssl.png)

- 顶部统计卡片：`Total certificates`、`Active`、`Expiring in 30 days`、`Failed or expired`。
- 提示条：本页管理跨站点证书；站点使用哪个证书、TLS 策略在站点自己的 `SSL/TLS` 标签设置。
- 标签：`Certificates`（全部证书）与 `Application log`（ACME 申请/续期日志）。
- 证书表格列：`DOMAIN`、`SITE`、`TYPE`、`ISSUER`、`STATUS`、`EXPIRES`；
  支持按站点与状态过滤（`All sites` / `All statuses`）。
- 右上角 `+ Apply or upload`：申请免费证书（ACME，Let's Encrypt）或上传已有证书。
- 空状态提示：新站点初始使用自签证书，浏览器会告警；申请免费证书或上传证书即可消除告警。

## 2. 证书来源

| 类型 | 说明 |
| --- | --- |
| 自签（Self-signed） | 实例首次启动自动生成，控制面与站点 HTTPS 默认使用；浏览器需手动信任 |
| ACME 自动签发 | 通过 HTTP-01 或 DNS-01 向 ACME CA（如 Let's Encrypt）申请并自动续期；DNS-01 支持多家 DNS 服务商 |
| 上传证书 | 上传证书链与私钥 |
| mTLS 客户端证书 | 在控制台创建 CA、签发/吊销客户端证书，边缘立即生效（吊销或非本站点签发的证书会被拒绝） |

ACME 边界要求：域名需能解析到边缘监听地址，HTTP-01 需要 80 端口可达；
申请失败的原因可在 `Application log` 与站点状态中查看。

## 3. 站点级 TLS 策略（站点 → SSL/TLS 标签）

- **证书选择**：为站点的 HTTPS 监听选择证书；多张证书按 SNI 匹配（证书需覆盖对应 CN/SAN），
  多个虚拟站点可各自绑定证书（E2E 用例 T15 覆盖按 SNI 选择）。
- **强制 HTTPS / HSTS**：可将 HTTP 请求重定向到 HTTPS，并下发 HSTS（默认 `max-age` 180 天）。
- **最低 TLS 版本与密码套件**。
- **后量子密钥交换策略**（`prefer` / `require` / `off`）：TLS 1.3 优先使用混合组 `X25519MLKEM768`，
  在支持的 OpenSSL 3.5+ / rustls + aws-lc-rs 后端上生效，不满足时回退 X25519 / P-256。
- **mTLS**：要求客户端证书并校验证书链与吊销状态。
- **回源 TLS 校验**：站点/全局设置中默认接受源站任意证书（便于自签与内网 PKI），可在 Settings → Origin
  或上游池上显式开启严格校验。

## 4. 控制面 HTTPS

控制台自身的 HTTPS 证书在 **Settings → Control plane HTTPS** 管理：可下载当前自签证书、
上传受信任证书，Source 显示当前来源（如 `Self-signed (generated)`）。
若使用自签证书，访问控制台时浏览器会提示不受信任，属预期行为。

## 5. 验证与常见问题

- 站点 HTTPS 监听仍为自签时，站点页顶部会显示提示横幅（见截图 04）。
- 使用 `curl -k` 可忽略证书校验做连通性验证；正式环境请用 `curl --cacert` 或信任链验证。
- 证书过期前 30 天会计入 `Expiring in 30 days`，请确认 ACME 自动续期正常或及时更换证书。
- 多证书场景下若浏览器提示证书与域名不符，请检查对应虚拟站点绑定的证书是否覆盖 SNI 主机名。
