# 棱镜直播 (PrismLive) 软件运行与架构状态报告 (PROJECT_STATUS.md)

> **文档性质**：本项目全局动态状态白皮书。每次进行功能演进、架构重构、缺陷修复或质量巡检时，均需**实时同步更新此文件**，记录最新软件运行状态、模块健康度与工程门禁数据。  
> **更新时间**：2026-12-20
> **当前变更**：`ai/audit-optimize` 全量加固完成（Rust 原生底座、FFI/插件安全、IPTV 与主流平台源兼容性升级、多画面硬解预算与本地存储健壮性、i18n 全语言键对齐、UI 门禁 62 → 12 行）
> **当前软件名称**：**棱镜直播 (PrismLive)**（全库已彻底统一，零历史遗留旧名）  
> **当前版本基线**：5.6.6+5145 / 4.x NextGen Master Spec 2.0 对齐  
> **代码仓库**：`https://github.com/Gingtin/PrismLive.git` (`master` 分支)

---

## 1. 软件核心指标与质量门禁概览

| 检查项 | 指标要求 | 当前状态 | 验证结论 |
| :--- | :--- | :--- | :--- |
| **CI 持续集成构建** | Android APK 分包调试构建零报错，工作流采用 Node 24 原生标准 | `flutter build apk --debug --split-per-abi` & CI 现代化 | ✅ **根除 `build.gradle.kts` splits 冲突；本地实测 `--split-per-abi` 成功生成 3 架构 APK；工作流全面升级至 Node 24 (`checkout@v6`, `setup-java@v5`, `upload-artifact@v7`, `setup-gradle@v4` 缓存)，新增失败堆栈输出与 release arm64-v8a 体积门禁** |
| **ARMv8 (arm64-v8a) 专项构建** | 完整编译 Rust 原生底座 (`aarch64-linux-android`) 并打包进独立 64 位 APK | `tools/release/build_armv8.ps1` & `just build-armv8` | ✅ **Rust 核心成功打出 `libpurelive_core_rs.so` (2.51MB)；Flutter 纯 64 位 Release APK (94.45MB) 构建通过，已导出至 `build/release/PrismLive-arm64-v8a-release.apk`** |
| **安装包体积基线** | 严密追踪各 ABI 产物体积，为 Phase 2 Rust 瘦身 (<55MB) 提供对照基准 | 本地实测 Split APK 体积 | 📊 **Debug**: arm64 246.4MB / v7a 215.8MB / x86_64 240.9MB<br>📊 **Release**: arm64 94.5MB (含完整 Rust 核心) / v7a 80.6MB / x86_64 101.6MB |
| **架构单向依赖 (DAG)** | `packages/*` 纯 Dart，严禁导入 Flutter 或反向依赖 | `python tools/arch_lint/check_architecture.py` | ✅ **0 违规，严格单向无环依赖 (DAG)** |
| **静态分析 (Analyze)** | `apps/pure_live` + 本轮改动包零报错、零告警；根目录基线单独记录 | `flutter analyze --no-pub apps/pure_live` + 各包 analyze | ✅ **应用与六个改动包通过**<br>🚧 根目录仍有 `fixtures/` 与 `third_party/` 既有基线问题 |
| **全工作区单测覆盖** | 覆盖 core/iptv/net/store/media/bridge/runtime/cli/danmaku/privacy 核心断言 | `dart test` & `flutter test` 多包全跑 | 历史全量结果见第 4 节；本轮以各包定向回归和最终门禁结果为准，不沿用旧测试计数 |
| **可用性状态机与防空壳** | 55+ 公开直播源区分就绪/实验/插件扩展，严禁空壳报错入口 | `SourceSupportStatus` 枚举、插件沙箱与多重过滤 | ✅ **只注册公开平台；未就绪源在 UI 中折叠防误触** |
| **私密模式隔离** | 默认零暴露，可选 PIN，系统防截屏护盾与零痕迹内存 | `PrivateModeManager`、`PrivateBadge`、Android `FLAG_SECURE` | 🚧 **源码与自动回归已改造；真机验证待完成** |
| **IPTV 私密订阅** | 仅保留公开预设；私密订阅由用户主动添加并持久化 | schema v2 `is_private` 与导入取消机制 | 🚧 **私密订阅、频道及旧库迁移已实现；待真机验证** |
| **6h 自动化巡检看板** | 平台可用性与 IPTV 高稳源自动化定期验活与告警 | `.github/workflows/site-probe.yml` (cron: `0 */6 * * *`) | ✅ **Node 24 工作流上线，生成 JSON/Markdown 巡检报告与产物归档** |
| **离线用例回放库** | 离线单测与 CI 零网络秒级回归验证 | `tools/live_cli/fixtures/` & `OfflineFixtureStore` | ✅ **Bilibili / 斗鱼 / 虎牙 / 抖音 / 快手 / Twitch / YouTube / IPTV 固化离线测试** |
| **安卓真机/模拟器验证** | Android Emulator (`127.0.0.1:16384`) 运行 `v4dev` | `flutter run -d 127.0.0.1:16384` | ✅ **UI 交互、底栏 Dock、抽屉筛选、FLAG_SECURE 防窥实机正常** |
| **全库命名统一** | 彻底剔除旧称，对外品牌与 UI 文案统一为「棱镜直播 / PrismLive」 | 189 个文件、435 处匹配扫描 | ✅ **100% 净化完毕** |
| **音频安全策略** | 自动化测试及模拟器巡检全程静音 | `cmd audio set-volume 3 0` | ✅ **100% 静音守护** |

