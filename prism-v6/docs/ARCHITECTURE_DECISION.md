# PrismLive v6 架构选型决策记录

状态：已采纳（2026-12-24）

## 1. 跨平台前端壳与绑定层：Flutter + `flutter_rust_bridge` v2 + `media_kit`

决定继续采用 **Flutter + `flutter_rust_bridge` v2 + `media_kit`**，不切换为 Tauri v2 + React 19 + WebView。

### 核心理由
- **多路 120Hz 原生视频与弹幕**：应用核心场景是直播聚合与多画面同屏（Windows `d3d11va` / RTX VSR、Android `mediacodec`、后台纯音频、120Hz 弹幕层）。Flutter + 已集成的 `third_party/media_kit` 直接渲染原生 GPU 纹理；相比之下，WebView 内嵌多路视频解复用/合成会带来更高的内存开销、掉帧风险和移动端适配复杂度。
- **跨平台工程资产复用**：`prism-v6/app/` 已就绪 Windows 与 Android 工程（独立包名 `com.mystyle.purelive.v4dev`）、`decoder_policy.dart` 与 `media_kit_video_engine.dart`。
- **保持 Rust 核心壳无关**：`prism-ffi` 的 `AppError`、`MutationAck`、`CursorPage<T>`、`AppEvent` 与 `cancel_request` 全部是纯 Rust/JSON 契约，未来如确需单独维护桌面实验壳，可薄包一层 IPC，无需改动任何核心 crate。

### Material 3 Expressive 弹性物理参数映射
与目标手感和打断式交互保持一致，Flutter 端动效系统直接复用以下 3 组弹簧参数（`SpringDescription(mass, stiffness, damping)`）：

| 预设 | `mass` | `stiffness` | `damping` | 用途 |
| --- | ---: | ---: | ---: | --- |
| `spatialFast` | `1` | `800` | `35` | 小尺寸位移动效、胶囊/标签切换、按压回弹 |
| `spatialDefault` | `1` | `500` | `32` | 卡片展开/收起、圆角与布局渐变（可随时打断） |
| `effectsFast` | `1` | `1200` | `60` | 透明度、颜色、内容浮现（无回弹、干脆利落） |

## 2. 本地数据库加密：明文 SQLite + `credentials` 表 XChaCha20-Poly1305

决定保持 **SQLite（WAL）+ `EncryptedSqliteVault`（仅凭证表认证加密）**，暂不引入整库 SQLCipher。

### 核心理由
- **构建可复现性与零额外 C/OpenSSL 依赖**：`bundled-sqlcipher` 在 Windows MSVC 与 Android NDK 双端需要维护额外的 OpenSSL/SQLCipher 构建链，增加包体与编译故障面。
- **安全边界清晰**：所有真正敏感的会话 Cookie/令牌均已通过 OS 密钥库主密钥（Android Keystore / Windows DPAPI）进行随机 24 字节 nonce + AAD 账户绑定的 XChaCha20-Poly1305 加密落盘；插件运行时注入 Cookie 额外要求 HTTPS、`allowed_hosts` 与 `auth_spec.cookie_domains` 三重校验。
- **性能与数据安全**：关注列表/历史/空间查询配合连接池与 `LruFollowSummaryCache` 维持亚毫秒级读取，避免整库密钥异常导致普通偏好和订阅列表不可恢复；私密模式内容始终受 `ContentFilterPolicy` 与电视安全锁保护。

## 3. 乐观更新与“零等待”交互契约

- 写操作全部走 `async fn` + `spawn_blocking`，返回轻量幂等的 `MutationAck`。
- 列表查询使用精简 DTO（`FollowSummary`）+ 游标分页（`CursorPage<T>`）+ 内存 LRU/TTL 缓存，与详情查询（`FollowRecord`）严格分离。
- 所有在线请求与批处理绑定 `request_id`，新请求自动取消同 ID 旧飞行请求，主动取消返回 `AppError::Cancelled` 以便 UI 无感忽略。
- 后台任务进度、中继切线/错误、录制状态、保活掉线与登录态过期统一经 `AppEvent` 广播流推送至前端。
