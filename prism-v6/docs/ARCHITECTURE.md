# PrismLive v6 — 全品类泛媒体直播中心（Rust-First 整体重构总方案）

> **产品定位**：从“偏游戏直播的 PureLive 3.x/5.x 聚合器”彻底重塑为 **多元化泛媒体直播与电视中心**——原生支持 **旅行/户外、音乐/演唱、舞蹈/舞台、游戏/电竞、知识/播客、电视/IPTV、慢直播/景观摄像头** 等全品类内容，架构面向未来无限扩展。  
> **技术定案（方案 A）**：**多 Crate Rust 核心工作空间（`prism-v6`）+ 极薄 Flutter UI 外壳（`flutter_rust_bridge` v2）+ 现代 Apple HIG 视觉体系（macOS Sequoia / iOS 18 / Apple TV+）**。  
> **代码瘦身目标**：从 `v5.6.6+5145`（`28482fc`）的 **597,577 行**（Dart 594,584 + Rust 2,993）收敛至 **3.7–5.6 万行高内聚代码（精简 91%–94%）**，核心业务 100% 下沉 Rust，并直接在云端沙盒维持 `cargo fmt` + `clippy -D warnings` + `cargo test` 全绿闭环。

---

## 1. 核心架构决策（ADR-001 ~ ADR-008）

| 编号 | 决策 | 依据与设计边界 |
| :--- | :--- | :--- |
| **ADR-001** | **新建洁净 `prism-v6` 工作空间，冻结 v5 为维护态** | 彻底剥离 v5 的 2,429 份历史文档、97.4 万行 JSON、3.x `version.json` 兼容与 `D-001` 旧基线；v6 仅保留 `ARCHITECTURE.md`、`DECISIONS.md`、`PLUGIN_SPEC.md` 3 份文档，提供 v5 关注列表 JSON 单向导入。 |
| **ADR-002** | **方案 A：多 Crate Rust 核心 + 轻量 Flutter 薄壳（`FRB` v2.13+）** | 唯一同时原生覆盖 Windows / Linux / macOS / Android / Android TV / iOS，且具备 4 路硬解多画面纹理合成 + 120fps 透明弹幕叠层 + TV 方向键焦点的跨端架构；删除 1,212 行手写 C FFI（`live_bridge`）。 |
| **ADR-003** | **多元化泛媒体领域模型 + 自动分类器与用户覆盖** | 在 `prism-core-types` 引入可扩展的 `ContentDomain`（旅行户外 / 音乐现场 / 舞蹈舞台 / 游戏电竞 / 知识播客 / 电视新闻 / 慢直播 / 自定义）、`AspectProfile`（`Auto` 列表封面预判→进房真分辨率锁定 / 16:9 / 9:16 / 超宽 / 纯音频）与 `ScenePreset`；`DomainClassifier` 自动归类，用户手动归入自定义 Space 优先级最高。 |
| **ADR-004** | **6 个 Tier-1 平台原生 Rust + 长尾平台 QuickJS-NG 签名插件** | Tier-1 核心平台编译进 `prism-core`；其余 28+ 平台及未来新垂类源全部通过 `rquickjs`（无 JIT，iOS W^X 合规）+ Ed25519 验签 + 声明式规则热更新接入，免发版扩展。 |
| **ADR-005** | **Phase 2 统一 `media_kit` (`libmpv`) + Rust 回环中继与容灾状态机** | 杜绝三套播放器同时维护的泥潭：全端先统一 `media_kit`（Dart 侧保留 `PlayerBackend` 抽象，仅当 iOS 实测续航不达标时按需替换 AVPlayer）；`prism-record` 负责 `127.0.0.1` 带 session token 回环中继、CDN 租约续期、6 秒无字节看门狗自动切备线（断线重连不断录）与零拷贝边看边录。 |
| **ADR-006** | **零 Panic 生产红线、DNS 钉扎 SSRF 与单线程 Actor 隔离** | 全工作空间 `unsafe_code = "deny"`、`clippy::unwrap_used / expect_used / panic = "deny"`（仅测试放行）；`prism-net` 内置 `SafeDnsResolver` 在 DNS 解析后校验防重绑定并放行 `198.18.0.0/15`；`rquickjs` 独占独立 OS 线程，SQLite (`rusqlite` + WAL) 独占单写者 Actor，全局 `OnceLock<Runtime>` 通过 `CancellationToken` 响应移动端前后台冻结。 |
| **ADR-007** | **OS 原生凭据库（`CredentialVault`）与可见 WebView 登录契约** | 敏感 Cookie/Token 由 `XChaCha20-Poly1305` 加密存本地 SQLite；32 字节主密钥交给宿主系统保险箱（Windows DPAPI / macOS & iOS Keychain / Android Keystore / Linux Secret Service）；支持 **Android WebView / Windows WebView2 可见登录**（数据驱动 `AuthLoginSpec`）与限定域名的 Netscape `cookies.txt` 导入，遇 `NeedsLogin` 自动标 `expired` 并引导重新登录；WebDAV 备份默认排除账号凭据。 |
| **ADR-008** | **内容分级与可选私密模式开关（默认关闭，支持个人自建/私有测试源）** | `RoomSnapshot` 与 `SpaceCollection` 原生携带 `ContentRating` 和 `requires_nsfw_opt_in`；设置页提供可选**私密模式**开关（默认关闭）、封面高斯模糊开关及 **电视模式安全锁（`tv_safe_lock`，默认开启，保护客厅全家观影）**。公开核心仓库**绝不内置**私密源宣传，用户可自行通过外部私有插件或自定义源测试使用。 |