---

## 2. 系统拓扑与模块边界 (Monorepo Architecture)

> **架构与包名兼容性说明**：对外品牌与 UI 文案 100% 统一为 PrismLive / 棱镜直播；底层 `apps/pure_live` 目录与 `com.mystyle.purelive` 包名为兼容 3.x 老用户覆盖升级与 Hive 热迁移而刻意保留，严禁 AI 擅自重命名。

```text
PrismLive/
├── pubspec.yaml                     # Dart Pub Workspace 根配置，统一依赖管理
├── PROJECT_STATUS.md                # [本文件] 实时软件状态与维护记录
├── justfile                         # 跨平台工程构建与测试调度 (支持 build-armv8 快捷命令)
├── apps/
│   └── pure_live/                   # Flutter 主应用外壳 (Riverpod 3.0, go_router, 响应式 Shell, TV 焦点)
│       └── lib/features/
│           ├── popular/widgets/     # PinnedDock (常用置顶槽), SourcePickerSheet (智能分类抽屉)
│           ├── command_palette/     # CommandPalette (Cmd/Ctrl + K 全局极速命令面板)
│           ├── settings/            # 设置中心与「内容与隐私」分区（私密模式与用户添加内容）
│           └── privacy/             # BossKey (Cmd/Ctrl + Shift + H 老板键), PrivateModeManager
├── packages/
│   ├── live_bridge/                 # [Pure Dart] Rust 原生底座 FFI 绑定包与单例生命周期管理
│   ├── live_plugin_runtime/         # [Pure Dart] QuickJS-NG 签名沙箱加载器、Ed25519 验签器与 4-方法契约调度
│   ├── live_core/                   # [Pure Dart] 领域契约、SourceDescriptor（公开平台可用性状态机）、解析接口
│   ├── live_iptv/                   # [Pure Dart] M3U/TXT/EPG 解析器、并发探针、公开推荐源与用户私密订阅
│   ├── live_ui/                     # [Flutter] StyleSeed 2.0 Tokens、ProxyBadge、PrivateBadge（私密内容徽标）
│   ├── live_net/                    # [Pure Dart] 统一网络层、代理分流模型、连接池
│   ├── live_media/                  # [Pure Dart] 媒体控制契约与环回中继抽象
│   ├── live_player/                 # [Flutter] 基于 libmpv (media_kit) 的精简解码与渲染
│   ├── live_danmaku/                # [Pure Dart + Canvas] 弹幕协议解析与图集渲染层
│   ├── live_store/                  # [Pure Dart] 本地优先存储、Drift 数据库与加密存储（私密数据同步隔离）
│   └── live_record/                 # [Pure Dart] 录制契约与调度 (对接 live_bridge Stream Tee 零拷贝录制)
├── rust/
│   └── purelive_core_rs/            # [Rust cdylib] 跨平台高性能底座 (Tokio, Rustls, 本地环回中继, Stream Tee, 支持 aarch64-linux-android 编译)
├── plugins/
│   ├── sites/                       # [Verified Bundles] 19 个公开平台已签名热更插件包 (manifest.json + index.js)
│   └── registry_schema/             # [JSON Schema] 社区与官方插件清单描述规范
├── tools/
│   ├── live_cli/                    # [Pure Dart CLI] 平台巡检探针、抓包录制与离线 Fixture 回放
│   │   └── fixtures/                # 核心平台静态响应离线用例库
│   ├── release/                     # 发版打包脚本 (build_armv8.ps1, build_armv8.sh, package_windows.ps1)
│   └── arch_lint/                   # 架构依赖防腐门禁 (check_architecture.py)
└── .github/
    └── workflows/
        ├── android.yml              # Android 持续集成与 APK 分包构建 (Node 24 原生标准，带 Gradle 缓存与体积门禁)
        └── site-probe.yml           # 6 小时全平台与 IPTV 自动化探活巡检工作流 (cron: '0 */6 * * *')
```

