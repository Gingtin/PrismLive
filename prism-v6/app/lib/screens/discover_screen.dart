import 'dart:async';

import 'package:flutter/material.dart';

import '../bridge/prism_core_client.dart';
import '../models/prism_models.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import '../widgets/cinema_stage_artwork.dart';

/// Editorial Discovery screen ("漫游 34 站") backed by live `PrismCoreClient`
/// `listPlatforms()` + paginated `fetchPopular()` + `listAuthSessions()`,
/// pull-to-refresh, scroll-driven load-more pagination, domain filtering, and
/// request cancellation across rapid platform switches.
class DiscoverScreen extends StatefulWidget {
  const DiscoverScreen({
    super.key,
    required this.onOpenRoom,
    required this.onSelectDomain,
    this.client,
    this.includePrivate = false,
    this.isTvMode = false,
    this.vaultRevision = 0,
    this.rooms = const [],
    this.followedKeys = const <String>{},
    this.onToggleFollow,
    this.onNotify,
    this.onOpenPassport,
    this.animateArtwork = true,
  });

  final ValueChanged<LiveCardItem> onOpenRoom;
  final ValueChanged<ContentDomainKind> onSelectDomain;
  final PrismCoreClient? client;
  final bool includePrivate;
  final bool isTvMode;
  final int vaultRevision;
  final List<LiveCardItem> rooms;
  final Set<String> followedKeys;
  final ValueChanged<LiveCardItem>? onToggleFollow;
  final ValueChanged<String>? onNotify;
  final ValueChanged<String>? onOpenPassport;
  final bool animateArtwork;

  @override
  State<DiscoverScreen> createState() => _DiscoverScreenState();
}

class _DiscoverScreenState extends State<DiscoverScreen> {
  final ScrollController _scrollController = ScrollController();

  String _selectedPlatform = 'ALL';
  ContentDomainKind? _selectedDomain;
  List<PlatformSummary> _platforms = const [];
  List<PluginRecordDto> _pluginPlatforms = const [];
  Set<String> _validAuthPlatforms = const {};
  List<LiveCardItem> _liveRooms = const [];
  List<LiveCardItem> _domainSearchRooms = const [];
  bool _domainLoading = false;
  String? _domainError;
  int _domainPage = 1;
  bool _domainHasMore = false;
  int _domainEpoch = 0;
  String? _domainRequestId;

  int _page = 1;
  bool _hasMore = false;
  bool _loading = false;
  bool _loadingMore = false;
  String? _loadError;
  String? _loadMoreError;
  String? _activeRequestId;
  int _fetchEpoch = 0;

  static const _aggregatedPopularPlatforms = [
    'bilibili',
    'douyu',
    'huya',
    'douyin',
  ];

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

  bool get _hasLiveClient =>
      widget.client != null && widget.client.runtimeType != StubPrismCoreClient;

  @override
  void initState() {
    super.initState();
    _scrollController.addListener(_onScroll);
    _loadMetadata();
    if (_hasLiveClient) {
      unawaited(_fetchPlatformRooms(_selectedPlatform));
    }
  }

