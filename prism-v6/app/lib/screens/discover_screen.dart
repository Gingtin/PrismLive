import 'package:flutter/material.dart';

import '../models/prism_models.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import '../widgets/cinema_stage_artwork.dart';

/// Editorial Discovery screen ("漫游 34 站") featuring a 7:5 asymmetric curated
/// Bento showcase, monochrome platform pills, 34-platform Bento matrix sheet,
/// and a 2-column frameless poster grid.
class DiscoverScreen extends StatefulWidget {
  const DiscoverScreen({
    super.key,
    required this.onOpenRoom,
    required this.onSelectDomain,
    this.rooms = const [],
    this.onNotify,
    this.onOpenPassport,
    this.animateArtwork = true,
  });

  final ValueChanged<LiveCardItem> onOpenRoom;
  final ValueChanged<ContentDomainKind> onSelectDomain;
  final List<LiveCardItem> rooms;
  final ValueChanged<String>? onNotify;
  final ValueChanged<String>? onOpenPassport;
  final bool animateArtwork;

  @override
  State<DiscoverScreen> createState() => _DiscoverScreenState();
}

class _DiscoverScreenState extends State<DiscoverScreen> {
  String _selectedPlatform = 'ALL';

  static const _quickPlatforms = [
    ('ALL', '精选'),
    ('bilibili', 'BILIBILI'),
    ('douyin', 'DOUYIN'),
    ('huya', 'HUYA'),
    ('twitch', 'TWITCH'),
    ('niconico', 'NICONICO'),
    ('youtube', 'YOUTUBE'),
  ];

  // Full 34 native platforms grouped cleanly for the matrix bottom sheet.
  static const _matrixGroups = [
    (
      '国内主流与弹幕',
      [
        ('Bilibili', true),
        ('抖音', true),
        ('虎牙', true),
        ('斗鱼', true),
        ('快手', true),
        ('小红书', false),
        ('微博', true),
        ('YY 直播', true),
        ('CC 直播', true),
        ('AcFun', true),
        ('映客', true),
        ('克拉克拉', true),
        ('猫耳 FM', true),
        ('京东直播', true),
        ('酷狗直播', true),
        ('百度直播', true),
        ('六间房', true),
        ('LOOK 直播', true),
      ],
    ),
    (
      '海外综合与舞台',
      [
        ('Twitch', true),
        ('YouTube', true),
        ('Kick', true),
        ('Niconico', true),
        ('SOOP', true),
        ('CHZZK', false),
        ('PandaLive', true),
        ('TwitCasting', true),
        ('SHOWROOM', true),
        ('17LIVE', true),
        ('Bigo Live', true),
        ('LiveMe', true),
        ('TikTok', true),
        ('Steam 广播', true),
        ('Picarto', true),
        ('自定义扩展', true),
      ],
    ),
  ];