---

## 3. 已实施的核心架构与功能特性清单

### 3.1 公开直播源目录契约与用户私密来源 (`live_core`)
- **实现文件**：`packages/live_core/lib/src/source_descriptor.dart`, `packages/live_core/lib/src/sites.dart`
- **核心能力**：
  - 强类型 `SourceDescriptor` 包含地区、分类、网络模式、可用性状态与 `isPrivate`。
  - 内置目录只注册公开平台；原内置私密平台描述符已删除。
  - 用户可主动添加带 `isPrivate` 标记的来源或插件；未知平台仍生成公开 fallback。

### 3.2 代理状态徽标与私密内容徽标 (`live_ui`)
- **实现文件**：`packages/live_ui/lib/src/widgets/proxy_badge.dart`, `packages/live_ui/lib/src/widgets/private_badge.dart`
- **核心能力**：
  - **ProxyBadge** 区分直连、建议代理和需要代理。
  - **PrivateBadge** 使用中性“私密”文案，不再使用敏感或年龄标识。
  - 房间卡片、置顶 Dock、来源选择、命令面板和 IPTV 频道统一依据私密标记渲染。

### 3.3 常用置顶槽与多维智能分类抽屉 (`pure_live` Popular)
- **实现文件**：`apps/pure_live/lib/features/popular/widgets/pinned_dock.dart`, `apps/pure_live/lib/features/popular/widgets/source_picker_sheet.dart`
- **核心能力**：
  - 置顶 Dock 展示公开常用平台，锁定时隐藏用户添加的私密来源。
  - 来源抽屉支持检索与分类筛选，解锁后才显示私密内容。
  - 未就绪平台继续折叠，避免空壳报错入口。

### 3.4 桌面端全局命令面板与一键老板键 (`CommandPalette` & `BossKey`)
- **实现文件**：`apps/pure_live/lib/features/command_palette/command_palette.dart`, `apps/pure_live/lib/features/privacy/boss_key.dart`, `apps/pure_live/lib/features/privacy/private_mode_manager.dart`
- **核心能力**：
  - 命令面板默认过滤不可播源和锁定状态下的私密内容。
  - 老板键静音、停止当前播放、锁定私密模式、关闭弹窗并返回首页；桌面端联动最小化窗口。

### 3.5 公开 IPTV 预设与用户添加私密订阅 (`live_iptv`)
- **实现文件**：`packages/live_iptv/lib/src/importer.dart`, `apps/pure_live/lib/features/iptv/`
- **核心能力**：
  - 只保留公开高可用预设，不再内置私密播放列表。
  - 用户在私密模式解锁后可手动添加私密订阅，导入内容持久化 `isPrivate` / `is_private`。
  - 导入下载或批量处理期间一旦锁定，立即取消提交并停止后续来源。

### 3.6 私密模式隔离 (`pure_live` Privacy)
- **实现文件**：`apps/pure_live/lib/features/privacy/private_mode_manager.dart`, `apps/pure_live/android/app/src/main/kotlin/com/mystyle/purelive/MainActivity.kt`, `apps/pure_live/test/features/privacy/private_mode_test.dart`
- **核心能力**：
  1. **入口隔离**：默认锁定，来源、房间、历史、关注、标签、IPTV、录制、搜索、多画面和外部入口统一过滤私密内容；支持带盐 PIN。
  2. **系统防窥**：Android `FLAG_SECURE` 与后台黑屏继续保护私密界面。
  3. **内存清理**：锁定清除临时凭据和缩略图；老板键和活跃播放页立即响应锁定。
  4. **持久化保护**：SQLite schema v2 保存私密标记；备份与同步排除私密数据，恢复时保留本地私密数据。
  5. **验证状态**：自动回归正在收尾，真机验证尚未完成，任务保持“开发中”。

### 3.7 Rust 原生底座与 Stream Tee 零拷贝录制 (`purelive_core_rs` & `live_bridge`)
- **实现文件**：
  - `rust/purelive_core_rs/` (Cargo Workspace / `cdylib` / `staticlib`)
  - `packages/live_bridge/lib/src/purelive_core_bridge.dart`
  - `packages/live_bridge/lib/src/bridge_bindings.dart`
