# L01.5 私密模式与用户添加内容：任务书

## 背景

- 来源：用户要求去掉 NSFW 表述，改用私密模式，并把内置私密内容改为用户自行添加。
- 现状：隐私管理器、内置平台、内置插件、IPTV 预设、模型字段、设置页和测试使用 NSFW/成人语义。
- 风险：IPTV 私密标记目前没有真正持久化；直接重命名或删除启发式会让旧私密数据暴露。

## 目标和验收

1. 用户可见文案使用“私密模式”“私密内容”“添加私密订阅”，不再出现 NSFW、成人、18+ 或 18🈲。
2. `SiteIds` 与 `plugins/sites` 不再包含内置私密平台；`IptvImporter` 不再包含私密预设。
3. 用户可在解锁私密模式后手动添加私密订阅，播放列表和频道都保存 `isPrivate`。
4. 锁定状态过滤私密 SourceDescriptor、播放列表和频道；解锁状态显示用户添加内容。
5. 旧 v1 数据库升级到 v2 后，原私密播放列表和频道继续隐藏，不因迁移变成公开内容。
6. 插件新清单使用 `isPrivate`/`private`；旧 `isNsfw`/`adult` 用户插件仍被识别为私密。
7. PIN、会话令牌、缩略图清理、Android FLAG_SECURE 和老板键行为保持不变。
8. 自动测试与全仓门禁通过；真机验证单独立项。

## 先读

1. `AGENTS.md`、`docs/PROCESS.md`、`docs/specs/ENGINEERING.md`。
2. `packages/live_core/lib/src/sites.dart`、`source_descriptor.dart`。
3. `packages/live_iptv/lib/src/importer.dart`、`model.dart`。
4. `apps/pure_live/lib/app/iptv_library.dart`、`features/privacy/`、`features/iptv/`、`features/settings/`。
5. `packages/live_plugin_runtime/lib/src/manifest/plugin_manifest.dart`、`plugins/registry_schema/plugin_manifest.schema.json`。

## 范围

- 可以改：上述源码、对应测试、翻译文件、内置插件目录、插件 schema、本任务文档。
- 不能改：版本号、`assets/version.json`、`assets/releases.json`、签名配置、3.x 安装和数据、其他无关平台逻辑。

## 方案和阶段

| 阶段 | 做什么 | 怎么算做完 |
|---|---|---|
| 1 | 删除内置私密平台、插件和 IPTV 预设，统一私密模式命名与文案 | 源码和 UI 不再暴露旧语义，公开平台不受影响 |
| 2 | 持久化 `is_private`，完成 v1 → v2 安全迁移，完善用户添加入口 | 用户添加内容可重开恢复，锁定隐藏，旧数据不暴露 |
| 3 | 补齐测试、翻译、文档和残留扫描，运行门禁 | 相关测试和 `gate: passed (all)` 通过 |

## 测试

- `apps/pure_live/test/features/privacy/private_mode_test.dart`：无内置私密来源、过滤、PIN、临时数据清理。
- `packages/live_iptv/test/import_test.dart`：用户添加私密订阅及同步保持私密。
- `apps/pure_live/test/iptv_store_test.dart`：私密标记重开持久化、v1 → v2 迁移。
- `packages/live_plugin_runtime/test/plugin_runtime_test.dart`：新私密清单和旧清单兼容。
- 测试不访问真实平台，定时器至少 1 秒。

## 真机验证

| 步骤 | 期望 |
|---|---|
| 1. 设置页开启私密模式 | 只出现中性私密模式文案 |
| 2. IPTV 导入选择“添加私密订阅” | 列表和频道仅解锁后可见 |
| 3. 关闭私密模式 | 私密播放列表和频道消失 |
| 4. 触发老板键 | 回到主页并清空临时会话、凭据和缩略图 |

## 风险和注意

- 不把旧插件兼容键或迁移用的历史 URL 匹配改成公开默认值。
- 不为了去词删除安全过滤、防窥或老板键逻辑。
- 不在门禁运行时同时构建正式包。

## 环境与提交

- 分支：`ai/L01.5-private-mode-content`；不推 master，不自动提交。
- 改过的包运行格式、analyze 和测试；应用运行全量 `flutter test`；最后运行 `bash tools/gate/gate.sh --all`。
