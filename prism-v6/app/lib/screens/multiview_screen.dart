import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../models/prism_models.dart';
import '../state/multiview_controller.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import '../widgets/cinema_stage_artwork.dart';

/// Android handheld-friendly `1 + 2` Director Multi-Stage:
/// - Portrait (`< 600dp`): 1 large audible main stage + 2–3 muted sub-stages;
///   tap any sub-stage to spring-swap/promote it into the main audible slot.
/// - Landscape / Tablet (`>= 600dp`): 7:3 focus wall or 2x2 grid.
class MultiViewDirectorBody extends StatelessWidget {
  const MultiViewDirectorBody({
    super.key,
    required this.controller,
    this.availableRooms = const [],
    this.onPromoteNotify,
    this.onAddRoom,
    this.animateArtwork = true,
  });

  final MultiViewController controller;
  final List<LiveCardItem> availableRooms;
  final ValueChanged<String>? onPromoteNotify;
  final VoidCallback? onAddRoom;
  final bool animateArtwork;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: controller,
      builder: (context, _) {
        final slots = controller.slots;
        if (slots.isEmpty) {
          return Center(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                const Icon(
                  Icons.grid_view_rounded,
                  size: 40,
                  color: Color(0x80FFFFFF),
                ),
                const SizedBox(height: 12),
                const Text(
                  '尚未添加同屏机位',
                  style: TextStyle(
                    color: Colors.white,
                    fontSize: 15,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                if (onAddRoom != null) ...[
                  const SizedBox(height: 14),
                  ExpressivePressable(
                    onTap: onAddRoom,
                    child: Container(
                      height: 38,
                      padding: const EdgeInsets.symmetric(horizontal: 18),
                      decoration: BoxDecoration(
                        color: Colors.white,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: const Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Icon(
                            Icons.add_rounded,
                            size: 17,
                            color: Colors.black,
                          ),
                          SizedBox(width: 4),
                          Text(
                            '添加机位',
                            style: TextStyle(
                              color: Colors.black,
                              fontSize: 13,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                ],
              ],
            ),
          );
        }

        return LayoutBuilder(
          builder: (context, constraints) {
            final isWide = constraints.maxWidth >= 600;
            final main = slots[0];
            final subs = slots.length > 1 ? slots.sublist(1) : <LiveCardItem>[];

            if (isWide) {
              if (controller.layout == MultiViewLayout.quad || subs.isEmpty) {
                return GridView.builder(
                  padding: const EdgeInsets.all(14),
                  gridDelegate: SliverGridDelegateWithFixedCrossAxisCount(
                    crossAxisCount: slots.length == 1 ? 1 : 2,
                    crossAxisSpacing: 12,
                    mainAxisSpacing: 12,
                    childAspectRatio: 16 / 9,
                  ),
                  itemCount: slots.length,
                  itemBuilder: (_, idx) => _DirectorTile(
                    item: slots[idx],
                    isMain: controller.isSlotAudioActive(idx),
                    animate: animateArtwork,
                    onTap: () {
                      controller.selectAudioFocus(idx);
                      onPromoteNotify?.call('已切换主声源：${slots[idx].creatorName}');
                    },
                  ),
                );
              }
              return Padding(
                padding: const EdgeInsets.all(14),
                child: Row(
                  children: [
                    Expanded(
                      flex: 7,
                      child: _DirectorTile(
                        item: main,
                        isMain: true,
                        animate: animateArtwork,
                        onTap: () => controller.selectAudioFocus(0),
                      ),
                    ),
                    const SizedBox(width: 12),
                    Expanded(
                      flex: 3,
                      child: Column(
                        children: [
                          for (var i = 0; i < subs.length; i++) ...[
                            if (i > 0) const SizedBox(height: 12),
                            Expanded(
                              child: _DirectorTile(
                                item: subs[i],
                                isMain: false,
                                compact: true,
                                animate: animateArtwork,
                                onTap: () {
                                  HapticFeedback.selectionClick();
                                  controller.promoteToPrimary(i + 1);
                                  onPromoteNotify?.call(
                                    '已弹性切换主舞台：${subs[i].creatorName}',
                                  );
                                },
                              ),
                            ),
                          ],
                        ],
                      ),
                    ),
                  ],
                ),
              );
            }

            // Android Portrait: 1 Large Audible Main Stage + Sub-Stage Grid
            return ListView(
              padding: const EdgeInsets.fromLTRB(16, 8, 16, 28),
              children: [
                Row(
                  mainAxisAlignment: MainAxisAlignment.spaceBetween,
                  children: [
                    const Text(
                      '1 + N 导播主副同屏',
                      style: TextStyle(
                        color: Colors.white,
                        fontSize: 13,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                    Text(
                      '轻点副机位即可切换主声源',
                      style: TextStyle(
                        color: Colors.white.withValues(alpha: 0.60),
                        fontSize: 12,
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 12),
                SizedBox(
                  height: 238,
                  child: AnimatedSwitcher(
                    duration: const Duration(milliseconds: 240),
                    switchInCurve: Curves.easeOutCubic,
                    child: _DirectorTile(
                      key: ValueKey('main_${main.platformId}_${main.roomId}'),
                      item: main,
                      isMain: true,
                      animate: animateArtwork,
                      onTap: () => controller.selectAudioFocus(0),
                    ),
                  ),
                ),
                if (subs.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  GridView.builder(
                    shrinkWrap: true,
                    physics: const NeverScrollableScrollPhysics(),
                    gridDelegate:
                        const SliverGridDelegateWithFixedCrossAxisCount(
                          crossAxisCount: 2,
                          crossAxisSpacing: 12,
                          mainAxisSpacing: 12,
                          childAspectRatio: 1.08,
                        ),
                    itemCount: subs.length,
                    itemBuilder: (_, idx) {
                      final sub = subs[idx];
                      return _DirectorTile(
                        key: ValueKey('sub_${sub.platformId}_${sub.roomId}'),
                        item: sub,
                        isMain: false,
                        compact: true,
                        animate: animateArtwork,
                        onTap: () {
                          HapticFeedback.selectionClick();
                          controller.promoteToPrimary(idx + 1);
                          onPromoteNotify?.call('已弹性切换主舞台：${sub.creatorName}');
                        },
                      );
                    },
                  ),
                ],
                const SizedBox(height: 14),
                Container(
                  padding: const EdgeInsets.all(14),
                  decoration: BoxDecoration(
                    color: Colors.white.withValues(alpha: 0.06),
                    borderRadius: BorderRadius.circular(18),
                    border: Border.all(
                      color: Colors.white.withValues(alpha: 0.09),
                    ),
                  ),
                  child: Text(
                    '竖屏采用「1 主舞台出声 + 副机位静音同播」，避免四宫格过小看不清细节；横屏时自动展开为 7:3 导播墙。',
                    style: TextStyle(
                      color: Colors.white.withValues(alpha: 0.68),
                      fontSize: 12,
                      height: 1.45,
                    ),
                  ),
                ),
              ],
            );
          },
        );
      },
    );
  }
}

/// Standalone route wrapper preserving backward-compatible constructor.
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

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      backgroundColor: const Color(0xFF050507),
      appBar: AppBar(
        backgroundColor: const Color(0xFF050507),
        foregroundColor: Colors.white,
        title: ListenableBuilder(
          listenable: _controller,
          builder: (_, __) => Text(
            '多画面导播 · ${_controller.slots.length}/4',
            style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w700),
          ),
        ),
        actions: [
          ListenableBuilder(
            listenable: _controller,
            builder: (_, __) => IconButton(
              tooltip: _controller.allMuted ? '取消全部静音' : '全部静音',
              icon: Icon(
                _controller.allMuted
                    ? Icons.volume_off_rounded
                    : Icons.volume_up_rounded,
              ),
              onPressed: _controller.toggleAllMuted,
            ),
          ),
        ],
      ),
      body: SafeArea(
        child: MultiViewDirectorBody(
          controller: _controller,
          availableRooms: widget.availableRooms,
        ),
      ),
    );
  }
}

class _DirectorTile extends StatelessWidget {
  const _DirectorTile({
    super.key,
    required this.item,
    required this.isMain,
    required this.onTap,
    this.compact = false,
    this.animate = true,
  });

  final LiveCardItem item;
  final bool isMain;
  final VoidCallback onTap;
  final bool compact;
  final bool animate;

  @override
  Widget build(BuildContext context) {
    final radius = isMain ? 28.0 : 22.0;
    return ExpressivePressable(
      onTap: onTap,
      pressedScale: 0.96,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(radius),
        child: Stack(
          fit: StackFit.expand,
          children: [
            if (item.coverUrl != null &&
                item.coverUrl!.startsWith('http') &&
                item.contentRating != ContentRating.nsfw)
              Image.network(
                item.coverUrl!,
                fit: BoxFit.cover,
                frameBuilder: (_, child, frame, wasSync) =>
                    wasSync || frame != null
                    ? child
                    : CinemaStageArtwork(
                        scene: item.resolvedScene,
                        animate: animate,
                      ),
                errorBuilder: (_, __, ___) => CinemaStageArtwork(
                  scene: item.resolvedScene,
                  animate: animate,
                ),
              )
            else
              CinemaStageArtwork(scene: item.resolvedScene, animate: animate),
            DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: [
                    Colors.black.withValues(alpha: 0.25),
                    Colors.black.withValues(alpha: 0.78),
                  ],
                ),
              ),
            ),
            Positioned.fill(
              child: DecoratedBox(
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(radius),
                  border: Border.all(
                    color: isMain
                        ? Colors.white.withValues(alpha: 0.65)
                        : Colors.white.withValues(alpha: 0.14),
                    width: isMain ? 1.6 : 1.0,
                  ),
                ),
              ),
            ),
            Padding(
              padding: EdgeInsets.all(compact ? 12 : 16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Flexible(
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 10,
                            vertical: 4,
                          ),
                          decoration: BoxDecoration(
                            color: isMain
                                ? Colors.white
                                : Colors.black.withValues(alpha: 0.56),
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Text(
                            isMain ? '主声源 · ${item.creatorName}' : '静音机位',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              color: isMain ? Colors.black : Colors.white70,
                              fontSize: 11.5,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                      ),
                      if (isMain)
                        Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 8,
                            vertical: 4,
                          ),
                          decoration: BoxDecoration(
                            color: Colors.black.withValues(alpha: 0.52),
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: const Text(
                            '60fps 硬解',
                            style: TextStyle(
                              color: Colors.white,
                              fontSize: 11,
                              fontWeight: FontWeight.w600,
                              fontFeatures: PrismTheme.tabularFeatures,
                            ),
                          ),
                        )
                      else
                        Container(
                          width: 26,
                          height: 26,
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: Colors.black.withValues(alpha: 0.48),
                            shape: BoxShape.circle,
                          ),
                          child: const Icon(
                            Icons.north_east_rounded,
                            size: 14,
                            color: Colors.white,
                          ),
                        ),
                    ],
                  ),
                  Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        compact ? item.creatorName : item.title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: Colors.white,
                          fontSize: compact ? 13 : 16,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        compact
                            ? item.title
                            : '${item.displayPlatform} · ${item.viewerLabel}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          color: Color(0xB8FFFFFF),
                          fontSize: 12,
                          fontFeatures: PrismTheme.tabularFeatures,
                        ),
                      ),
                    ],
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