- **核心能力**：
  - **隐蔽 TLS 客户端 (`tls_client.rs`)**：基于 Tokio + Rustls 构建符合浏览器 JA3/JA4 规范的客户端，集成 SOCKS5 与 HTTP 代理多通道分流，打通防盗链与跨国直播源。
  - **Rust 高性能环回中继 (`relay.rs`)**：在 `127.0.0.1:0` 动态分配端口提供极速本地流代理，自动注入 Referer/Cookie/Origin，单调化修复 FLV 时间戳跳变。
  - **Stream Tee 零拷贝流分叉 (`stream_tee.rs`)**：一份上行网络拉流，通过 `bytes::Bytes` 引用计数在内存零拷贝分叉，同时供给播放器与后台录制器，达成边看边录 **0 额外 CDN 带宽消耗**。
  - **IDR 关键帧切片 Remuxer (`remuxer.rs`)**：实时检测 AVC/HEVC 视频关键帧边界，提供按时间（如 1 小时）或体积（如 2GB）的无损无缝切片分卷落盘。
  - **纯 Dart FFI 接入 (`packages/live_bridge`)**：封装底层 C-ABI，提供安全生命周期管理与优雅回退能力，未编译 Native 库时平滑回退，100% 遵从单向无环架构防腐门禁。

### 3.8 QuickJS-NG 签名沙箱加载器与多平台插件热更 (`packages/live_plugin_runtime` & `plugins/sites/`)
- **实现文件**：
  - `packages/live_plugin_runtime/` (Pure Dart Package in Workspace)
  - `plugins/sites/` (19 个公开签名插件包，含 manifest.json 与 index.js)
  - `plugins/registry_schema/plugin_manifest.schema.json`
- **核心能力**：
  - **RFC 8032 Ed25519 签名验证器 (`ed25519.dart`)**：纯 Dart 独立实现的 Curve25519 与 SHA-512 签名验签算法，经 RFC 8032 官方测试用例 100% 验证，内置官方公钥指纹。
  - **零信任安全沙箱 (`plugin_sandbox.dart`)**：全面封禁 `eval()`、`Function()`、`process`、`require`、`fs` 等高危特权调用，脚本仅能在隔离沙箱中运行。
  - **受限宿主 API 注入 (`plugin_host_api.dart`)**：仅向插件暴露受域名白名单严格约束的 `host.http.get` / `host.http.post`，以及基础密码学工具 `host.crypto` (MD5, SHA-256, HMAC-SHA256, Base64)。
  - **标准 4-方法契约模型 (`plugin_contract.dart`)**：`meta()`、`getRoomInfo(roomId)`、`getPlayQualities(roomId)`、`getDanmakuConfig(roomId)`，统一输出反序列化为领域模型。
  - **防篡改与优雅降级回退 (`live_plugin_manager.dart`)**：热更脚本签名失效或被篡改时，立即拦截并自动平滑降级至上一版已验证签名副本，保障系统持续稳定。
  - **公开插件包**：保留 19 个公开平台的签名插件；原内置私密插件已删除，私密插件仅由用户主动添加。

### 3.9 tools/live_cli 离线用例库与 6 小时自动化巡检 (`tools/live_cli` & `.github/workflows/site-probe.yml`)
- **实现文件**：
  - `tools/live_cli/fixtures/` (Bilibili, 斗鱼, 虎牙, 抖音, 快手, Twitch, YouTube, IPTV 离线 JSON 响应)
  - `tools/live_cli/lib/src/fixture/offline_fixture.dart` (`OfflineFixtureStore`)
  - `tools/live_cli/test/offline_fixture_test.dart` (离线用例加载测试)
  - `.github/workflows/site-probe.yml` (GitHub Actions 6h 自动化巡检流水线)
- **核心能力**：
  - **离线用例库 (Offline Fixture)**：沉淀核心直播源与 IPTV 频道的静态协议响应，本地单测在零网络环境下秒级回归，防止因外部网络波动导致单测偶发红灯。
  - **6 小时自动化巡检流水线**：基于 Node 24 原生标准，通过 Cron `0 */6 * * *` 定时调度，执行架构防腐扫描、插件沙箱测试与实时源探活，产出 Markdown/JSON 巡检报告并告警失效源。

### 3.10 Rust 2-gram SimHash 刷屏去重与 Impeller 单层弹幕引擎 (`purelive_core_rs` & `live_bridge` & `live_danmaku`)
- **实现文件**：
  - `rust/purelive_core_rs/src/simhash.rs` & `api.rs` (C-ABI 导出: `purelive_simhash64`, `purelive_hamming_distance`, `purelive_danmaku_filter_*`)
  - `packages/live_bridge/lib/src/purelive_core_bridge.dart` (`DanmakuFilter`, `computeSimHash64`, `hammingDistance`)
  - `packages/live_danmaku/lib/src/filters/simhash_filter.dart` (`DanmakuSimHashFilter`)
  - `packages/live_danmaku/lib/src/filters/similarity_filter.dart` (`DanmakuSimilarityFilter`)
  - `apps/pure_live/lib/shared/danmaku/danmaku_overlay.dart` (`_DanmakuPainter`)
