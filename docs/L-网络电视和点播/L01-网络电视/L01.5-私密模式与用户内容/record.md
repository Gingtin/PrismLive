# L01.5 私密模式与用户内容：记录

- 日期：2026-11-30
- 执行者：Qoder
- 分支：`ai/L01.5-private-mode-content`
- 任务书：[brief.md](brief.md)；说明：[README.md](README.md)

## 逐条对照

| 编号 | 做了没有 | 偏差和原因 |
|---|---|---|
| c1 | 已完成 | 内置私密平台、插件和 IPTV 预设已移除，用户可见文案统一为私密模式 |
| c2 | 已完成 | 私密标记已持久化，用户可手动添加私密订阅和插件，旧数据安全迁移 |
| c3 | 进行中 | 包级测试、应用静态分析和文档检查已通过；全量应用测试与全仓门禁仍在收尾 |

## 根因

- 内置平台、插件和 IPTV 预设直接携带私密标记，用户无法决定是否添加。
- IPTV 数据库没有私密标记列，读取依赖 URL 和分组启发式，无法保存用户手动添加的私密订阅。
- 锁定过滤没有覆盖搜索历史、录制、多画面、外部入口和备份恢复等旁路，存在元数据泄露风险。

## 改了哪些文件

- 核心模型和目录：`packages/live_core/lib/src/source_descriptor.dart`、`sites.dart`、`live_room.dart`；删除内置私密描述符，统一 `isPrivate`。
- 插件：`packages/live_plugin_runtime/lib/src/manifest/plugin_manifest.dart`、`plugins/registry_schema/plugin_manifest.schema.json`、`plugins/sites/`；删除五个内置私密插件，保留旧清单只读兼容。
- 私密模式：`apps/pure_live/lib/features/privacy/private_mode_manager.dart`、`room_visibility.dart`、`boss_key.dart`；保留 PIN、临时数据清理、Android 防窥和老板键。
- IPTV：`packages/live_iptv/lib/src/`、`apps/pure_live/lib/app/iptv_library.dart`、`features/iptv/`、`shared/backup/backup_iptv.dart`；schema v2 持久化 `is_private`，下载期间锁定会取消提交。
- 播放和外部入口：`live_play/`、`tv/`、`app/desktop/`、`app/intake/`、`routes/app_navigator.dart`、`shared/rooms/`；锁定后停止私密播放、关闭悬浮窗和投影，并在打开前恢复本地私密身份。
- 录制：`packages/live_record/lib/src/task.dart`、`features/recorder/`、`shared/record/`；私密录制标记持久化，锁定后隐藏任务、通知和播放入口。
- 搜索和浏览：`features/search/`、`features/history/`、`features/tags/`、`features/multiview/`；搜索历史持久化私密标记，锁定隐藏但不删除本地多画面元数据。
- 同步和备份：`packages/live_store/lib/src/local_first.dart`、`backup/backup_service.dart`、`apps/pure_live/lib/shared/backup/backup_data.dart`；导出排除私密数据，恢复保留本地私密数据并拒绝公开覆盖。
- 文案和徽标：15 个翻译 JSON、`packages/live_ui/lib/src/widgets/private_badge.dart`、`room_texts.dart`、平台限制提示；旧敏感词只保留在协议枚举、兼容读取和迁移 SQL 中。
- 文档工具：`tools/docs/docs.py`；Windows 生成链接统一使用 `/`，生成文件固定 LF，避免整文件换行噪音。

## 新设置、翻译键、门禁基线

- 设置项：`private_mode`，标题和说明使用 `private_mode_title`、`private_mode_desc`。
- 新翻译键：`private_content`、`private_content_badge`。
- 既有 `chzzk_adult_notice`、`fc2live_adult_notice`、`kick_mature_notice`、`pandalive_adult_notice`、`room_mark_adult` 的值已改为中性文案，键名保留以避免无效引用。
- 插件旧 `adult`/`isNsfw` 和 IPTV v1 迁移匹配串保留，仅用于读取旧数据；新数据只写 `isPrivate`/`is_private`。

## 测试

已通过：

- `packages/live_core`：3758 项。
- `packages/live_iptv`：78 项。
- `packages/live_plugin_runtime`：9 项。
- `packages/live_record`：86 项。
- `packages/live_store`：131 项。
- `packages/live_ui`：250 项。
- `apps/pure_live` 私密模式专项回归：搜索、录制、多画面、备份、IPTV、电视、投影、桌面窗口和悬浮窗用例通过。
- `flutter analyze --no-pub apps/pure_live`：`No issues found!`。
- 上述六个包的 `dart analyze --fatal-infos` / `flutter analyze --fatal-infos`：`No issues found!`。
- `python3 tools/docs/docs.py --check`：通过。

待收尾：

- `apps/pure_live` 全量 `flutter test`。
- `bash tools/gate/gate.sh --all`。
- 根目录全量分析仅记录 `fixtures/` 与 `third_party/` 的既有基线问题。

## 真机上要看的

- 见 [verify.md](verify.md)。

## 停在哪

- 源码和包级验证已完成，尚未提交或推送。
- 全量应用测试和全仓门禁结束后更新本记录；真机验证前保持“开发中”。
