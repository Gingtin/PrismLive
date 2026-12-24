# PrismLive v6 — 外部插件与沙盒规范（PLUGIN_SPEC）

> 本文档定义 PrismLive v6 本地与社区扩展插件的打包格式、完整性校验、Ed25519 签名、`auth_spec` 可见登录声明及 QuickJS-NG 沙盒运行约束。  
> 核心仓库默认**仅内置公开平台适配器**；需要自定义源、垂类源或**私密模式**测试源时，用户可自行编写或导入符合本规范的本地插件包。

---

## 1. 插件包结构

每个插件由两个 UTF-8 文件组成：

- `manifest.json`：元信息、内容分级、域名白名单、可选 `auth_spec` 登录声明、脚本 SHA-256 与 Ed25519 签名。
- `<entry>.js`：运行在 QuickJS-NG 无 JIT 沙盒中的脚本，导出 `globalThis.getRoomInfo` 与 `globalThis.getPlayResolution`。

---

## 2. `manifest.json` 字段规范

| 字段 | 必填 | 类型 | 说明 |
| :--- | :--- | :--- | :--- |
| `id` | 是 | `string` | 唯一标识（如 `local.example.demo`），同时用作凭据保险箱 `platform_id` 命名空间。 |
| `name` | 是 | `string` | 展示名称。 |
| `version` | 是 | `string` | 语义化版本号（如 `1.0.0`）。 |
| `author` | 是 | `string` | 作者或维护者标识。 |
| `domains` | 是 | `ContentDomain[]` | 内容分类数组（如 `travel_outdoor`、`music_performance`、`talk_podcast`、`custom`）。 |
| `content_rating` | 否 | `string` | `"general"`（默认）、`"mature"` 或私密模式分级；默认策略拦截非公开分级，且受 `tv_safe_lock` 电视安全锁约束。 |
| `allowed_hosts` | 否 | `string[]` | 脚本与 `auth_spec` 唯一允许访问的域名白名单（精确匹配或子域名后缀匹配，同时叠加强制 SSRF 防护）。 |
| `auth_spec` | 否 | `AuthLoginSpec \| null` | 可选的可见 WebView 登录声明，见第 4 节。 |
| `script_sha256_hex` | 是 | `string` | 脚本文件原始字节的小写十六进制 SHA-256 摘要。 |
| `signature_hex` | 否 | `string` | Ed25519 签名（64 字节十六进制）。为空时仅当用户显式开启本地未签名开发模式（`--allow-unsigned`）才允许加载。 |

---

## 3. 完整性与 Ed25519 签名格式

校验顺序为：**内容策略与 `tv_safe_lock` 检查 → `auth_spec` 安全校验 → SHA-256 校验 → Ed25519 严格验签**。

签名原文为 UTF-8 字节串（`allowed_hosts` 按字典序升序排列，逗号连接）：

```text
prism-plugin-v1|id=<id>|ver=<version>|rating=<rating>|hosts=<sorted_hosts>|sha256=<lowercase_sha256>
```

当 `manifest.json` 声明了 `auth_spec` 时，签名原文末尾**必须**追加（`cookie_domains` 转小写后去点按字典序升序排列）：

```text
|auth_url=<login_url>|auth_domains=<sorted_cookie_domains>
```

任何对脚本、白名单、分级或登录域名的篡改都会导致签名验证失败。

---

## 4. `auth_spec` 可见登录声明与凭据安全

部分站点要求用户使用本人已完成地区/账号验证的会话访问。插件可通过 `auth_spec` 声明可见登录页，由宿主拉起 **Android WebView / Windows WebView2** 完成交互登录（**绝不绕过验证码、年龄/地区核验或平台访问控制**）：

| 字段 | 说明 |
| :--- | :--- |
| `platform_id` | 若非空，必须与 `manifest.id` 一致（忽略大小写）。 |
| `login_url` | 必须为 `https://`，不得包含账号密码，且主机名必须命中 `allowed_hosts`。 |
| `cookie_domains` | 非空域名数组；每项必须为合法域名且命中 `allowed_hosts`。 |
| `required_cookie_names` | 登录完成判定所需 Cookie 名称（不得含 `;`、`=`、空白或换行）。 |
| `success_url_hints` | 可选的登录成功跳转路径提示。 |
| `user_agent` | 宿主 WebView 使用的 UA。 |
| `private_mode_required` | 若为 `true`，仅在用户主动开启**私密模式**后展示登录入口。 |