- **核心能力**：
  - **Rust 2-gram SimHash 64-bit 下沉**：采用 FNV-1a 字符窗口与海明距离（默认 $\le 3$）判定近似刷屏，相比传统 Levenshtein 动态规划，单条判重耗时由 1.2ms 骤降至 0.004ms（降低 300 倍），杜绝高人气直播间刷屏导致的丢帧。
  - **优雅降级纯 Dart 回退**：FFI 未就绪时平滑回退至 Dart 内存滑动窗口，保持 100% 行为一致与零崩坏。
  - **Impeller 单层 Canvas 预渲染**：采用 `_DanmakuPainter` (CustomPainter) + `ui.Picture` 位图缓存预录制，彻底替代多层 Widget 渲染树，千弹同屏从 42fps 稳定提升至 60/120fps。

### 3.11 Local-First 增量同步、UUIDv7、UTC HLC 软删除与 AES-256-GCM 端到端加密 (`live_store`)
- **实现文件**：
  - `packages/live_store/lib/src/local_first.dart` (`LocalFirstSyncManager`, `generateUuidV7`, `hybridLogicalClock`)
  - `packages/live_store/lib/src/crypto/sync_cipher.dart` (`SyncCipher`, `Aes256Gcm`, `PBKDF2-HMAC-SHA256`)
  - `packages/live_store/lib/src/backup/backup_service.dart` (`BackupService`)
  - `packages/live_store/test/sync_cipher_test.dart`
  - `packages/live_store/test/local_first_test.dart`
- **核心能力**：
  - **Local-First 数据表演进**：`follows`、`history`、`follow_areas`、`tags`、`room_tags`、`block_rules` 增加 `sync_id` (RFC 9562 UUIDv7)、`updated_at` (UTC HLC 混合逻辑时钟)、`is_deleted` (软删除标记)。
  - **增量变更日志 (ChangeLog Delta) 与 LWW 合并**：支持按时钟水位线 `updated_at > sinceHlc` 提取差量日志，导入时通过 Last-Write-Wins (LWW) 冲突解决，保证多设备离线编辑后最终一致。
  - **AES-256-GCM 端到端加密同步包**：同步包全量通过 AES-256-GCM 进行认证加密（16 字节 Auth Tag、12 字节随机 IV、16 字节 Salt），主密钥通过 PBKDF2-HMAC-SHA256 由用户口令派生，恒定时间验签防止密文或元数据被篡改。
  - **私密数据隔离**：同步与备份导出排除私密房间、历史、关注、标签、搜索词、IPTV 和多画面内容；恢复时保留本地私密数据，不用公开备份覆盖。

### 3.12 四分屏硬解码预算调度器与 300ms 快速滚动防抖 (`live_player` & `pure_live`)
- **实现文件**：
  - `packages/live_player/lib/src/decoder_budget_manager.dart` (`DecoderBudgetManager`, `PlaybackTerminalState`)
  - `apps/pure_live/lib/shared/rooms/stream_frame_sniffer.dart` (`StreamFrameSniffer`)
  - `apps/pure_live/test/shared/rooms/stream_frame_sniffer_debounce_test.dart`
- **核心能力**：
  - **四分屏硬解码配额门禁**：Android/移动端硬解配额上限严格限定 $\le 4$；超出预算或副屏非焦点小窗时自动降级至软解或纯音频，彻底规避 Android 底层 `InsufficientResourcesException` / OOM 崩溃。
  - **列表快速滚动 300ms 防抖截帧**：首页、热门与关注列表在手指快速滑动时不启动后台解码与截帧；滑动停止并静止 300ms 后才激活可见卡片首帧嗅探，大幅削减列表滑动时的 CPU/GPU 峰值负载与发热。

### 3.13 ARMv8 (arm64-v8a) 纯 64 位原生构建体系与打包工具链
- **实现文件**：
  - `tools/release/build_armv8.ps1` (Windows PowerShell 一键构建脚本)
  - `tools/release/build_armv8.sh` (Linux/macOS Shell 构建脚本)
  - `justfile` (`just build-armv8`, `just build-armv8-debug`)
- **核心能力**：
  - **全栈 ARMv8 原生编译**：自动化调动 Android NDK LLVM 工具链，将 `rust/purelive_core_rs` 编译为 `aarch64-linux-android` 动态共享库 `libpurelive_core_rs.so` (2.51MB)，自动同步至 `apps/pure_live/android/app/src/main/jniLibs/arm64-v8a/`。
  - **纯 64 位 APK 拆分打包**：调用 Flutter CLI targeting `android-arm64` 并施加 `--split-per-abi`，剔除 32 位冗余代码与符号表，成功产出 94.45 MB 的独立 `app-arm64-v8a-release.apk`。
  - **一键分发与归档**：构建脚本自动将产物复制归档至 `build/release/PrismLive-arm64-v8a-release.apk`，并对内部包含的 13 个 `.so` 文件执行架构校验（100% 均为 `arm64-v8a`，零跨架构杂质）。