  void _openMatrixSheet() {
    final p = PrismPalette.of(context);
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
          child: PrismOpticalSurface(
            color: p.sheet,
            radius: PrismTheme.sheetRadius,
            elevatedShadow: true,
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
            child: ConstrainedBox(
              constraints: BoxConstraints(
                maxHeight: MediaQuery.sizeOf(ctx).height * 0.72,
              ),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Center(
                    child: Container(
                      width: 38,
                      height: 4,
                      decoration: BoxDecoration(
                        color: p.textMuted.withValues(alpha: 0.35),
                        borderRadius: BorderRadius.circular(99),
                      ),
                    ),
                  ),
                  const SizedBox(height: 16),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Expanded(
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              '全网 34 站点矩阵',
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                color: p.textPrimary,
                                fontSize: 17,
                                fontWeight: FontWeight.w700,
                              ),
                            ),
                            const SizedBox(height: 2),
                            Text(
                              '绿点表示免登或会话有效 · 琥珀点需验证通行证',
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(color: p.textMuted, fontSize: 12),
                            ),
                          ],
                        ),
                      ),
                      const SizedBox(width: 8),
                      TextButton(
                        onPressed: () => Navigator.of(ctx).pop(),
                        child: Text(
                          '收起',
                          style: TextStyle(
                            color: p.textMuted,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                    ],
                  ),
                  const SizedBox(height: 12),
                  Flexible(
                    child: ListView(
                      shrinkWrap: true,
                      children: [
                        for (final group in _matrixGroups) ...[
                          Padding(
                            padding: const EdgeInsets.only(top: 6, bottom: 8),
                            child: Text(
                              group.$1,
                              style: TextStyle(
                                color: p.textMuted,
                                fontSize: 12,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                          GridView.builder(
                            shrinkWrap: true,
                            physics: const NeverScrollableScrollPhysics(),
                            gridDelegate:
                                const SliverGridDelegateWithFixedCrossAxisCount(
                              crossAxisCount: 3,
                              crossAxisSpacing: 8,
                              mainAxisSpacing: 8,
                              childAspectRatio: 2.35,
                            ),
                            itemCount: group.$2.length,
                            itemBuilder: (_, idx) {
                              final entry = group.$2[idx];
                              return ExpressivePressable(
                                pressedScale: 0.94,
                                onTap: () {
                                  Navigator.of(ctx).pop();
                                  if (!entry.$2 && widget.onOpenPassport != null) {
                                    widget.onOpenPassport!(entry.$1);
                                  } else {
                                    widget.onNotify?.call('已切换至 ${entry.$1}');
                                  }
                                },
                                child: Container(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 10,
                                  ),
                                  decoration: BoxDecoration(
                                    color: p.pillIdleBg,
                                    borderRadius: BorderRadius.circular(14),
                                    border: Border.all(
                                      color: p.specularBorder,
                                      width: 0.8,
                                    ),
                                  ),
                                  child: Row(
                                    children: [
                                      Expanded(
                                        child: Text(
                                          entry.$1,
                                          maxLines: 1,
                                          overflow: TextOverflow.ellipsis,
                                          style: TextStyle(
                                            color: p.textPrimary,
                                            fontSize: 12.5,
                                            fontWeight: FontWeight.w600,
                                          ),
                                        ),
                                      ),
                                      const SizedBox(width: 4),
                                      Container(
                                        width: 6.5,
                                        height: 6.5,
                                        decoration: BoxDecoration(
                                          shape: BoxShape.circle,
                                          color: entry.$2
                                              ? p.okGreen
                                              : p.warnAmber,
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                              );
                            },
                          ),
                          const SizedBox(height: 10),
                        ],
                      ],
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  List<LiveCardItem> get _filteredRooms {
    if (_selectedPlatform == 'ALL') return widget.rooms;
    return widget.rooms
        .where(
          (r) =>
              r.platformId.toLowerCase() == _selectedPlatform.toLowerCase(),
        )
        .toList();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final rooms = _filteredRooms;
    final topPad = MediaQuery.paddingOf(context).top;

    return ListView(
      key: const PageStorageKey<String>('discover_v3_scroll'),
      padding: EdgeInsets.fromLTRB(16, topPad + 16, 16, 168),
      children: [
        // Editorial header
        Row(
          crossAxisAlignment: CrossAxisAlignment.end,
          mainAxisAlignment: MainAxisAlignment.spaceBetween,
          children: [
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  'DISCOVERY',
                  style: TextStyle(
                    color: p.textMuted,
                    fontSize: 11,
                    fontWeight: FontWeight.w700,
                    letterSpacing: 1.6,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  '漫游 34 站',
                  style: Theme.of(context).textTheme.headlineMedium,
                ),
              ],
            ),
            ExpressivePressable(
              pressedScale: 0.94,
              onTap: _openMatrixSheet,
              child: Container(
                height: 36,
                padding: const EdgeInsets.symmetric(horizontal: 14),
                decoration: BoxDecoration(
                  color: p.pillIdleBg,
                  borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
                  border: Border.all(color: p.specularBorder),
                ),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(
                      Icons.apps_rounded,
                      size: 15,
                      color: p.textPrimary,
                    ),
                    const SizedBox(width: 6),
                    Text(
                      '全网矩阵',
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 12.5,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ],
                ),
              ),
            ),
          ],
        ),
        const SizedBox(height: 18),

        // 7:5 Asymmetric Curated Bento Showcase
        SizedBox(
          height: 184,
          child: Row(
            children: [
              Expanded(
                flex: 7,
                child: _BentoFeatureTile(
                  scene: ArtworkScene.verticalSilk,
                  badge: '9:16 竖屏剧场',
                  trailingBadge: '60fps',
                  title: '现代舞与街头直拍',
                  subtitle: '全屏无黑边 · 上下滑秒切',
                  animate: widget.animateArtwork,
                  onTap: () =>
                      widget.onSelectDomain(ContentDomainKind.danceStage),
                ),
              ),
              const SizedBox(width: 12),
              Expanded(
                flex: 5,
                child: Column(
                  children: [
                    Expanded(
                      child: _BentoFeatureTile(
                        scene: ArtworkScene.alpineRail,
                        badge: '慢直播',
                        title: '24h 极光与铁道',
                        compact: true,
                        animate: widget.animateArtwork,
                        onTap: () =>
                            widget.onSelectDomain(ContentDomainKind.slowLive),
                      ),
                    ),
                    const SizedBox(height: 12),
                    Expanded(
                      child: _BentoFeatureTile(
                        scene: ArtworkScene.vinylSpotlight,
                        badge: 'Hi-Fi 现场',
                        title: '深夜黑胶弹唱',
                        compact: true,
                        animate: widget.animateArtwork,
                        onTap: () => widget.onSelectDomain(
                          ContentDomainKind.musicPerformance,
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),
        const SizedBox(height: 18),

        // Monochrome platform pills
        SingleChildScrollView(
          scrollDirection: Axis.horizontal,
          child: Row(
            children: [
              for (final plat in _quickPlatforms) ...[
                ExpressivePressable(
                  pressedScale: 0.94,
                  onTap: () => setState(() => _selectedPlatform = plat.$1),
                  child: Container(
                    height: 34,
                    padding: const EdgeInsets.symmetric(horizontal: 15),
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: _selectedPlatform == plat.$1
                          ? p.pillActiveBg
                          : p.pillIdleBg,
                      borderRadius:
                          BorderRadius.circular(PrismTheme.pillRadius),
                    ),
                    child: Text(
                      plat.$2,
                      style: TextStyle(
                        color: _selectedPlatform == plat.$1
                            ? p.pillActiveFg
                            : p.pillIdleFg,
                        fontSize: 12,
                        fontWeight: FontWeight.w700,
                        letterSpacing: 0.4,
                      ),
                    ),
                  ),
                ),
                const SizedBox(width: 8),
              ],
            ],
          ),
        ),
        const SizedBox(height: 16),

        // 2-column frameless poster grid
        if (rooms.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 42),
            child: Center(
              child: Text(
                '该站点暂无缓存频道，点击右上角「全网矩阵」切换',
                style: TextStyle(color: p.textMuted, fontSize: 13),
              ),
            ),
          )
        else
          GridView.builder(
            shrinkWrap: true,
            physics: const NeverScrollableScrollPhysics(),
            gridDelegate: const SliverGridDelegateWithFixedCrossAxisCount(
              crossAxisCount: 2,
              crossAxisSpacing: 12,
              mainAxisSpacing: 12,
              childAspectRatio: 0.94,
            ),
            itemCount: rooms.length,
            itemBuilder: (context, index) {
              final item = rooms[index];
              return _PosterTile(
                item: item,
                animate: widget.animateArtwork,
                onTap: () => widget.onOpenRoom(item),
              );
            },
          ),
      ],
    );
  }
}

class _BentoFeatureTile extends StatelessWidget {
  const _BentoFeatureTile({
    required this.scene,
    required this.badge,
    required this.title,
    required this.onTap,
    this.trailingBadge,
    this.subtitle,
    this.compact = false,
    this.animate = true,
  });

  final ArtworkScene scene;
  final String badge;
  final String? trailingBadge;
  final String title;
  final String? subtitle;
  final bool compact;
  final bool animate;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final radius = compact ? 22.0 : 26.0;
    return ExpressivePressable(
      onTap: onTap,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(radius),
        child: Stack(
          fit: StackFit.expand,
          children: [
            CinemaStageArtwork(scene: scene, animate: animate),
            DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: [
                    Colors.black.withValues(alpha: 0.16),
                    Colors.black.withValues(alpha: 0.72),
                  ],
                ),
              ),
            ),
            Positioned.fill(
              child: DecoratedBox(
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(radius),
                  border: Border.all(
                    color: Colors.white.withValues(alpha: 0.12),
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
                            horizontal: 8,
                            vertical: 3,
                          ),
                          decoration: BoxDecoration(
                            color: Colors.white.withValues(alpha: 0.16),
                            borderRadius:
                                BorderRadius.circular(PrismTheme.pillRadius),
                          ),
                          child: Text(
                            badge,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(
                              color: Colors.white,
                              fontSize: 11,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                      ),
                      if (trailingBadge != null)
                        Text(
                          trailingBadge!,
                          style: const TextStyle(
                            color: Color(0xCCFFFFFF),
                            fontSize: 11,
                            fontWeight: FontWeight.w600,
                            fontFeatures: PrismTheme.tabularFeatures,
                          ),
                        ),
                    ],
                  ),
                  Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        title,
                        maxLines: compact ? 2 : 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: Colors.white,
                          fontSize: compact ? 13.5 : 16.5,
                          fontWeight: FontWeight.w700,
                          height: 1.2,
                        ),
                      ),
                      if (subtitle != null) ...[
                        const SizedBox(height: 3),
                        Text(
                          subtitle!,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(
                            color: Color(0xB8FFFFFF),
                            fontSize: 12,
                          ),
                        ),
                      ],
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

class _PosterTile extends StatelessWidget {
  const _PosterTile({
    required this.item,
    required this.onTap,
    required this.animate,
  });

  final LiveCardItem item;
  final VoidCallback onTap;
  final bool animate;

  @override
  Widget build(BuildContext context) {
    return ExpressivePressable(
      onTap: onTap,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(24),
        child: Stack(
          fit: StackFit.expand,
          children: [
            CinemaStageArtwork(
              scene: item.resolvedScene,
              animate: animate,
              pixelVeil: item.contentRating == ContentRating.nsfw,
            ),
            DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: [
                    Colors.black.withValues(alpha: 0.22),
                    Colors.transparent,
                    Colors.black.withValues(alpha: 0.84),
                  ],
                ),
              ),
            ),
            Positioned.fill(
              child: DecoratedBox(
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(24),
                  border: Border.all(
                    color: Colors.white.withValues(alpha: 0.10),
                  ),
                ),
              ),
            ),
            Padding(
              padding: const EdgeInsets.all(12),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 7,
                          vertical: 2.5,
                        ),
                        decoration: BoxDecoration(
                          color: Colors.black.withValues(alpha: 0.52),
                          borderRadius:
                              BorderRadius.circular(PrismTheme.pillRadius),
                        ),
                        child: Text(
                          item.viewerLabel.isEmpty ? 'LIVE' : item.viewerLabel,
                          style: const TextStyle(
                            color: Colors.white,
                            fontSize: 11,
                            fontWeight: FontWeight.w600,
                            fontFeatures: PrismTheme.tabularFeatures,
                          ),
                        ),
                      ),
                      Text(
                        item.displayPlatform,
                        style: const TextStyle(
                          color: Color(0xCCFFFFFF),
                          fontSize: 10.5,
                          fontWeight: FontWeight.w700,
                          letterSpacing: 0.4,
                        ),
                      ),
                    ],
                  ),
                  Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        item.title,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          color: Colors.white,
                          fontSize: 13,
                          fontWeight: FontWeight.w700,
                          height: 1.25,
                        ),
                      ),
                      const SizedBox(height: 3),
                      Text(
                        item.creatorName,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          color: Color(0xB8FFFFFF),
                          fontSize: 11.5,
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
