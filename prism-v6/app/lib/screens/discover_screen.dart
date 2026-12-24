import 'package:flutter/material.dart';

import '../bridge/prism_core_client.dart';
import '../models/prism_models.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import '../widgets/cinema_stage_artwork.dart';

/// Editorial Discovery screen ("漫游 34 站") backed by live `PrismCoreClient`
/// `listPlatforms()` + `fetchPopular()` + `listAuthSessions()`, keeping smooth
/// procedural artwork fallback when offline or in preview tests.
class DiscoverScreen extends StatefulWidget {
  const DiscoverScreen({
    super.key,
    required this.onOpenRoom,
    required this.onSelectDomain,
    this.client,
    this.includePrivate = false,
    this.rooms = const [],
    this.onNotify,
    this.onOpenPassport,
    this.animateArtwork = true,
  });

  final ValueChanged<LiveCardItem> onOpenRoom;
  final ValueChanged<ContentDomainKind> onSelectDomain;
  final PrismCoreClient? client;
  final bool includePrivate;
  final List<LiveCardItem> rooms;
  final ValueChanged<String>? onNotify;
  final ValueChanged<String>? onOpenPassport;
  final bool animateArtwork;

  @override
  State<DiscoverScreen> createState() => _DiscoverScreenState();
}

class _DiscoverScreenState extends State<DiscoverScreen> {
  String _selectedPlatform = 'ALL';
  List<PlatformSummary> _platforms = const [];
  List<PluginRecordDto> _pluginPlatforms = const [];
  Set<String> _validAuthPlatforms = const {};
  List<LiveCardItem> _liveRooms = const [];
  bool _loading = false;
  String? _loadError;

  static const _quickPlatforms = [
    ('ALL', '精选'),
    ('bilibili', 'BILIBILI'),
    ('douyin', 'DOUYIN'),
    ('huya', 'HUYA'),
    ('douyu', 'DOUYU'),
    ('twitch', 'TWITCH'),
    ('niconico', 'NICONICO'),
    ('youtube', 'YOUTUBE'),
  ];

  static const _needsAuthHint = {'xiaohongshu', 'chzzk', 'fc2live', 'niconico'};

  static const _defaultPlatformMatrix = [
    PlatformSummary(id: 'bilibili', name: 'Bilibili'),
    PlatformSummary(id: 'douyin', name: '抖音'),
    PlatformSummary(id: 'huya', name: '虎牙'),
    PlatformSummary(id: 'douyu', name: '斗鱼'),
    PlatformSummary(id: 'kuaishou', name: '快手'),
    PlatformSummary(id: 'xiaohongshu', name: '小红书'),
    PlatformSummary(id: 'weibo', name: '微博'),
    PlatformSummary(id: 'yy', name: 'YY 直播'),
    PlatformSummary(id: 'cc', name: '网易CC直播'),
    PlatformSummary(id: 'acfun', name: 'AcFun'),
    PlatformSummary(id: 'inke', name: '映客'),
    PlatformSummary(id: 'kilakila', name: '克拉克拉'),
    PlatformSummary(id: 'missevan', name: '猫耳 FM'),
    PlatformSummary(id: 'jdlive', name: '京东直播'),
    PlatformSummary(id: 'kugoulive', name: '酷狗直播'),
    PlatformSummary(id: 'baidulive', name: '百度直播'),
    PlatformSummary(id: 'sixroom', name: '六间房'),
    PlatformSummary(id: 'looklive', name: 'LOOK 直播'),
    PlatformSummary(id: 'twitch', name: 'Twitch'),
    PlatformSummary(id: 'youtube', name: 'YouTube'),
    PlatformSummary(id: 'kick', name: 'Kick'),
    PlatformSummary(id: 'niconico', name: 'niconico'),
    PlatformSummary(id: 'soop', name: 'SOOP'),
    PlatformSummary(id: 'chzzk', name: 'CHZZK'),
    PlatformSummary(id: 'pandalive', name: 'PandaTV'),
    PlatformSummary(id: 'twitcasting', name: 'TwitCasting'),
    PlatformSummary(id: 'showroom', name: 'SHOWROOM'),
    PlatformSummary(id: 'seventeenlive', name: '17LIVE'),
    PlatformSummary(id: 'bigo', name: 'Bigo Live'),
    PlatformSummary(id: 'liveme', name: 'LiveMe'),
    PlatformSummary(id: 'tiktok', name: 'TikTok LIVE'),
    PlatformSummary(id: 'steambroadcast', name: 'Steam Broadcasts'),
    PlatformSummary(id: 'picarto', name: 'Picarto'),
    PlatformSummary(id: 'fc2live', name: 'FC2 Live'),
  ];