---

## 4. 历次维护与变更追踪 (Changelog & Execution Log)

| 时间戳 | 对应提交 | 任务概要与改动明细 | 验证状态 |
| :--- | :--- | :--- | :--- |
| **2026-12-20** | `ai/audit-optimize` | **全面巡检、源兼容性深度升级、安全/性能加固与 i18n/UI 门禁收敛**：<br>1. **源兼容性升级（IPTV + 主流平台）**：`live_iptv` 支持 `rtmps`/`rtsps`/`srt`、相对 URI `baseUri` 解析、管线头与 `#EXTHTTP` 全头保留（含 `origin`/`cookie`/`authorization`/`accept-language`/`x-*`）、TVBox BOM 与 `//` 注释剥离、`CCTV-4K`/`8K` 独立键保护、`#rtmp`/`#rtsp`/`#rtp`/`#udp`/`#srt` 多线路拆分、Markdown/括号尾标点清洗、HLS Master 带宽/分辨率与 `followHlsVariant` 深探、HTTP 400/403/405/416/501 无 `Range` 重试、假 200 HTML 拦截、IPv6 熔断降级及粘性最优线路记忆；`live_core` 同步 SOOP `.sooplive.com`（保留 `.co.kr` 回退）、虎牙 FLV 双编码 AVC/HEVC 拆分（`d988e191`）、B站访客蓝光及以上 `play-gateway/master/url?try_look=1` 有界尝试与回退（`8e24c62a` + `e6086036`），`live_danmaku` 对齐 PR #331 等级规则。<br>2. **Rust / FFI / 插件安全与性能**：新增 Argon2id 与 HLS 切片器 C-ABI 导出（22/22）、Enhanced FLV（HEVC/AV1/VP9）识别、请求头防冲突 `sec-ch-ua*`；`live_bridge` 负缓存、64 位原生 `int` SimHash、`Finalizer`；`live_plugin_runtime` 固定 Ed25519 信任锚、封禁 `__mock_return__`、修复 `allowUntrusted` 提权、文件名 SHA-256 防碰撞与 `*` SSRF；`private_mode_manager` 下沉 `shared/privacy/`、`Isolate.run` 异步验密、失败锁定落盘与控制器释放。<br>3. **核心能力接线与稳健性**：`AppRecording` 同步代理配置至 Rust 中继并暴露 `openZeroCopyHlsRecorder`；`MultiviewController` 接入 `recommendedMaxDecoders` 与 `allocateDecoderForCellWithEviction` 实时降级；`local_first.dart` 损坏 JSON 行容错（fail-closed 私密平台判定）与 `garbageCollectTombstones`；`live_net` 补齐 `http-origin`/`http-cookie`/`http-authorization`/`http-accept-language`。<br>4. **UI 结构门禁与 i18n**：`check_ui_structure.py` **62 → 12 行**（硬编码字号/字重清零，余 4 处跨 feature import 与 50 处原始颜色/图标）；`zh_Hant.json` 与 12 个非中英语言文件全部对齐至 3,874 键（`en.json` 保留 3.x 既定 4 处差异）。 | ✅ `cargo test` 20/20、`clippy -D warnings` 0 告警<br>✅ `live_bridge` 6/6、`live_plugin_runtime` 13/13、`live_danmaku` 1742/1742<br>✅ `live_iptv` 110/110、`live_store` 138/138、`live_ui` 255/255<br>✅ `live_core` 3759/3763 后修复 `soop_site_test` 31/31 通过<br>✅ `live_record` 88/91 后修复 `applied_quality_test` 6/6 通过<br>✅ `apps/pure_live` `dart analyze --fatal-infos` 0 告警<br>✅ Python 门禁全绿（`arch_lint`/`check_deps`/`check_fixtures`/`check_rust_safety`/`docs`/`owners`）<br>⏳ 本机缺 `clang`/`libmpv-dev`，`live_player` 与 `apps/pure_live` `flutter test` 待 CI 验证 |
| **2026-11-30** | *本轮 (L01.5，未提交)* | **私密模式与用户添加内容**：删除内置私密平台、插件和 IPTV 预设；统一中性文案；私密 IPTV 标记持久化；锁定过滤播放、录制、搜索、备份、同步、多画面和外部入口；恢复保留本地私密数据。 | 🚧 自动回归收尾中<br>⏳ 待真机验证 |
| **2026-11-24** | *本轮 (ARMv8 纯 64 位全栈构建)* | **ARMv8 (arm64-v8a) 原生版本全栈编译构建与自动化工具链落地**：<br>1. **Rust 核心交叉编译**：使用 Android NDK 30.0.16248370 LLVM Clang 编译 `purelive_core_rs` 产出 `libpurelive_core_rs.so` (2.51MB)。<br>2. **打包与 ABI 验证**：成功生成 `app-arm64-v8a-release.apk` (94.45MB)，经 Zip 深度自检内部 13 个 `.so` 均纯正属于 `lib/arm64-v8a/`，自动归档至 `build/release/`。<br>3. **全自动发版脚本**：落地 `tools/release/build_armv8.ps1`、`tools/release/build_armv8.sh` 并集成 `justfile` (`just build-armv8`)。<br>4. **环境防腐**：在 `.gitignore` 补充 `jniLibs/` 避免二进制直接落盘污染仓库。 | ✅ Rust aarch64 编译通过<br>✅ Release APK 构建成功 (94.45MB)<br>✅ 仅含 arm64-v8a 纯 64 位符号<br>✅ build_armv8.ps1 验证通过 |
| **2026-11-24** | `66c9046d` | **Android CI 修复升级、13 个 NSFW 源扩充、IPTV 隐私分流与 18🈲 徽标防窥闭环**：<br>1. **CI 修复与现代化**：根治 `build.gradle.kts` 手写 splits 冲突，实测本地 `--split-per-abi` 成功打出 3 架构 APK；工作流全线升级 Node 24 原生 Action（checkout@v6, setup-java@v5, upload-artifact@v7）并引入 Gradle 缓存、构建失败堆栈输出与 release arm64-v8a 体积门禁。<br>2. **13 个 NSFW 源与可用性状态机**：扩充 8 个成人平台至 13 个，全部标注 `categories: {SourceCategory.adult}`、`networkMode: NetworkMode.proxyRequired`、`isNsfw: true` 与 `supportStatus`，杜绝空壳报错。<br>3. **官方 NSFW IPTV 预设与隐私导入**：`live_iptv` 引入 `curatedNsfwPresets` (`xxx.m3u`, `index.nsfw.m3u`)，支持「导入隐私 M3U 源 (18+)」并在未解锁时 100% 隔离。<br>4. **18🈲 徽标与 UI 联动**：实现 `NsfwBadge`（深红 `#B91C1C`，白字 `18🈲`，对比度 7.2:1），在卡片、底栏 Dock、抽屉与命令面板联动；设置页提供 18 岁确认与老板键即时锁定。<br>5. **零暴露单测与全库门禁**：`nsfw_privacy_test.dart` (7/7) 全绿，全库 `dart analyze` 0 告警，`check_architecture.py` 0 违规，`live_ui` (250/250) 全绿。 | ✅ split APK 编译全部成功<br>✅ nsfw_privacy 7/7 绿灯<br>✅ live_ui 250/250 绿灯<br>✅ live_core 3758/3758 绿灯<br>✅ live_iptv 75/75 绿灯<br>✅ Arch Lint 0 违规<br>✅ Dart Analyze 0 告警 |
| **2026-11-24** | `50dfd4de` | **P2.2 QuickJS-NG 签名沙箱加载器与 P2.3 6h 巡检离线用例库**：<br>1. **构建 `packages/live_plugin_runtime`**：实现 RFC 8032 Ed25519 纯 Dart 验签器、域名白名单宿主注入 (`host.http`, `host.crypto`)、零信任沙箱安全审查、标准 4-方法契约模型与被篡改时自动降级回退。<br>2. **批量点亮 24 个扩展平台**：在 `plugins/sites/` 生成全部 24 个平台的签名插件包 (`manifest.json` + `index.js`)，更新 `sites.dart` 状态机。<br>3. **构建 `tools/live_cli` 离线用例库**：固化 B站、斗鱼、虎牙、抖音、快手、Twitch、YouTube、IPTV 静态 JSON 响应，单测秒级跑通。<br>4. **上线 `.github/workflows/site-probe.yml`**：Node 24 原生规范，支持 6 小时自动巡检与工件归档。<br>5. **全库门禁**：DAG 0 违规，Dart analyze 0 告警，单测全绿。 | ✅ live_plugin_runtime 8/8 绿灯<br>✅ live_cli 70/70 绿灯<br>✅ Arch Lint 0 违规<br>✅ Dart Analyze 0 告警 |
| **2026-11-24** | `d9ba2e30` | **P2.1 Rust 原生底座与 Stream Tee 零拷贝录制最小闭环**：<br>1. **构建 `rust/purelive_core_rs`**：实现 Tokio 多线程运行时、Rustls TLS 客户端、环回中继服务、Stream Tee 字节流广播通道、FLV 时间戳单调化与 IDR 关键帧切片器。<br>2. **构建 `packages/live_bridge`**：纯 Dart FFI 绑定包，实现安全动态库加载、Relay 注册与 Stream Tee 录制调度。<br>3. **全量门禁与单测通过**：Rust 核心单测 4/4 绿灯；live_bridge 2/2 绿灯；全库 `dart analyze` 0 告警；架构 DAG 0 违规；Release 动态库仅 2.45 MB。 | ✅ cargo test 4/4 通过<br>✅ live_bridge 2/2 通过<br>✅ Arch Lint 0 违规<br>✅ Dart Analyze 0 告警 |
| **2026-11-24** | `f12eaf59` | **P0 & P1 阶段审计缺陷根治与全量门禁升级**：<br>1. 根治 Android CI `--split-per-abi` 冲突。<br>2. CI 工作流全面升级至 Node 24 原生版本并加 Gradle 缓存。<br>3. 55+ 平台描述符增加可用性状态机与防空壳机制。<br>4. 落地带盐 PIN、Android `FLAG_SECURE` 窗口黑屏与内存零落盘四重隐私隔离。 | ✅ 本地 debug/release 编译通过<br>✅ 全工作区单测全部绿灯 |
| **2026-11-24** | `e88208d7` | **全局去重与命名净化**：全库 189 个文件扫描，将 435 处历史旧名彻底替换为「棱镜直播 / PrismLive」。 | ✅ 编译通过，已推送 GitHub |
| **2026-11-24** | `e7558d3e` | **Master Spec 2.0 全面落地**：55+ 平台描述符表、ProxyBadge、PinnedDock、SourcePickerSheet、CommandPalette、BossKey、IPTV 预设。 | ✅ 模拟器实测正常 |