  @override
  void didUpdateWidget(covariant DiscoverScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.client != widget.client ||
        oldWidget.includePrivate != widget.includePrivate ||
        oldWidget.isTvMode != widget.isTvMode) {
      _loadMetadata();
      if (_hasLiveClient) {
        unawaited(_fetchPlatformRooms(_selectedPlatform));
        if (_selectedDomain != null) {
          unawaited(
            _fetchDomainShowcaseRooms(_selectedDomain!, resetPage: true),
          );
        }
      }
    } else if (oldWidget.vaultRevision != widget.vaultRevision) {
      _loadMetadata();
    }
  }

  @override
  void dispose() {
    final reqId = _activeRequestId;
    if (reqId != null) {
      unawaited(widget.client?.cancelRequest(reqId));
    }
    final domReqId = _domainRequestId;
    if (domReqId != null) {
      unawaited(widget.client?.cancelRequest(domReqId));
    }
    _scrollController.removeListener(_onScroll);
    _scrollController.dispose();
    super.dispose();
  }

  void _onScroll() {
    if (!_scrollController.hasClients) return;
    final pos = _scrollController.position;
    if (pos.pixels >= pos.maxScrollExtent - 240) {
      if (_selectedDomain != null) {
        if (_domainHasMore && !_domainLoading && _domainError == null) {
          unawaited(
            _fetchDomainShowcaseRooms(_selectedDomain!, resetPage: false),
          );
        }
        return;
      }
      if (_hasMore && !_loading && !_loadingMore && _loadMoreError == null) {
        unawaited(_loadMoreRooms());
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
        // Vault may not be configured on preview targets.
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
    final rawCount = r.viewerCount;
    final rawLabel = r.metadata['viewer_count'] ?? r.metadata['online'] ?? '';
    final formatted = rawCount > 0 ? formatViewerCount(rawCount) : rawLabel;
    final effAspect = r.aspect == AspectProfile.auto
        ? (r.platformId == 'douyin' || r.platformId == 'tiktok'
              ? AspectProfile.portrait9x16
              : AspectProfile.landscape16x9)
        : r.aspect;
    return LiveCardItem(
      platformId: r.platformId,
      roomId: r.roomId,
      platformLabel: r.platformId.toUpperCase(),
      title: r.title.isEmpty ? '${r.platformId}:${r.roomId}' : r.title,
      creatorName: r.creatorName.isEmpty ? r.roomId : r.creatorName,
      domain: r.domain,
      aspect: effAspect,
      contentRating: r.contentRating,
      isLive: r.isLive,
      viewerLabel: formatted.isEmpty ? 'LIVE' : formatted,
      specBadge: r.isLive ? '原画直连' : '离线',
      coverUrl: r.coverUrl,
      isFollowed: false,
    );
  }

  Future<({List<LiveCardItem> items, bool hasMore})> _pullPage(
    PrismCoreClient c,
    String platformId,
    int page,
    String reqId,
  ) async {
    if (platformId == 'ALL') {
      Object? lastErr;
      var anySuccess = false;
      var anyHasMore = false;
      final pages = await Future.wait(
        _aggregatedPopularPlatforms.map((pid) async {
          try {
            final res = await c.fetchPopular(
              pid,
              page: page,
              pageSize: 10,
              includePrivate: widget.includePrivate,
              requestId: '${reqId}_$pid',
            );
            anySuccess = true;
            if (res.hasMore) anyHasMore = true;
            return res.rooms;
          } on Object catch (e) {
            lastErr = e;
            return const <RoomSummary>[];
          }
        }),
      );
      if (!anySuccess && lastErr != null) {
        throw lastErr!;
      }
      final interleaved = <LiveCardItem>[];
      final maxLen = pages.fold<int>(
        0,
        (acc, list) => list.length > acc ? list.length : acc,
      );
      final seen = <String>{};
      for (var i = 0; i < maxLen; i++) {
        for (final list in pages) {
          if (i < list.length) {
            final card = _summaryToCard(list[i]);
            if (seen.add(card.roomKey)) {
              interleaved.add(card);
            }
          }
        }
      }
      return (items: interleaved, hasMore: anyHasMore);
    }

    final res = await c.fetchPopular(
      platformId,
      page: page,
      pageSize: 20,
      includePrivate: widget.includePrivate,
      requestId: reqId,
    );
    return (
      items: res.rooms.map(_summaryToCard).toList(),
      hasMore: res.hasMore,
    );
  }

  Future<void> _fetchPlatformRooms(String platformId) async {
    final c = widget.client;
    final prevReq = _activeRequestId;
    if (prevReq != null && c != null) {
      unawaited(c.cancelRequest(prevReq));
    }

    final epoch = ++_fetchEpoch;
    final reqId = 'discover_${platformId}_${epoch}_p1';
    _activeRequestId = reqId;

    if (!_hasLiveClient) {
      setState(() {
        _selectedPlatform = platformId;
        _liveRooms = const [];
        _page = 1;
        _hasMore = false;
        _loading = false;
        _loadingMore = false;
        _loadError = null;
        _loadMoreError = null;
      });
      return;
    }

    setState(() {
      _selectedPlatform = platformId;
      _page = 1;
      _hasMore = false;
      _loading = true;
      _loadingMore = false;
      _loadError = null;
      _loadMoreError = null;
    });

    try {
      final res = await _pullPage(c!, platformId, 1, reqId);
      if (!mounted || epoch != _fetchEpoch) return;
      setState(() {
        _liveRooms = res.items;
        _page = 1;
        _hasMore = res.hasMore && res.items.isNotEmpty;
        _loading = false;
      });
    } on AppErrorDto catch (e) {
      if (e.isCancelled || !mounted || epoch != _fetchEpoch) return;
      setState(() {
        _liveRooms = const [];
        _loading = false;
        _hasMore = false;
        _loadError = e.detail;
      });
    } on Object catch (e) {
      if (!mounted || epoch != _fetchEpoch) return;
      setState(() {
        _liveRooms = const [];
        _loading = false;
        _hasMore = false;
        _loadError = e.toString();
      });
    }
  }

  Future<void> _loadMoreRooms() async {
    final c = widget.client;
    if (!_hasLiveClient || c == null || _loading || _loadingMore || !_hasMore) {
      return;
    }
    final epoch = _fetchEpoch;
    final targetPlatform = _selectedPlatform;
    final nextPage = _page + 1;
    final reqId = 'discover_${targetPlatform}_${epoch}_p$nextPage';
    _activeRequestId = reqId;

    setState(() {
      _loadingMore = true;
      _loadMoreError = null;
    });

    try {
      final res = await _pullPage(c, targetPlatform, nextPage, reqId);
      if (!mounted || epoch != _fetchEpoch) return;
      final existingKeys = _liveRooms.map((e) => e.roomKey).toSet();
      final appended = res.items
          .where((item) => existingKeys.add(item.roomKey))
          .toList();
      setState(() {
        _liveRooms = [..._liveRooms, ...appended];
        _page = nextPage;
        _hasMore = res.hasMore && appended.isNotEmpty;
        _loadingMore = false;
      });
    } on AppErrorDto catch (e) {
      if (e.isCancelled || !mounted || epoch != _fetchEpoch) return;
      setState(() {
        _loadingMore = false;
        _loadMoreError = e.detail;
      });
    } on Object catch (e) {
      if (!mounted || epoch != _fetchEpoch) return;
      setState(() {
        _loadingMore = false;
        _loadMoreError = e.toString();
      });
    }
  }

  String _domainKeyword(ContentDomainKind domain) => switch (domain) {
    ContentDomainKind.danceStage => '舞蹈 热舞',
    ContentDomainKind.slowLive => '户外 风景 航拍',
    ContentDomainKind.musicPerformance => '唱歌 弹唱 音乐',
    ContentDomainKind.gamingEsports => '赛事 游戏',
    ContentDomainKind.travelOutdoor => '户外 旅行',
    ContentDomainKind.talkPodcast => '电台 聊天',
    ContentDomainKind.liveTv => '卫视 直播',
    ContentDomainKind.custom => '热门',
  };

  static const _curatedSpamMarkers = [
    '官方直播间',
    '旗舰店',
    '福利秒杀',
    '查底价',
    '买一送一',
    '女团',
    '护肤',
    '美妆',
    '带货',
  ];

  bool _isCuratedSpam(LiveCardItem item) {
    final text = '${item.title} ${item.creatorName}';
    return _curatedSpamMarkers.any(text.contains);
  }

  List<String> _domainTargetPlatforms() {
    if (_selectedPlatform != 'ALL') return [_selectedPlatform];
    return _aggregatedPopularPlatforms;
  }

  Future<void> _fetchDomainShowcaseRooms(
    ContentDomainKind domain, {
    required bool resetPage,
  }) async {
    final c = widget.client;
    if (!_hasLiveClient || c == null) return;
    final prevReq = _domainRequestId;
    if (prevReq != null) {
      unawaited(c.cancelRequest(prevReq));
    }
    final epoch = ++_domainEpoch;
    final targetPage = resetPage ? 1 : _domainPage + 1;
    final reqId = 'discover_dom_${domain.name}_${epoch}_p$targetPage';
    _domainRequestId = reqId;
    setState(() {
      _domainLoading = true;
      _domainError = null;
      if (resetPage) {
        _domainSearchRooms = const [];
        _domainPage = 1;
        _domainHasMore = false;
      }
    });
    try {
      final res = await c.searchAllPlatforms(
        _domainKeyword(domain),
        platforms: _domainTargetPlatforms(),
        page: targetPage,
        includePrivate: widget.includePrivate,
        maxConcurrency: 4,
        requestId: reqId,
      );
      if (!mounted || epoch != _domainEpoch || _selectedDomain != domain) {
        return;
      }
      final mapped = res.rooms
          .map((r) {
            final card = _summaryToCard(r);
            return card.domain == ContentDomainKind.custom
                ? card.copyWith(domain: domain)
                : card;
          })
          .where((card) => !_isCuratedSpam(card))
          .toList();
      if (domain == ContentDomainKind.danceStage) {
        mapped.sort((a, b) {
          final ap =
              (a.aspect == AspectProfile.portrait9x16 ||
                  a.title.contains('舞'))
              ? 0
              : 1;
          final bp =
              (b.aspect == AspectProfile.portrait9x16 ||
                  b.title.contains('舞'))
              ? 0
              : 1;
          return ap.compareTo(bp);
        });
      }
      final existing = resetPage
          ? <String>{}
          : _domainSearchRooms.map((e) => e.roomKey).toSet();
      final deduped = mapped.where((e) => existing.add(e.roomKey)).toList();
      setState(() {
        _domainSearchRooms = resetPage
            ? deduped
            : [..._domainSearchRooms, ...deduped];
        _domainPage = targetPage;
        _domainHasMore = res.hasMore && deduped.isNotEmpty;
        _domainLoading = false;
      });
    } on AppErrorDto catch (e) {
      if (e.isCancelled || !mounted || epoch != _domainEpoch) return;
      setState(() {
        _domainLoading = false;
        _domainError = e.detail;
      });
    } on Object catch (e) {
      if (!mounted || epoch != _domainEpoch) return;
      setState(() {
        _domainLoading = false;
        _domainError = e.toString();
      });
    }
  }

  Future<void> _handleRefresh() async {
    await _loadMetadata();
    await _fetchPlatformRooms(_selectedPlatform);
    if (_selectedDomain != null) {
      await _fetchDomainShowcaseRooms(_selectedDomain!, resetPage: true);
    }
  }

  void _handleDomainShowcaseTap(ContentDomainKind domain, String label) {
    if (_selectedDomain == domain) {
      setState(() {
        _selectedDomain = null;
        _domainSearchRooms = const [];
        _domainError = null;
        _domainLoading = false;
      });
      widget.onNotify?.call('已显示全部漫游品类');
      return;
    }
    setState(() {
      _selectedDomain = domain;
      _domainSearchRooms = const [];
      _domainError = null;
    });
    if (_hasLiveClient) {
      unawaited(_fetchDomainShowcaseRooms(domain, resetPage: true));
      widget.onNotify?.call('正在搜索「$label」实时直播…');
      return;
    }
    final candidates = _filteredRooms;
    if (candidates.isNotEmpty) {
      widget.onNotify?.call('已筛选「$label」· ${candidates.length} 个在播现场');
    } else {
      widget.onSelectDomain(domain);
    }
  }

  String _domainLabel(ContentDomainKind d) => switch (d) {
    ContentDomainKind.danceStage => '9:16 竖屏剧场',
    ContentDomainKind.slowLive => '24h 慢直播',
    ContentDomainKind.musicPerformance => 'Hi-Fi 音乐现场',
    ContentDomainKind.travelOutdoor => '户外漫游',
    ContentDomainKind.gamingEsports => '游戏赛事',
    ContentDomainKind.talkPodcast => '播客杂谈',
    ContentDomainKind.liveTv => '电视频道',
    ContentDomainKind.custom => '精选现场',
  };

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
                    child: Stack(
                      children: [
                        GridView.builder(
                          shrinkWrap: true,
                          padding: const EdgeInsets.only(bottom: 24),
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
                        Positioned(
                          left: 0,
                          right: 0,
                          bottom: 0,
                          height: 28,
                          child: IgnorePointer(
                            child: DecoratedBox(
                              decoration: BoxDecoration(
                                gradient: LinearGradient(
                                  begin: Alignment.topCenter,
                                  end: Alignment.bottomCenter,
                                  colors: [
                                    p.sheet.withValues(alpha: 0.0),
                                    p.sheet.withValues(alpha: 0.94),
                                  ],
                                ),
                              ),
                            ),
                          ),
                        ),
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

  List<LiveCardItem> get _basePlatformRooms {
    if (_liveRooms.isNotEmpty) return _liveRooms;
    if (_loading || _loadError != null) return const [];
    if (_selectedPlatform == 'ALL') {
      return _hasLiveClient ? const [] : widget.rooms;
    }
    if (_hasLiveClient) return const [];
    return widget.rooms
        .where(
          (r) => r.platformId.toLowerCase() == _selectedPlatform.toLowerCase(),
        )
        .toList();
  }

  List<LiveCardItem> get _filteredRooms {
    final base = _basePlatformRooms;
    final dom = _selectedDomain;
    if (dom == null) return base;
    final localMatches = base.where((r) {
      if (r.domain == dom) return true;
      if (dom == ContentDomainKind.danceStage &&
          r.aspect == AspectProfile.portrait9x16) {
        return true;
      }
      if (dom == ContentDomainKind.slowLive &&
          r.domain == ContentDomainKind.travelOutdoor) {
        return true;
      }
      return false;
    });
    final seen = <String>{};
    final combined = <LiveCardItem>[];
    for (final item in [...localMatches, ..._domainSearchRooms]) {
      if (seen.add(item.roomKey)) {
        combined.add(item);
      }
    }
    return combined;
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final rooms = _filteredRooms;
    final topPad = MediaQuery.paddingOf(context).top;
    final count = _matrixItems.length;

    return Stack(
      children: [
        RefreshIndicator(
      color: p.pillActiveFg,
      backgroundColor: p.pillActiveBg,
      onRefresh: _handleRefresh,
      child: ListView(
        key: const PageStorageKey<String>('discover_v3_scroll'),
        controller: _scrollController,
        physics: const AlwaysScrollableScrollPhysics(),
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
                    selected: _selectedDomain == ContentDomainKind.danceStage,
                    animate: widget.animateArtwork,
                    onTap: () => _handleDomainShowcaseTap(
                      ContentDomainKind.danceStage,
                      '9:16 竖屏剧场',
                    ),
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
                          selected:
                              _selectedDomain == ContentDomainKind.slowLive,
                          animate: widget.animateArtwork,
                          onTap: () => _handleDomainShowcaseTap(
                            ContentDomainKind.slowLive,
                            '24h 慢直播',
                          ),
                        ),
                      ),
                      const SizedBox(height: 12),
                      Expanded(
                        child: _BentoFeatureTile(
                          scene: ArtworkScene.vinylSpotlight,
                          badge: 'Hi-Fi 现场',
                          title: '深夜黑胶弹唱',
                          compact: true,
                          selected:
                              _selectedDomain ==
                              ContentDomainKind.musicPerformance,
                          animate: widget.animateArtwork,
                          onTap: () => _handleDomainShowcaseTap(
                            ContentDomainKind.musicPerformance,
                            'Hi-Fi 音乐现场',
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
                if (!_quickPlatforms.any((e) => e.$1 == _selectedPlatform)) ...[
                  Container(
                    height: 34,
                    padding: const EdgeInsets.symmetric(horizontal: 15),
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: p.pillActiveBg,
                      borderRadius: BorderRadius.circular(
                        PrismTheme.pillRadius,
                      ),
                    ),
                    child: Text(
                      _selectedPlatform.toUpperCase(),
                      style: TextStyle(
                        color: p.pillActiveFg,
                        fontSize: 12,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
          if (_selectedDomain != null) ...[
            const SizedBox(height: 10),
            Align(
              alignment: Alignment.centerLeft,
              child: ExpressivePressable(
                pressedScale: 0.94,
                onTap: () => setState(() => _selectedDomain = null),
                child: Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 5,
                  ),
                  decoration: BoxDecoration(
                    color: p.pillIdleBg,
                    borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
                    border: Border.all(color: p.specularBorder),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(
                        '筛选：${_domainLabel(_selectedDomain!)}',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(width: 6),
                      Icon(Icons.close_rounded, size: 14, color: p.textMuted),
                    ],
                  ),
                ),
              ),
            ),
          ],
          const SizedBox(height: 16),

          // Loading / Error / 2-column frameless poster grid
          if (_loading || (_domainLoading && rooms.isEmpty))
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 48),
              child: Center(
                child: Column(
                  children: [
                    SizedBox(
                      width: 24,
                      height: 24,
                      child: CircularProgressIndicator(
                        strokeWidth: 2,
                        color: p.textPrimary,
                      ),
                    ),
                    const SizedBox(height: 10),
                    Text(
                      _selectedDomain != null
                          ? '正在全网检索「${_domainLabel(_selectedDomain!)}」实时频道…'
                          : '正在拉取 ${_selectedPlatform == 'ALL' ? '多站精选' : _selectedPlatform.toUpperCase()} 实时频道…',
                      style: TextStyle(color: p.textMuted, fontSize: 12.5),
                    ),
                  ],
                ),
              ),
            )
          else if (_selectedDomain != null &&
              _domainError != null &&
              rooms.isEmpty)
            PrismOpticalSurface(
              padding: const EdgeInsets.all(20),
              child: Column(
                children: [
                  Text(
                    '检索「${_domainLabel(_selectedDomain!)}」失败',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 14.5,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 6),
                  Text(
                    _domainError!,
                    maxLines: 3,
                    overflow: TextOverflow.ellipsis,
                    textAlign: TextAlign.center,
                    style: TextStyle(color: p.textMuted, fontSize: 12),
                  ),
                  const SizedBox(height: 12),
                  ExpressivePressable(
                    onTap: () => unawaited(
                      _fetchDomainShowcaseRooms(
                        _selectedDomain!,
                        resetPage: true,
                      ),
                    ),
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
                        '重试拉取',
                        style: TextStyle(
                          color: p.pillActiveFg,
                          fontSize: 12.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                  ),
                ],
              ),
            )
          else if (_loadError != null && _selectedDomain == null)
            PrismOpticalSurface(
              padding: const EdgeInsets.all(20),
              child: Column(
                children: [
                  Text(
                    '拉取 ${_selectedPlatform == 'ALL' ? '精选频道' : _selectedPlatform.toUpperCase()} 失败',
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
                      if (widget.onOpenPassport != null &&
                          _selectedPlatform != 'ALL') ...[
                        const SizedBox(width: 8),
                        ExpressivePressable(
                          onTap: () =>
                              widget.onOpenPassport!(_selectedPlatform),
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
            PrismOpticalSurface(
              padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 28),
              child: Column(
                children: [
                  Icon(Icons.explore_outlined, size: 30, color: p.textMuted),
                  const SizedBox(height: 10),
                  Text(
                    _selectedDomain != null
                        ? '当前站点暂无「${_domainLabel(_selectedDomain!)}」在播频道'
                        : '该站点暂无在播频道，可下拉刷新或在搜索框直接粘贴链接',
                    textAlign: TextAlign.center,
                    style: TextStyle(color: p.textMuted, fontSize: 13),
                  ),
                  const SizedBox(height: 12),
                  ExpressivePressable(
                    onTap: () {
                      if (_selectedDomain != null) {
                        setState(() => _selectedDomain = null);
                      } else {
                        _fetchPlatformRooms(_selectedPlatform);
                      }
                    },
                    child: Container(
                      height: 34,
                      padding: const EdgeInsets.symmetric(horizontal: 16),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: p.pillIdleBg,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                        border: Border.all(color: p.specularBorder),
                      ),
                      child: Text(
                        _selectedDomain != null ? '清除品类筛选' : '重新加载',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 12.5,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  ),
                ],
              ),
            )
          else ...[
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
                final isFollowed =
                    widget.followedKeys.contains(item.roomKey) ||
                    item.isFollowed;
                return _PosterTile(
                  item: item.copyWith(isFollowed: isFollowed),
                  animate: widget.animateArtwork,
                  onTap: () =>
                      widget.onOpenRoom(item.copyWith(isFollowed: isFollowed)),
                  onToggleFollow: widget.onToggleFollow == null
                      ? null
                      : () => widget.onToggleFollow!(
                          item.copyWith(isFollowed: isFollowed),
                        ),
                );
              },
            ),
            if (_loadingMore || _domainLoading)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 20),
                child: Center(
                  child: SizedBox(
                    width: 20,
                    height: 20,
                    child: CircularProgressIndicator(
                      strokeWidth: 2,
                      color: p.textPrimary,
                    ),
                  ),
                ),
              )
            else if ((_selectedDomain != null
                    ? _domainError
                    : _loadMoreError) !=
                null)
              Padding(
                padding: const EdgeInsets.only(top: 14),
                child: Center(
                  child: ExpressivePressable(
                    onTap: () => _selectedDomain != null
                        ? unawaited(
                            _fetchDomainShowcaseRooms(
                              _selectedDomain!,
                              resetPage: false,
                            ),
                          )
                        : unawaited(_loadMoreRooms()),
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 16,
                        vertical: 8,
                      ),
                      decoration: BoxDecoration(
                        color: p.pillIdleBg,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: Text(
                        '加载更多失败 · 点击重试',
                        style: TextStyle(
                          color: p.warnAmber,
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  ),
                ),
              )
            else if (_selectedDomain != null ? _domainHasMore : _hasMore)
              Padding(
                padding: const EdgeInsets.only(top: 14),
                child: Center(
                  child: ExpressivePressable(
                    onTap: () => _selectedDomain != null
                        ? unawaited(
                            _fetchDomainShowcaseRooms(
                              _selectedDomain!,
                              resetPage: false,
                            ),
                          )
                        : unawaited(_loadMoreRooms()),
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 16,
                        vertical: 8,
                      ),
                      decoration: BoxDecoration(
                        color: p.pillIdleBg,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: Text(
                        '加载更多频道',
                        style: TextStyle(
                          color: p.textMuted,
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  ),
                ),
              ),
          ],
        ],
      ),
    ),
        Positioned(
          top: 0,
          left: 0,
          right: 0,
          height: topPad + 18,
          child: IgnorePointer(
            child: DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: [
                    p.canvas.withValues(alpha: 0.96),
                    p.canvas.withValues(alpha: 0.0),
                  ],
                ),
              ),
            ),
          ),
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
    this.selected = false,
    this.animate = true,
  });

  final ArtworkScene scene;
  final String badge;
  final String? trailingBadge;
  final String title;
  final String? subtitle;
  final bool compact;
  final bool selected;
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
                    color: selected
                        ? Colors.white.withValues(alpha: 0.72)
                        : Colors.white.withValues(alpha: 0.12),
                    width: selected ? 1.6 : 1.0,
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
                            color: selected
                                ? Colors.white
                                : Colors.white.withValues(alpha: 0.16),
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Text(
                            badge,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              color: selected ? Colors.black : Colors.white,
                              fontSize: 11,
                              fontWeight: FontWeight.w700,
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
    this.onToggleFollow,
  });

  final LiveCardItem item;
  final VoidCallback onTap;
  final bool animate;
  final VoidCallback? onToggleFollow;

  @override
  Widget build(BuildContext context) {
    final veiled = item.contentRating == ContentRating.nsfw;
    final cover = item.resolvedCoverUrl;
    return ExpressivePressable(
      onTap: onTap,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(24),
        child: Stack(
          fit: StackFit.expand,
          children: [
            if (!veiled && cover != null)
              Image.network(
                cover,
                headers: coverHeadersFor(item.platformId, cover),
                gaplessPlayback: true,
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
                      Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Text(
                            item.displayPlatform,
                            style: const TextStyle(
                              color: Color(0xCCFFFFFF),
                              fontSize: 10.5,
                              fontWeight: FontWeight.w700,
                              letterSpacing: 0.4,
                            ),
                          ),
                          if (onToggleFollow != null) ...[
                            const SizedBox(width: 5),
                            GestureDetector(
                              behavior: HitTestBehavior.opaque,
                              onTap: onToggleFollow,
                              child: Semantics(
                                button: true,
                                label: item.isFollowed ? '取消关注' : '加入关注',
                                child: Container(
                                  width: 26,
                                  height: 26,
                                  alignment: Alignment.center,
                                  decoration: BoxDecoration(
                                    color: Colors.black.withValues(alpha: 0.48),
                                    shape: BoxShape.circle,
                                  ),
                                  child: Icon(
                                    item.isFollowed
                                        ? Icons.favorite_rounded
                                        : Icons.favorite_border_rounded,
                                    size: 14,
                                    color: item.isFollowed
                                        ? const Color(0xFFFF2D55)
                                        : Colors.white,
                                  ),
                                ),
                              ),
                            ),
                          ],
                        ],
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