  @override
  void initState() {
    super.initState();
    _loadMetadata();
  }

  @override
  void didUpdateWidget(covariant DiscoverScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.client != widget.client ||
        oldWidget.includePrivate != widget.includePrivate) {
      _loadMetadata();
      if (_selectedPlatform != 'ALL') {
        _fetchPlatformRooms(_selectedPlatform);
      }
    }
  }

  Future<void> _loadMetadata() async {
    final c = widget.client;
    if (c == null) return;
    try {
      final list = await c.listPlatforms();
      List<PluginRecordDto> plugins = const [];
      try {
        plugins = await c.listPlugins(includePrivate: widget.includePrivate);
      } on Object {
        // Plugin store may be unavailable on preview targets.
      }
      Set<String> validAuth = const {};
      try {
        final sessions = await c.listAuthSessions();
        validAuth = sessions
            .where((s) => s.status == AuthSessionStatus.valid)
            .map((s) => s.platformId.toLowerCase())
            .toSet();
      } on Object {
        // Vault may not be configured on desktop/preview.
      }
      if (!mounted) return;
      setState(() {
        if (list.isNotEmpty) _platforms = list;
        _pluginPlatforms = plugins.where((p) => p.enabled).toList();
        _validAuthPlatforms = validAuth;
      });
    } on Object {
      // Keep default matrix metadata.
    }
  }

  LiveCardItem _summaryToCard(RoomSummary r) {
    final viewers = r.metadata['viewer_count'] ?? r.metadata['online'] ?? '';
    return LiveCardItem(
      platformId: r.platformId,
      roomId: r.roomId,
      platformLabel: r.platformId.toUpperCase(),
      title: r.title.isEmpty ? '${r.platformId}:${r.roomId}' : r.title,
      creatorName: r.creatorName.isEmpty ? r.roomId : r.creatorName,
      domain: ContentDomainKind.custom,
      aspect: AspectProfile.landscape16x9,
      isLive: r.isLive,
      viewerLabel: viewers.isEmpty ? 'LIVE' : viewers,
      specBadge: r.isLive ? '直播中' : '离线',
      coverUrl: r.coverUrl,
      isFollowed: false,
    );
  }

  Future<void> _fetchPlatformRooms(String platformId) async {
    if (platformId == 'ALL') {
      setState(() {
        _selectedPlatform = 'ALL';
        _liveRooms = const [];
        _loading = false;
        _loadError = null;
      });
      return;
    }

    setState(() {
      _selectedPlatform = platformId;
      _loading = true;
      _loadError = null;
    });

    final c = widget.client;
    if (c == null || c is StubPrismCoreClient) {
      setState(() => _loading = false);
      return;
    }

    try {
      final page = await c.fetchPopular(
        platformId,
        page: 1,
        pageSize: 20,
        includePrivate: widget.includePrivate,
        requestId: 'discover_popular',
      );
      if (!mounted || _selectedPlatform != platformId) return;
      setState(() {
        _liveRooms = page.rooms.map(_summaryToCard).toList();
        _loading = false;
      });
    } on AppErrorDto catch (e) {
      if (e.isCancelled || !mounted || _selectedPlatform != platformId) return;
      setState(() {
        _liveRooms = const [];
        _loading = false;
        _loadError = e.detail;
      });
    } on Object catch (e) {
      if (!mounted || _selectedPlatform != platformId) return;
      setState(() {
        _liveRooms = const [];
        _loading = false;
        _loadError = e.toString();
      });
    }
  }

  bool _isPlatformReady(String id) {
    if (_validAuthPlatforms.contains(id.toLowerCase())) return true;
    return !_needsAuthHint.contains(id.toLowerCase());
  }

  List<PlatformSummary> get _matrixItems {
    final base = _platforms.length >= 10 ? _platforms : _defaultPlatformMatrix;
    if (_pluginPlatforms.isEmpty) return base;
    final seen = base.map((e) => e.id.toLowerCase()).toSet();
    return [
      ...base,
      for (final pl in _pluginPlatforms)
        if (seen.add(pl.id.toLowerCase()))
          PlatformSummary(id: pl.id, name: pl.name),
    ];
  }

  void _openMatrixSheet() {
    final p = PrismPalette.of(context);
    final items = _matrixItems;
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
                              '全网 ${items.length} 站点矩阵',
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
                              '绿点表示免登或会话有效 · 琥珀点建议验证通行证',
                              maxLines: 2,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                color: p.textMuted,
                                fontSize: 12,
                              ),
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
                    child: GridView.builder(
                      shrinkWrap: true,
                      gridDelegate:
                          const SliverGridDelegateWithFixedCrossAxisCount(
                            crossAxisCount: 3,
                            crossAxisSpacing: 8,
                            mainAxisSpacing: 8,
                            childAspectRatio: 2.35,
                          ),
                      itemCount: items.length,
                      itemBuilder: (_, idx) {
                        final entry = items[idx];
                        final ready = _isPlatformReady(entry.id);
                        return ExpressivePressable(
                          pressedScale: 0.94,
                          onTap: () {
                            Navigator.of(ctx).pop();
                            _fetchPlatformRooms(entry.id);
                            widget.onNotify?.call('正在拉取 ${entry.name} 实时频道');
                          },
                          child: Container(
                            padding: const EdgeInsets.symmetric(horizontal: 10),
                            decoration: BoxDecoration(
                              color: p.pillIdleBg,
                              borderRadius: BorderRadius.circular(14),
                              border: Border.all(
                                color: _selectedPlatform == entry.id
                                    ? p.pillActiveBg
                                    : p.specularBorder,
                                width: _selectedPlatform == entry.id
                                    ? 1.2
                                    : 0.8,
                              ),
                            ),
                            child: Row(
                              children: [
                                Expanded(
                                  child: Text(
                                    entry.name,
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      color: p.textPrimary,
                                      fontSize: 12,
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
                                    color: ready ? p.okGreen : p.warnAmber,
                                  ),
                                ),
                              ],
                            ),
                          ),
                        );
                      },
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
    if (_liveRooms.isNotEmpty) return _liveRooms;
    if (_loading || _loadError != null) return const [];
    return widget.rooms
        .where(
          (r) => r.platformId.toLowerCase() == _selectedPlatform.toLowerCase(),
        )
        .toList();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final rooms = _filteredRooms;
    final topPad = MediaQuery.paddingOf(context).top;
    final count = _matrixItems.length;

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
                  '漫游 $count 站',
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
                    Icon(Icons.apps_rounded, size: 15, color: p.textPrimary),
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
                  onTap: () => _fetchPlatformRooms(plat.$1),
                  child: Container(
                    height: 34,
                    padding: const EdgeInsets.symmetric(horizontal: 15),
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: _selectedPlatform == plat.$1
                          ? p.pillActiveBg
                          : p.pillIdleBg,
                      borderRadius: BorderRadius.circular(
                        PrismTheme.pillRadius,
                      ),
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

        // Loading / Error / 2-column frameless poster grid
        if (_loading)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 48),
            child: Center(
              child: SizedBox(
                width: 24,
                height: 24,
                child: CircularProgressIndicator(
                  strokeWidth: 2,
                  color: p.textPrimary,
                ),
              ),
            ),
          )
        else if (_loadError != null)
          PrismOpticalSurface(
            padding: const EdgeInsets.all(20),
            child: Column(
              children: [
                Text(
                  '拉取 ${_selectedPlatform.toUpperCase()} 失败',
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 14.5,
                    fontWeight: FontWeight.w700,
                  ),
                ),
                const SizedBox(height: 6),
                Text(
                  _loadError!,
                  maxLines: 3,
                  overflow: TextOverflow.ellipsis,
                  textAlign: TextAlign.center,
                  style: TextStyle(color: p.textMuted, fontSize: 12),
                ),
                const SizedBox(height: 12),
                Row(
                  mainAxisAlignment: MainAxisAlignment.center,
                  children: [
                    ExpressivePressable(
                      onTap: () => _fetchPlatformRooms(_selectedPlatform),
                      child: Container(
                        height: 36,
                        padding: const EdgeInsets.symmetric(horizontal: 16),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: p.pillActiveBg,
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
                        ),
                        child: Text(
                          '重试',
                          style: TextStyle(
                            color: p.pillActiveFg,
                            fontSize: 12.5,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                      ),
                    ),
                    if (widget.onOpenPassport != null) ...[
                      const SizedBox(width: 8),
                      ExpressivePressable(
                        onTap: () => widget.onOpenPassport!(_selectedPlatform),
                        child: Container(
                          height: 36,
                          padding: const EdgeInsets.symmetric(horizontal: 14),
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: p.pillIdleBg,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Text(
                            '通行证验证',
                            style: TextStyle(
                              color: p.textPrimary,
                              fontSize: 12.5,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                      ),
                    ],
                  ],
                ),
              ],
            ),
          )
        else if (rooms.isEmpty)
          Padding(
            padding: const EdgeInsets.symmetric(vertical: 42),
            child: Center(
              child: Text(
                '该站点暂无在播频道，可在顶部搜索框直接输入房间号或链接',
                textAlign: TextAlign.center,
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
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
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
    final veiled = item.contentRating == ContentRating.nsfw;
    final cover = item.coverUrl;
    return ExpressivePressable(
      onTap: onTap,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(24),
        child: Stack(
          fit: StackFit.expand,
          children: [
            if (!veiled && cover != null && cover.startsWith('https://'))
              Image.network(
                cover,
                fit: BoxFit.cover,
                frameBuilder: (_, child, frame, __) => frame == null
                    ? CinemaStageArtwork(
                        scene: item.resolvedScene,
                        animate: animate,
                      )
                    : child,
                errorBuilder: (_, __, ___) => CinemaStageArtwork(
                  scene: item.resolvedScene,
                  animate: animate,
                ),
              )
            else
              CinemaStageArtwork(
                scene: item.resolvedScene,
                animate: animate,
                pixelVeil: veiled,
              ),
            DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: [
                    Colors.black.withValues(alpha: 0.24),
                    Colors.transparent,
                    Colors.black.withValues(alpha: 0.86),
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
                      Flexible(
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 7,
                            vertical: 2.5,
                          ),
                          decoration: BoxDecoration(
                            color: Colors.black.withValues(alpha: 0.56),
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Text(
                            item.viewerLabel.isEmpty
                                ? 'LIVE'
                                : item.viewerLabel,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(
                              color: Colors.white,
                              fontSize: 11,
                              fontWeight: FontWeight.w600,
                              fontFeatures: PrismTheme.tabularFeatures,
                            ),
                          ),
                        ),
                      ),
                      const SizedBox(width: 4),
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