---

## 2. 多元化内容体验与场景自适应设计

| 内容形态 | 画面与容器适配 | 音频与后台策略 | 弹幕与互动默认预设 | 专属增强能力 |
| :--- | :--- | :--- | :--- | :--- |
| **旅行 / 户外 / 慢直播** | `AspectProfile::Auto` 无缝适配 **9:16 竖屏全画幅** 与 **16:9 横屏** | 环境音均衡；锁屏可一键切“随身听”纯音频流 | 低密度、克制透明弹幕，避免遮挡风景 | 位置/城市/天气扩展元标签（`MetadataMap`）与风景慢直播轮播 |
| **音乐 / 演唱 / 演唱会** | 居中舞台海报感 + 暗色沉浸背景（可选动态模糊封面氛围光） | **Hi-Fi 高码率音频优先**、无缝后台播放 + 系统锁屏媒体控制 | 默认**隐藏飞行弹幕**，仅在侧栏/抽屉显示纯净聊天 | 一键“纯听模式”（Rust 中继丢弃视频轨省电省流量）、歌单记录 |
| **舞蹈 / 舞台 / 演艺** | 9:16 / 16:9 高帧率 60fps 优先，手势缩放与比例锁定 | 音画同步优先，支持蓝牙延迟微调 | 精简模式，屏蔽礼物横幅/进房特效/贵族刷屏 | 瞬时回溯录屏切片（单路内存上限 ≤32MB，多画面自动关闭防 OOM） |
| **游戏 / 电竞 / 赛事** | 低延迟 HTTP-FLV / LL-HLS 优先、支持 **4 路多画面** 同屏观赛 | 多画面独立静音与单路焦点音量切换 | 120fps 高吞吐弹幕 + SimHash 刷屏去重合并（`×N`） | 赛事多视角快切、桌面快捷键（`F` 全屏、`M` 静音、`1-4` 切音轨） |
| **知识 / 访谈 / 播客** | 轻量化画中画 / 小窗常驻，支持后台悬浮伴随 | 人声清晰度优先、回放倍速 | 默认仅显示问答/精选留言 | 定时休眠关闭、精彩时刻时间戳书签 |
| **电视 / IPTV / 新闻** | 16:9 传统广播流 + 零黑屏切台预加载 | 频道音量标准化 | 默认关闭弹幕 | EPG 节目单时间轴、数字键/方向键瞬切频道、自定义源分组 |

---

## 3. 现代 Apple HIG 页面架构与统一交互状态机

### 3.1 极简 4 入口信息架构
1. **正在播（Live Now）**：顶栏切换自定义 **Spaces 空间**（「全部」「旅行户外」「音乐与舞台」「游戏电竞」「电视频道」及用户私有空间），跨平台混编主播、IPTV 频道与兴趣标签；标记 `requires_nsfw_opt_in` 的空间仅在开启设置中的私密模式选项后可见。
2. **发现（Explore）**：编辑感 Hero 推荐位 + **16:9 横卡 / 9:16 竖卡自适应货架** + 全局统一搜索（主播、房间号、分享口令、IPTV 频道、语种与标签）。
3. **电视与多画面（Channels & Multi-View）**：IPTV 频道表 + EPG 节目单 + 1×2 / 2×2 / 1+3 自由编排工作台（Android 按 `MediaCodecInfo.getMaxSupportedInstances()` 自动降级非焦点格码流）。
4. **媒体库（Library）**：关注管理、本地录制库（磁盘满 `ENOSPC` 熔断 + Android SAF 分区存储移交）、观看历史、账号凭据状态、内容分级（含可选私密模式 / 封面模糊 / 电视安全锁）、插件与加密 WebDAV 同步。

### 3.2 统一交互状态机（全端一致）