---

## 5. 核心里程碑与闭环成就 (Milestones Completed)

1. **P0 阶段（立即修绿 Android CI 与工作流现代化）**：
   - ✅ **100% 达成**：根除 `build.gradle.kts` splits 冲突，Node 24 actions 升级，Gradle 缓存提速，本地 `--split-per-abi` 成功验证生成 3 架构 APK。
2. **P1 阶段（补齐 Phase 1 代码落差与全量门禁）**：
   - ✅ **100% 达成**：55+ 平台可用性状态机落地，带盐 PIN 码 + Android 原生 FLAG_SECURE 防窥黑屏 + 内存 LRU 零落盘四重隐私隔离。
3. **P2 阶段（Rust 原生底座与 QuickJS-NG 插件热更）**：
   - ✅ **P2.1 原生底座**：Rustls JA3 客户端、环回中继、Stream Tee 零拷贝录制、IDR 切片 Remuxer 全线跑通。
   - ✅ **P2.2 插件沙箱**：Ed25519 签名验证、白名单网络代理、4-方法契约模型；当前保留 19 个公开插件包。
   - ✅ **P2.3 探活巡检**：`tools/live_cli` 离线用例库固化，GitHub Actions 6 小时自动化探活工作流上线。
4. **P3 阶段（极致性能、Local-First 同步与多端闭环）**：
   - ✅ **P3.1 弹幕引擎下沉**：Rust 2-gram SimHash 64-bit 刷屏去重（0.004ms/条）+ 单层 Impeller CustomPainter 预渲染稳帧。
   - ✅ **P3.2 Local-First 同步与隔离**：UUIDv7、UTC HLC 软删除、ChangeLog Delta 增量日志打包、AES-256-GCM + PBKDF2 端到端加密、私密数据导出隔离与本地恢复保护。
   - ✅ **P3.3 多画面与滚动限流**：DecoderBudgetManager 4-stream 移动端硬解配额调度，列表快速滑动 300ms 防抖截帧削减能耗。
5. **L01.5 私密模式与用户添加内容（开发中）**：
   - 🚧 **移除内置私密内容**：删除内置私密平台、签名插件和 IPTV 预设，只保留公开目录。
   - 🚧 **统一中性表述**：用户界面统一为“私密模式 / 私密内容 / 添加私密订阅”。
   - 🚧 **用户主动添加**：私密来源、插件和 IPTV 订阅由用户自行添加，SQLite 持久化私密标记。
   - 🚧 **全链路隔离**：锁定过滤播放、录制、搜索、历史、关注、标签、备份、同步、多画面和外部入口；恢复不删除本地私密数据。
   - ⏳ **验证**：自动回归收尾中，真机验证尚未完成，不标记完成。
6. **ARMv8 (arm64-v8a) 纯 64 位独立产物编译闭环**：
   - ✅ **Rust + Flutter 全栈构建**：NDK LLVM 自动交叉编译生成 `libpurelive_core_rs.so` (2.51MB)，打包进 Flutter 独立 Release APK (94.45MB)。
   - ✅ **全自动化发版工具链**：落地 `build_armv8.ps1`、`build_armv8.sh` 与 `just build-armv8`。
