import 'dart:async';

import 'package:flutter/material.dart';
import 'package:live_core/live_core.dart';
import 'package:live_ui/live_ui.dart';
import 'package:pure_live/features/live_play/layout/room_panel.dart';
import 'package:pure_live/features/live_play/logic/room_controller.dart';
import 'package:pure_live/i18n/i18n.dart';
import 'package:pure_live/shared/danmaku/block_manager.dart';
import 'package:pure_live/shared/danmaku/chat_list_settings.dart';
import 'package:pure_live/shared/danmaku/danmaku_settings_content.dart';

/// Opens the danmaku settings: the room's panel (U.2f), or the same panel in
/// a sheet where there is no room page around [context].
void showRoomDanmakuSettings(BuildContext context, LiveRoomController controller) {
  final panels = RoomPanelScope.maybeOf(context);
  if (panels != null) {
    panels.open(RoomPanelKind.danmaku);
    return;
  }
  unawaited(
    showRoomPanelSheet(
      context,
      builder: (_, close) => RoomDanmakuSettingsPanel(controller: controller, onClose: close),
    ),
  );
}

/// The danmaku settings panel (docs/A-界面设计/A07-直播间界面/A07.6-直播间弹窗, 弹幕设置): under the
/// picture in portrait, on the right otherwise; "改动立即生效" and ✕ in the
/// header, plus a quick switch to [DanmakuBlockManager] and reconnect banner.
class RoomDanmakuSettingsPanel extends StatefulWidget {
  /// Creates the panel.
  const new({required this.controller, required this.onClose, this.dragToClose = false, super.key});

  /// The room.
  final LiveRoomController controller;

  /// Closes the panel.
  final VoidCallback onClose;

  /// A downward drag on the header closes it (portrait).
  final bool dragToClose;

  @override
  State<RoomDanmakuSettingsPanel> createState() => _RoomDanmakuSettingsPanelState();
}

class _RoomDanmakuSettingsPanelState extends State<RoomDanmakuSettingsPanel> {
  bool _showBlockManager = false;

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    return LayoutBuilder(
      builder: (context, constraints) => RoomSidePanel(
        key: const ValueKey('live-play-danmaku-panel'),
        title: i18n(_showBlockManager ? 'block_list' : 'danmaku_settings'),
        onClose: widget.onClose,
        dragToClose: widget.dragToClose,
        actions: [
          if (!_showBlockManager && constraints.maxWidth >= 280)
            Padding(
              padding: const EdgeInsets.only(right: 4),
              child: Text(
                i18n('danmaku_settings_live_hint'),
                style: theme.textTheme.bodyMedium?.regular.copyWith(color: theme.colorScheme.onSurfaceVariant),
              ),
            ),
          IconButton(
            key: const ValueKey('live-play-danmaku-block-toggle'),
            tooltip: i18n(_showBlockManager ? 'danmaku_settings' : 'block_list'),
            onPressed: () => setState(() => _showBlockManager = !_showBlockManager),
            icon: Icon(_showBlockManager ? AppIcons.back : AppIcons.blockKeyword, size: 20),
          ),
        ],
        child: Column(
          children: [
            _DanmakuReconnectBanner(controller: widget.controller),
            Expanded(
              child: _showBlockManager
                  ? DanmakuBlockManager(
                      addKeyword: widget.controller.blockKeyword,
                      blockedCount: widget.controller.blocked,
                    )
                  : RoomDanmakuSettings(controller: widget.controller),
            ),
          ],
        ),
      ),
    );
  }
}

class _DanmakuReconnectBanner extends StatelessWidget {
  const new({required this.controller});

  final LiveRoomController controller;

  @override
  Widget build(BuildContext context) {
    if (!controller.danmakuSupported || controller.site.id == SiteIds.iptv) {
      return const SizedBox.shrink();
    }
    return ListenableSelector<ChatConnection>(
      listenable: controller,
      selector: () => controller.chatConnection,
      builder: (context, conn, _) {
        if (conn != ChatConnection.failed && conn != ChatConnection.timedOut) {
          return const SizedBox.shrink();
        }
        final scheme = Theme.of(context).colorScheme;
        return Container(
          key: const ValueKey('live-play-danmaku-panel-reconnect'),
          margin: const EdgeInsets.fromLTRB(12, 4, 12, 4),
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
          decoration: BoxDecoration(
            color: scheme.errorContainer.withValues(alpha: 0.6),
            borderRadius: BorderRadius.circular(10),
          ),
          child: Row(
            children: [
              Icon(AppIcons.danmakuTimeout, size: 18, color: scheme.onErrorContainer),
              const SizedBox(width: 8),
              Expanded(
                child: Text(
                  i18n(conn == ChatConnection.timedOut ? 'live_play_chat_timeout' : 'live_play_danmaku_connect_failed'),
                  style: Theme.of(context).textTheme.bodySmall?.copyWith(color: scheme.onErrorContainer),
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                ),
              ),
              TextButton.icon(
                style: TextButton.styleFrom(
                  padding: const EdgeInsets.symmetric(horizontal: 8),
                  visualDensity: VisualDensity.compact,
                  minimumSize: const Size(0, 30),
                  tapTargetSize: MaterialTapTargetSize.shrinkWrap,
                ),
                onPressed: () => unawaited(controller.reconnectDanmaku()),
                icon: const Icon(AppIcons.refresh, size: 16),
                label: Text(i18n('live_play_chat_reconnect')),
              ),
            ],
          ),
        );
      },
    );
  }
}

/// The danmaku settings of the room: the shared [DanmakuSettingsContent]
/// (U.2f), then the chat list's look and gifts and 3.x's
/// picture-in-picture danmaku (U.2e c9, E1). The panel and the room's
/// "弹幕设置" tab show this same content.
class RoomDanmakuSettings extends StatelessWidget {
  /// Creates the settings.
  const new({required this.controller, this.inTab = false, super.key});

  /// The room.
  final LiveRoomController controller;

  /// In the room's "弹幕设置" tab: no header, so "改动立即生效" sits right of
  /// the first group's title (U.2e c8).
  final bool inTab;

  @override
  Widget build(BuildContext context) {
    return DanmakuSettingsContent(
      hint: inTab ? i18n('danmaku_settings_live_hint') : null,
      // U.2e c9 (E1): the chat list's look and gifts (U.2a, v4), then 3.x's
      // picture-in-picture danmaku; in the tab and the panel alike, and on
      // 设置 → 弹幕 (A08.6).
      extra: danmakuListAndPipGroups(),
    );
  }
}