| 交互动作 | 统一契约 |
| :--- | :--- |
| **单击画面** | **仅切换控制层显隐**，绝不误触飞行弹幕；暂停时控制层常驻。 |
| **双击画面** | 播放 / 暂停（桌面与移动端统一）。 |
| **长按画面 / 弹幕** | 控制层隐藏时长按 = 临时纯净无弹幕/倍速预览；控制层显示时点中弹幕 = 贴边操作菜单（复制/屏蔽词/屏蔽用户），不压画面中心。 |
| **竖屏 ↔ 横屏自适应** | `AspectProfile` 锁定真实分辨率后：9:16 竖屏全屏保持竖屏全画幅，16:9 横屏按传感器自由旋转。 |
| **单一小窗 + 纯听模式** | 应用内小窗与系统 PiP 共享同一底层播放器实例（零二次缓冲）；一键切换“纯听模式”切后台音频会话。 |
| **桌面键鼠与 TV 遥控** | `Space` 暂停、`F`/`F11` 全屏、`M` 静音、`D` 弹幕、`I` 沉浸、`Esc`/鼠标侧键统一返回且首页不误退；TV 端统一焦点记忆与内描边。 |

---

## 4. Rust 多 Crate 工作空间与云端协作闭环

```text
prism-v6/                       # 标准 Git 仓库，原子提交 + git format-patch 交付
├── Cargo.toml                  # 根工作空间配置与零 panic 全局 lint
├── clippy.toml                 # 生产代码严禁 unwrap/expect/panic，仅单元测试放行
├── rust-toolchain.toml         # 固定 Rust 1.100.1
├── xtask/                      # 统一门禁 `cargo run -p xtask -- check`
├── crates/
│   ├── prism-core-types/       # ContentDomain, AspectProfile, ContentRating/FilterPolicy, CredentialVault
│   ├── prism-net/              # tls_client + DNS 钉扎 SafeDnsResolver SSRF 防护（放行 198.18.0.0/15）
│   ├── prism-core/             # LiveSite Trait + DomainClassifier + Tier-1 核心平台
│   ├── prism-danmaku/          # SimHash 去重 + 优先级有界环形缓冲 + 16-33ms 批推
│   ├── prism-record/           # 带 token 回环中继 + Failover 状态机 + FLV/HLS/fMP4 零拷贝录制
│   ├── prism-plugin/           # rquickjs 独立 OS 线程沙盒 + Ed25519 验签 + 声明式规则引擎
│   ├── prism-store/            # rusqlite(WAL/SQLCipher) + Spaces + Argon2id/XChaCha20 WebDAV 同步
│   ├── prism-iptv/             # 流式 M3U / XMLTV 解析与 EPG 索引
│   ├── prism-ffi/              # flutter_rust_bridge v2 边界 + Android 16KB build.rs + Tokio 生命周期
│   └── prism-cli/              # 无头验证与基准 CLI
└── docs/ARCHITECTURE.md
```

---

## 5. 分阶段路线图（Phase 0 → Phase 4）

| 阶段 | 核心交付 | 硬验收门禁 |
| :--- | :--- | :--- |
| **Phase 0（已在云端落地全绿）** | 11-crate 骨架、多元化本体 + 私密模式分级策略 + `DomainClassifier` + `SafeDnsResolver` + 旧仓 2,993 行 Rust 核心迁移 + Git 仓库初始化 | `cargo run -p xtask -- check` 全绿（0 warning、生产零 panic、全部单测通过） |
| **Phase 1（无头内核）** | `prism-store`（SQLite WAL + Spaces + v5 关注导入 + `CredentialVault`）+ 首批 Tier-1 平台解析/弹幕/录制 + `relay` Token 鉴权与 Failover 状态机 | `prism-cli` 实测解析/弹幕/60s 录制全通；畸形包零 panic |
| **Phase 2（Apple HIG 薄壳内测）** | `apps/prism-ui`（统一 `media_kit` + 极简 4 入口 + 横竖自适应卡片 + 统一交互状态机 + 4 路多画面 + 私密模式设置项） | 四端可运行内测包；16KB `zipalign` 通过；120fps 弹幕无掉帧 |
| **Phase 3（多元化插件生态 & IPTV）** | `prism-plugin`（QuickJS-NG + Ed25519）+ `prism-iptv` + 外部长尾/垂类/私有测试源插件规范 | 篡改签名必拒、死循环必中断；多垂类源免发版热加载 |
| **Phase 4（补齐与归档 v5）** | `prism-media`（VOD/投屏 feature-gated）、Ed25519 更新清单、正式归档 v5 | 4 大 OS 发布矩阵全绿；Android 15/16 16KB 实测通过 |