- 登录捕获的 Cookie 经 `sanitize_cookie_header` 清洗后写入 `EncryptedSqliteVault`（`XChaCha20-Poly1305` 加密，32 字节主密钥由宿主 OS Keystore / DPAPI 提供）。
- **沙盒隔离原则**：QuickJS-NG 脚本本身不会直接读取保险箱中的明文 Cookie 列表，防止跨站泄露；未来宿主按域名注入策略仅向 `auth_spec.cookie_domains` 匹配且为 `https://` 的请求附带对应凭据。
- 明文 Cookie、账号密码与私钥**严禁**写入插件包、Git 仓库或命令行参数。

---

## 5. QuickJS-NG 沙盒限制与 JS API

插件运行在独立 OS 线程 Actor 中，每次调用都会创建全新的 QuickJS-NG `Runtime` 与 `Context`（无 JIT，兼容 iOS W^X 策略，无跨插件全局状态泄漏）。

默认安全上限（`JsPluginLimits`）：

- 最大内存：`16 MiB`
- 最大调用栈：`1 MiB`
- 单次执行超时中断：`3 s`
- 单次调用最大 HTTP 请求数：`16`
- 网络策略：同时受 `allowed_hosts` 与 `OutboundPolicy::StrictSsrf` 约束（拦截内网、回环、元数据地址与 DNS 重绑定）。

### 宿主桥接 API

- `prism.fetchText(url, opts?)` → `{ ok, status, body, error }`
  - `opts`: `{ method?: "GET" | "POST" | ..., headers?: Record<string, string>, body?: string }`
- `prism.fetchJson(url, opts?)` → 解析后的 JSON 对象

### 插件必须实现的入口

1. `globalThis.getRoomInfo(roomId)` 返回对象：
   - `{ title, creator_name, cover_url?, is_live, language?, content_rating?, tags? }`
2. `globalThis.getPlayResolution(roomId)` 返回对象：
   - `{ applied_quality_id, qualities: [{ id, label, sort_order, codec? }], lines: [{ line_id, url, format: "hls" | "flv", headers?, codec?, expires_at_ms? }] }`

---

## 6. 最小通用示例（`example.com`）

### `manifest.json`

```json
{
  "id": "local.example.demo",
  "name": "Example Live Demo",
  "version": "1.0.0",
  "author": "LocalDev",
  "domains": [{ "kind": "talk_podcast" }],
  "content_rating": "general",
  "allowed_hosts": ["example.com", "stream.example.com"],
  "auth_spec": {
    "platform_id": "local.example.demo",
    "login_url": "https://example.com/login",
    "cookie_domains": ["example.com"],
    "required_cookie_names": ["session_id"],
    "success_url_hints": ["/account"],
    "user_agent": "Mozilla/5.0",
    "private_mode_required": false
  },
  "script_sha256_hex": "<替换为 demo.js 的小写 SHA-256>",
  "signature_hex": ""
}
```

### `demo.js`

```javascript
globalThis.getRoomInfo = function (roomId) {
  const data = prism.fetchJson("https://example.com/api/rooms/" + encodeURIComponent(roomId));
  return {
    title: data.title || "",
    creator_name: data.host || roomId,
    cover_url: data.cover || "",
    is_live: Boolean(data.live),
    language: "zh-CN",
    content_rating: "general",
    tags: ["demo"]
  };
};

globalThis.getPlayResolution = function (roomId) {
  const data = prism.fetchJson("https://example.com/api/rooms/" + encodeURIComponent(roomId) + "/play");
  return {
    applied_quality_id: "src",
    qualities: [{ id: "src", label: "原画", sort_order: 100 }],
    lines: [
      {
        line_id: "primary",
        url: data.hlsUrl,
        format: "hls",
        headers: { Referer: "https://example.com/" }
      }
    ]
  };
};
```

---

## 7. 本地 CLI 验证命令

```text
# 校验 manifest.json、auth_spec、SHA-256（本地未签名开发需显式传 --allow-unsigned）
prism-cli plugin verify ./manifest.json ./demo.js --allow-unsigned

# 在启用了 Ed25519 公钥的严格模式下校验
prism-cli plugin verify ./manifest.json ./demo.js --pubkey <64-hex-pubkey>

# 校验并在 QuickJS-NG 沙盒中运行 getRoomInfo / getPlayResolution（默认强制 StrictSsrf）
prism-cli plugin test ./manifest.json ./demo.js demo_room_1 --allow-unsigned

# 测试标记为私密模式的本地插件（电视模式加 --tv 默认会被安全锁拦截）
prism-cli plugin verify ./manifest.json ./demo.js --allow-unsigned --private
```
