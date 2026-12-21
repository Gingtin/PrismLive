import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';

import '../models/prism_models.dart';
import '../state/multiview_controller.dart';
import '../theme/apple_hig_theme.dart';
import 'player_screen.dart';

/// Apple HIG Multi-View live wall (up to 4 streams, exclusive audio focus,
/// layout switcher, double-tap to fullscreen, and slot replacement sheet).
class MultiViewScreen extends StatefulWidget {
  const MultiViewScreen({
    super.key,
    required this.initialSlots,
    required this.availableRooms,
  });

  final List<LiveCardItem> initialSlots;
  final List<LiveCardItem> availableRooms;

  @override
  State<MultiViewScreen> createState() => _MultiViewScreenState();
}

class _MultiViewScreenState extends State<MultiViewScreen> {
  late final MultiViewController _controller;

  @override
  void initState() {
    super.initState();
    _controller = MultiViewController(initialSlots: widget.initialSlots);
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  void _openFullscreen(LiveCardItem item) {
    Navigator.of(context).push(
      CupertinoPageRoute<void>(
        builder: (_) => PlayerScreen(item: item),
      ),
    );
  }

  void _showRoomPicker({int? replaceIndex}) {
    showModalBottomSheet<void>(
      context: context,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(20, 4, 20, 16),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                replaceIndex == null ? '添加到多屏画布（最多 4 路）' : '替换当前画面',
                style: Theme.of(ctx).textTheme.titleMedium,
              ),
              const SizedBox(height: 10),
              Flexible(
                child: ListView.separated(
                  shrinkWrap: true,
                  itemCount: widget.availableRooms.length,
                  separatorBuilder: (_, __) => const Divider(height: 1),
                  itemBuilder: (_, idx) {
                    final room = widget.availableRooms[idx];
                    final alreadyAdded = _controller.slots.any(
                      (s) =>
                          s.platformId == room.platformId &&
                          s.roomId == room.roomId,
                    );
                    return ListTile(
                      contentPadding: EdgeInsets.zero,
                      title: Text(
                        room.title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                      ),
                      subtitle: Text(
                        '${room.creatorName} · ${room.platformId.toUpperCase()}',
                      ),
                      trailing: alreadyAdded && replaceIndex == null
                          ? const Text(
                              '已在画面中',
                              style: TextStyle(
                                fontSize: 12,
                                color: Colors.grey,
                              ),
                            )
                          : const Icon(
                              CupertinoIcons.plus_circle_fill,
                              color: AppleHigTheme.accentBlue,
                            ),
                      onTap: () {
                        if (replaceIndex != null) {
                          _controller.replaceSlot(replaceIndex, room);
                          Navigator.of(ctx).pop();
                        } else if (!alreadyAdded) {
                          _controller.addSlot(room);
                          Navigator.of(ctx).pop();
                        }
                      },
                    );
                  },
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      backgroundColor: Colors.black,
      appBar: AppBar(
        backgroundColor: Colors.black,
        foregroundColor: Colors.white,
        title: ListenableBuilder(
          listenable: _controller,
          builder: (_, __) => Text(
            '多屏同看 · ${_controller.slots.length}/4',
            style: const TextStyle(fontSize: 17, fontWeight: FontWeight.w600),
          ),
        ),
        actions: [
          ListenableBuilder(
            listenable: _controller,
            builder: (_, __) => Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                IconButton(
                  tooltip: _controller.allMuted ? '取消全部静音' : '全部静音',
                  icon: Icon(
                    _controller.allMuted
                        ? CupertinoIcons.speaker_slash_fill
                        : CupertinoIcons.speaker_2_fill,
                    color: _controller.allMuted
                        ? Colors.white54
                        : AppleHigTheme.accentBlue,
                  ),
                  onPressed: _controller.toggleAllMuted,
                ),
                PopupMenuButton<MultiViewLayout>(
                  tooltip: '切换布局',
                  initialValue: _controller.layout,
                  onSelected: _controller.setLayout,
                  icon: const Icon(CupertinoIcons.rectangle_grid_2x2),
                  itemBuilder: (_) => MultiViewLayout.values
                      .map(
                        (m) => PopupMenuItem(
                          value: m,
                          child: Text(m.label),
                        ),
                      )
                      .toList(),
                ),
                if (_controller.canAddMore)
                  IconButton(
                    tooltip: '添加直播间',
                    icon: const Icon(CupertinoIcons.add_circled),
                    onPressed: () => _showRoomPicker(),
                  ),
              ],
            ),
          ),
          const SizedBox(width: 6),
        ],
      ),
      body: SafeArea(
        child: ListenableBuilder(
          listenable: _controller,
          builder: (context, _) {
            final slots = _controller.slots;
            if (slots.isEmpty) {
              return Center(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(
                      CupertinoIcons.rectangle_grid_2x2,
                      size: 44,
                      color: Colors.white.withValues(alpha: 0.45),
                    ),
                    const SizedBox(height: 12),
                    const Text(
                      '尚未添加直播画面',
                      style: TextStyle(color: Colors.white, fontSize: 16),
                    ),
                    const SizedBox(height: 14),
                    FilledButton.icon(
                      onPressed: () => _showRoomPicker(),
                      icon: const Icon(CupertinoIcons.plus),
                      label: const Text('添加直播间'),
                    ),
                  ],
                ),
              );
            }

            final width = MediaQuery.sizeOf(context).width;
            final isWide = width >= 720;

            if (_controller.layout == MultiViewLayout.focusSidebar &&
                slots.length >= 2 &&
                isWide) {
              return Padding(
                padding: const EdgeInsets.all(10),
                child: Row(
                  children: [
                    Expanded(
                      flex: 7,
                      child: _buildTile(context, 0, slots[0]),
                    ),
                    const SizedBox(width: 10),
                    Expanded(
                      flex: 3,
                      child: Column(
                        children: [
                          for (var i = 1; i < slots.length; i++) ...[
                            if (i > 1) const SizedBox(height: 10),
                            Expanded(child: _buildTile(context, i, slots[i])),
                          ],
                        ],
                      ),
                    ),
                  ],
                ),
              );
            }

            final crossAxisCount =
                (!isWide || slots.length == 1) ? 1 : 2;
            return GridView.builder(
              padding: const EdgeInsets.all(10),
              gridDelegate: SliverGridDelegateWithFixedCrossAxisCount(
                crossAxisCount: crossAxisCount,
                crossAxisSpacing: 10,
                mainAxisSpacing: 10,
                childAspectRatio: isWide ? 16 / 10 : 16 / 9,
              ),
              itemCount: slots.length,
              itemBuilder: (context, index) =>
                  _buildTile(context, index, slots[index]),
            );
          },
        ),
      ),
    );
  }

  Widget _buildTile(BuildContext context, int index, LiveCardItem item) {
    final audioActive = _controller.isSlotAudioActive(index);
    return GestureDetector(
      onTap: () => _controller.selectAudioFocus(index),
      onDoubleTap: () => _openFullscreen(item),
      child: AnimatedContainer(
        duration: const Duration(milliseconds: 160),
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(14),
          gradient: const LinearGradient(
            begin: Alignment.topLeft,
            end: Alignment.bottomRight,
            colors: [Color(0xFF131B26), Color(0xFF1E2D3D)],
          ),
          border: Border.all(
            color: audioActive
                ? AppleHigTheme.accentBlue
                : Colors.white.withValues(alpha: 0.14),
            width: audioActive ? 2.2 : 1.0,
          ),
        ),
        child: Stack(
          children: [
            Center(
              child: Padding(
                padding: const EdgeInsets.symmetric(horizontal: 16),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(
                      item.aspect == AspectProfile.portrait9x16
                          ? CupertinoIcons.device_phone_portrait
                          : CupertinoIcons.play_rectangle_fill,
                      size: 32,
                      color: Colors.white.withValues(alpha: 0.72),
                    ),
                    const SizedBox(height: 8),
                    Text(
                      item.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      textAlign: TextAlign.center,
                      style: const TextStyle(
                        color: Colors.white,
                        fontSize: 13,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    const SizedBox(height: 3),
                    Text(
                      '${item.creatorName} · ${item.platformId.toUpperCase()}',
                      style: TextStyle(
                        color: Colors.white.withValues(alpha: 0.65),
                        fontSize: 11,
                      ),
                    ),
                  ],
                ),
              ),
            ),
            Positioned(
              left: 10,
              top: 10,
              child: Container(
                padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 4),
                decoration: BoxDecoration(
                  color: audioActive
                      ? AppleHigTheme.accentBlue.withValues(alpha: 0.88)
                      : Colors.black.withValues(alpha: 0.55),
                  borderRadius: BorderRadius.circular(999),
                ),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(
                      audioActive
                          ? CupertinoIcons.speaker_2_fill
                          : CupertinoIcons.speaker_slash_fill,
                      size: 12,
                      color: Colors.white,
                    ),
                    const SizedBox(width: 4),
                    Text(
                      audioActive ? '当前声道' : '轻触切声',
                      style: const TextStyle(
                        color: Colors.white,
                        fontSize: 10,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ],
                ),
              ),
            ),
            Positioned(
              right: 6,
              top: 6,
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (index > 0 &&
                      _controller.layout == MultiViewLayout.focusSidebar)
                    _TileActionButton(
                      icon: CupertinoIcons.arrow_up_left_square,
                      tooltip: '设为主画面',
                      onTap: () => _controller.promoteToPrimary(index),
                    ),
                  _TileActionButton(
                    icon: CupertinoIcons.arrow_2_squarepath,
                    tooltip: '更换直播间',
                    onTap: () => _showRoomPicker(replaceIndex: index),
                  ),
                  _TileActionButton(
                    icon: CupertinoIcons.fullscreen,
                    tooltip: '全屏进入单路播放',
                    onTap: () => _openFullscreen(item),
                  ),
                  _TileActionButton(
                    icon: CupertinoIcons.xmark,
                    tooltip: '移除画面',
                    onTap: () => _controller.removeSlot(index),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }
}

class _TileActionButton extends StatelessWidget {
  const _TileActionButton({
    required this.icon,
    required this.tooltip,
    required this.onTap,
  });

  final IconData icon;
  final String tooltip;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return IconButton(
      visualDensity: VisualDensity.compact,
      tooltip: tooltip,
      icon: Container(
        padding: const EdgeInsets.all(5),
        decoration: BoxDecoration(
          color: Colors.black.withValues(alpha: 0.55),
          shape: BoxShape.circle,
        ),
        child: Icon(icon, size: 13, color: Colors.white),
      ),
      onPressed: onTap,
    );
  }
}
