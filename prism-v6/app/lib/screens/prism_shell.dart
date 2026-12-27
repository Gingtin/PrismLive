import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../bridge/platform_bridge.dart';
import '../bridge/prism_core_client.dart';
import '../models/prism_models.dart';
import '../models/prism_preferences.dart';
import '../state/multiview_controller.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import '../widgets/adaptive_live_card.dart';
import '../widgets/cinema_stage_artwork.dart';
import 'channels_screen.dart';
import 'discover_screen.dart';
import 'player_screen.dart';
import 'settings_screen.dart';

/// Flagship Android-first PRISM v6 Shell ("暗曜棱镜 × 无界舞台"):
/// - View 0 (关注): edge-to-edge 4:5 Hero Spotlight Stage bleeding under the
///   status bar, Live Pulse avatar rings, persisted Space capsules (+ custom
///   space creation & move-to-space), pull-to-refresh, cursor/page infinite
///   scroll, and explicit Loading / Empty / Error+Retry states.
/// - View 1 (漫游): 7:5 asymmetric curated Bento + 34-platform matrix sheet.
/// - View 2 (片库): zero-copy recording cabin, watch history, encrypted passports,
///   IPTV XMLTV EPG, 3-way aesthetic switcher, SSRF proxy presets, & Private Space.
/// - Docked Dynamic-Island Live Capsule above the 3+1 Optical Floating Dock
///   (and floating bottom-right capsule on wide foldables/desktops).
class PrismShell extends StatefulWidget {
  const PrismShell({
    super.key,
    required this.themeMode,
    required this.onThemeModeChanged,
    this.aesthetic = PrismAesthetic.obsidianCinema,
    this.onAestheticChanged,
    this.onDynamicSeedChanged,
    this.client,
    this.coreVersion,
    this.appFilesDir,
    this.nativeConnected = false,
    this.enablePreviewSeed = false,
    this.vaultWarning,
    this.uiPreferences = const PrismUiPreferences(),
    this.onUiPreferencesChanged,
    this.animateArtwork = true,
  });

  final ThemeMode themeMode;
  final ValueChanged<ThemeMode> onThemeModeChanged;
  final PrismAesthetic aesthetic;
  final ValueChanged<PrismAesthetic>? onAestheticChanged;
  final ValueChanged<Color>? onDynamicSeedChanged;
  final PrismCoreClient? client;
  final String? coreVersion;
  final String? appFilesDir;
  final bool nativeConnected;
  final bool enablePreviewSeed;
  final String? vaultWarning;
  final PrismUiPreferences uiPreferences;
  final ValueChanged<PrismUiPreferences>? onUiPreferencesChanged;
  final bool animateArtwork;

  @override
  State<PrismShell> createState() => _PrismShellState();
}

class _PrismShellState extends State<PrismShell> with WidgetsBindingObserver {
  late final PrismCoreClient _client;
  late final MultiViewController _multiView;
  final ScrollController _homeScrollController = ScrollController();
  StreamSubscription<AppEventDto>? _eventSub;

  int _selectedTab = 0;
  final Set<int> _mountedTabs = <int>{0};
  DateTime? _lastBackPressedAt;
  bool _refreshingHome = false;
  int _heroIndex = 0;
  int _vaultRevision = 0;
  String _selectedSpaceId = 'all';
  String? _expandedCardKey;
  ContentFilterPolicy _policy = const ContentFilterPolicy();
  late bool _isTvMode = widget.uiPreferences.isTvMode;

  late List<SpaceItem> _spaces;
  late List<LiveCardItem> _feed;
  LiveCardItem? _activeRoom;
  bool _hasActiveStage = false;
  bool _stageOpen = false;
  StageLayoutMode _stageMode = StageLayoutMode.cinema;
  bool _miniVisible = false;
  bool _miniAudioOnly = false;
  bool _miniPaused = false;
  bool _pendingAutoRecord = false;
  double _probeProgress = 0.0;
  String? _notice;
  Timer? _noticeTimer;
  List<String> _activeRecordings = const [];

  // Feed hydration & pagination state
  bool _initialLoading = false;
  bool _loadingMore = false;
  bool _showingDiscoveryFallback = false;
  String? _hydrationError;
  String? _loadMoreError;
  PageCursorDto? _followsCursor;
  bool _hasMoreFollows = false;
  int _popularPage = 1;
  bool _hasMorePopular = false;

  static const _popularBootstrapPlatforms = [
    'bilibili',
    'douyu',
    'huya',
    'douyin',
  ];

  static const _defaultSpaces = [
    SpaceItem(id: 'all', name: '全部关注', subtitle: '多元精选', domains: []),
    SpaceItem(
      id: 'travel',
      name: '旅行与慢直播',
      subtitle: '雪山 / 铁道 / 风景',
      domains: [ContentDomainKind.travelOutdoor, ContentDomainKind.slowLive],
    ),
    SpaceItem(
      id: 'music_stage',
      name: '音乐与舞台',
      subtitle: '竖屏直拍 / 黑胶弹唱',
      domains: [
        ContentDomainKind.musicPerformance,
        ContentDomainKind.danceStage,
        ContentDomainKind.talkPodcast,
      ],
    ),
    SpaceItem(
      id: 'gaming',
      name: '游戏赛事',
      subtitle: '低延迟 60fps',
      domains: [ContentDomainKind.gamingEsports],
    ),
    SpaceItem(
      id: 'tv',
      name: '电视频道',
      subtitle: 'IPTV / 节目单',
      domains: [ContentDomainKind.liveTv],
    ),
    SpaceItem(
      id: 'private',
      name: '私密空间',
      subtitle: '防窥保护频道',
      domains: [],
      requiresNsfwOptIn: true,
    ),
  ];

  static const _builtinSpaceIds = {
    'all',
    'travel',
    'music_stage',
    'gaming',
    'tv',
    'private',
  };

  static List<LiveCardItem> _buildSeedFeed() => const [
    LiveCardItem(
      platformId: 'huya',
      roomId: '660000',
      platformLabel: 'HUYA',
      title: '川西贡嘎雪山 · 银河星空慢直播',
      creatorName: '阿远在路上',
      domain: ContentDomainKind.travelOutdoor,
      aspect: AspectProfile.landscape16x9,
      viewerLabel: '1.8万',
      specBadge: '4K HDR',
      accentColorValue: 0xFF38BDF8,
      scene: ArtworkScene.auroraMountain,
    ),
    LiveCardItem(
      platformId: 'douyin',
      roomId: '80017709309',
      platformLabel: 'DOUYIN',
      title: '现代舞排练厅 · 竖屏原画直拍',
      creatorName: '舞者清欢',
      domain: ContentDomainKind.danceStage,
      aspect: AspectProfile.portrait9x16,
      viewerLabel: '2.4万',
      specBadge: '9:16 原画',
      accentColorValue: 0xFFF43F5E,
      scene: ArtworkScene.verticalSilk,
    ),
    LiveCardItem(
      platformId: 'bilibili',
      roomId: '21452505',
      platformLabel: 'BILIBILI',
      title: '深夜黑胶与木吉他不插电夜演',
      creatorName: '民谣拾光',
      domain: ContentDomainKind.musicPerformance,
      aspect: AspectProfile.landscape16x9,
      viewerLabel: '9.6千',
      specBadge: 'Hi-Fi 无损',
      accentColorValue: 0xFFF59E0B,
      scene: ArtworkScene.vinylSpotlight,
    ),
    LiveCardItem(
      platformId: 'twitch',
      roomId: 'vct_main',
      platformLabel: 'TWITCH',
      title: '全球冠军赛总决赛 · 官方主舞台',
      creatorName: 'VCT 赛事台',
      domain: ContentDomainKind.gamingEsports,
      aspect: AspectProfile.landscape16x9,
      viewerLabel: '8.2万',
      specBadge: '60fps',
      accentColorValue: 0xFFA855F7,
      scene: ArtworkScene.esportsArena,
    ),
    LiveCardItem(
      platformId: 'youtube',
      roomId: 'alps_rail',
      platformLabel: 'YOUTUBE',
      title: '伯尔尼纳快车 · 24h 阿尔卑斯实景',
      creatorName: 'Alpine Live',
      domain: ContentDomainKind.slowLive,
      aspect: AspectProfile.landscape16x9,
      viewerLabel: '4.1千',
      specBadge: '慢直播',
      accentColorValue: 0xFF06B6D4,
      scene: ArtworkScene.alpineRail,
    ),
    LiveCardItem(
      platformId: 'vault',
      roomId: 'priv_01',
      platformLabel: 'VAULT',
      title: '专属私密加密频道 · 防窥保护流',
      creatorName: 'Private Studio',
      domain: ContentDomainKind.custom,
      aspect: AspectProfile.landscape16x9,
      contentRating: ContentRating.nsfw,
      viewerLabel: '3.1千',
      specBadge: '加密隔离',
      accentColorValue: 0xFFEAB308,
      scene: ArtworkScene.privateVault,
    ),
  ];

  bool get _usePreviewSeed =>
      widget.enablePreviewSeed && !widget.nativeConnected;

  String _cardKey(LiveCardItem item) => '${item.platformId}:${item.roomId}';

  int _accentForPlatform(String platformId, ContentDomainKind domain) {
    switch (domain) {
      case ContentDomainKind.danceStage:
        return 0xFFF43F5E;
      case ContentDomainKind.musicPerformance:
      case ContentDomainKind.talkPodcast:
        return 0xFFF59E0B;
      case ContentDomainKind.gamingEsports:
        return 0xFFA855F7;
      case ContentDomainKind.slowLive:
      case ContentDomainKind.liveTv:
        return 0xFF06B6D4;
      case ContentDomainKind.travelOutdoor:
        return 0xFF38BDF8;
      case ContentDomainKind.custom:
        break;
    }
    return switch (platformId.toLowerCase()) {
      'bilibili' => 0xFFFB7299,
      'douyu' => 0xFFFF7F24,
      'huya' => 0xFFF59E0B,
      'douyin' || 'tiktok' => 0xFFF43F5E,
      'twitch' => 0xFFA855F7,
      'youtube' => 0xFFEF4444,
      'chzzk' || 'kick' => 0xFF10B981,
      _ => 0xFF38BDF8,
    };
  }

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    PrismPlatformBridge.setMediaActionListener(_handleMediaAction);
    _homeScrollController.addListener(_onHomeScroll);
    _client = widget.client ?? StubPrismCoreClient();
    _spaces = List<SpaceItem>.from(_defaultSpaces);

    if (_usePreviewSeed) {
      _feed = _buildSeedFeed();
      _activeRoom = _feed.first;
      _miniVisible = true;
      _multiView = MultiViewController(
        initialSlots: [_feed[3], _feed[0], _feed[2]],
      );
    } else {
      _feed = const [];
      _activeRoom = null;
      _miniVisible = false;
      _initialLoading = true;
      _multiView = MultiViewController(initialSlots: const []);
    }

    _eventSub = _client.events().listen((ev) {
      if (!mounted) return;
      if (ev.progress != null) {
        final pr = ev.progress!;
        setState(() {
          _probeProgress = pr.done || pr.total == 0
              ? 0.0
              : (pr.current / pr.total).clamp(0.0, 1.0);
        });
      }
      if (ev.kind == 'live_status_delta') {
        final pid = ev.payload['platform_id']?.toString() ?? '';
        final rid = ev.payload['room_id']?.toString() ?? '';
        final isLive = ev.payload['is_live'] as bool? ?? false;
        final title = ev.payload['title']?.toString() ?? '';
        final creator = ev.payload['creator_name']?.toString() ?? '';
        final cover = normalizeCoverUrl(ev.payload['cover_url']?.toString());
        final viewers = (ev.payload['viewer_count'] as num?)?.toInt() ?? 0;
        final viewerStr = formatViewerCount(viewers);
        setState(() {
          _feed = _feed.map((item) {
            if (item.platformId != pid || item.roomId != rid) return item;
            return item.copyWith(
              isLive: isLive,
              title: title.isNotEmpty ? title : item.title,
              creatorName: creator.isNotEmpty ? creator : item.creatorName,
              coverUrl: cover ?? item.coverUrl,
              viewerLabel: viewerStr.isNotEmpty
                  ? viewerStr
                  : (isLive ? item.viewerLabel : '未开播'),
              specBadge: isLive ? '原画直连' : '离线',
            );
          }).toList();
          if (_activeRoom != null &&
              _activeRoom!.platformId == pid &&
              _activeRoom!.roomId == rid) {
            _activeRoom = _activeRoom!.copyWith(
              isLive: isLive,
              title: title.isNotEmpty ? title : _activeRoom!.title,
              creatorName: creator.isNotEmpty
                  ? creator
                  : _activeRoom!.creatorName,
              coverUrl: cover ?? _activeRoom!.coverUrl,
              viewerLabel: viewerStr.isNotEmpty
                  ? viewerStr
                  : _activeRoom!.viewerLabel,
            );
          }
        });
      } else if (ev.kind == 'recording_state_changed') {
        unawaited(_refreshRecordings());
      } else if (ev.kind == 'relay_failover') {
        final toLine = ev.payload['to_line_id']?.toString() ?? '备用线路';
        _showNotice('已自动切换至 $toLine');
      } else if (ev.kind == 'auth_expired') {
        final plat = ev.payload['platform_id']?.toString() ?? '';
        _showNotice('$plat 通行证已过期，请前往片库重新验证');
      }
    });

    if (!_usePreviewSeed) {
      unawaited(_hydrateFromBackend());
    }
    if (widget.vaultWarning != null && widget.vaultWarning!.isNotEmpty) {
      WidgetsBinding.instance.addPostFrameCallback((_) {
        if (mounted) _showNotice(widget.vaultWarning!);
      });
    }
  }

  void _bumpVaultRevision() {
    if (mounted) {
      setState(() => _vaultRevision++);
    }
  }

  void _syncMediaNotification() {
    if (_hasActiveStage && _activeRoom != null) {
      final r = _activeRoom!;
      unawaited(
        PrismPlatformBridge.updateMediaNotification(
          title: r.title,
          subtitle: _miniPaused
              ? '${r.creatorName} · 已暂停'
              : (_miniAudioOnly
                    ? '${r.creatorName} · 后台听播中'
                    : '${r.creatorName} · ${r.displayPlatform}'),
          isPlaying: !_miniPaused,
        ),
      );
    } else {
      unawaited(PrismPlatformBridge.stopMediaNotification());
    }
  }

  void _handleMediaAction(String action) {
    if (!mounted) return;
    if (action == 'toggle_play_pause') {
      if (_hasActiveStage) {
        setState(() => _miniPaused = !_miniPaused);
        _syncMediaNotification();
      }
    } else if (action == 'stop') {
      setState(() {
        _miniVisible = false;
        _hasActiveStage = false;
        _stageOpen = false;
        _miniAudioOnly = false;
        _miniPaused = false;
        _pendingAutoRecord = false;
      });
      _syncMediaNotification();
    }
  }

  void _selectTab(int idx) {
    if (_selectedTab == idx) return;
    setState(() {
      _selectedTab = idx;
      _mountedTabs.add(idx);
      if (idx == 1 || idx == 2) {
        _vaultRevision++;
      }
    });
  }

  void _onHomeScroll() {
    if (!_homeScrollController.hasClients) return;
    final pos = _homeScrollController.position;
    if (pos.pixels >= pos.maxScrollExtent - 260) {
      final canLoadMore = _showingDiscoveryFallback
          ? _hasMorePopular
          : _hasMoreFollows;
      if (canLoadMore &&
          !_initialLoading &&
          !_loadingMore &&
          _loadMoreError == null) {
        unawaited(_loadMoreHomeFeed());
      }
    }
  }

  Future<void> _refreshRecordings() async {
    try {
      final recs = await _client.listActiveRecordings();
      if (mounted) setState(() => _activeRecordings = recs);
    } on Object {
      // Ignore transient query failure.
    }
  }

  List<SpaceItem> _mergeSpaces(List<SpaceCollectionDto> loaded) {
    if (loaded.isEmpty) return List<SpaceItem>.from(_defaultSpaces);
    final mapped = <SpaceItem>[];
    var hasPrivate = false;
    for (final s in loaded) {
      if (s.requiresNsfwOptIn || s.id == 'private') hasPrivate = true;
      mapped.add(
        SpaceItem(
          id: s.id,
          name: s.name,
          subtitle: _builtinSpaceIds.contains(s.id) ? '预设空间' : '自定义空间',
          domains: s.domains,
          requiresNsfwOptIn: s.requiresNsfwOptIn,
          isCustom: !_builtinSpaceIds.contains(s.id),
        ),
      );
    }
    if (!hasPrivate) {
      mapped.add(
        const SpaceItem(
          id: 'private',
          name: '私密空间',
          subtitle: '防窥保护频道',
          domains: [],
          requiresNsfwOptIn: true,
        ),
      );
    }
    return mapped;
  }

  LiveCardItem _followToCard(FollowSummaryDto f) {
    final effAspect = f.aspect == AspectProfile.auto
        ? (f.platformId == 'douyin' || f.platformId == 'tiktok'
              ? AspectProfile.portrait9x16
              : AspectProfile.landscape16x9)
        : f.aspect;
    return LiveCardItem(
      platformId: f.platformId,
      roomId: f.roomId,
      platformLabel: f.platformId.toUpperCase(),
      title: f.title.isEmpty ? '${f.platformId}:${f.roomId}' : f.title,
      creatorName: f.creatorName.isEmpty ? f.roomId : f.creatorName,
      domain: f.domain,
      aspect: effAspect,
      contentRating: f.contentRating,
      coverUrl: f.coverUrl,
      customSpaceId: f.customSpaceId,
      accentColorValue: _accentForPlatform(f.platformId, f.domain),
      specBadge: _usePreviewSeed ? '已关注' : '检测中…',
      viewerLabel: _usePreviewSeed ? 'LIVE' : '检测中',
      isLive: _usePreviewSeed,
      isFollowed: true,
    );
  }

  LiveCardItem _roomSummaryToCard(RoomSummary r, {bool isFollowed = false}) {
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
      viewerLabel: formatted.isEmpty ? (r.isLive ? 'LIVE' : '离线') : formatted,
      specBadge: r.isLive ? '原画直连' : '离线',
      accentColorValue: _accentForPlatform(r.platformId, r.domain),
      coverUrl: r.coverUrl,
      isFollowed: isFollowed,
    );
  }

  Future<({List<LiveCardItem> items, bool hasMore})> _fetchPopularDiscoveryPage(
    int page, {
    required bool includePrivate,
  }) async {
    Object? lastError;
    var anySucceeded = false;
    var anyHasMore = false;
    final perPlatform = await Future.wait(
      _popularBootstrapPlatforms.map((pid) async {
        try {
          final res = await _client.fetchPopular(
            pid,
            page: page,
            pageSize: 8,
            includePrivate: includePrivate,
            requestId: 'home_pop_${pid}_p$page',
          );
          anySucceeded = true;
          if (res.hasMore) anyHasMore = true;
          return res.rooms;
        } on Object catch (e) {
          lastError = e;
          return const <RoomSummary>[];
        }
      }),
    );

    if (!anySucceeded && lastError != null) {
      throw lastError!;
    }

    final merged = <LiveCardItem>[];
    final seen = <String>{};
    final maxLen = perPlatform.fold<int>(
      0,
      (acc, list) => list.length > acc ? list.length : acc,
    );
    for (var i = 0; i < maxLen; i++) {
      for (final list in perPlatform) {
        if (i < list.length) {
          final card = _roomSummaryToCard(list[i]);
          if (seen.add(card.roomKey)) {
            merged.add(card);
          }
        }
      }
    }
    return (items: merged, hasMore: anyHasMore && merged.isNotEmpty);
  }

  Future<void> _hydrateFromBackend({bool isRefresh = false}) async {
    if (!mounted) return;
    setState(() {
      if (!isRefresh && _feed.isEmpty) {
        _initialLoading = true;
      }
      _hydrationError = null;
      _loadMoreError = null;
    });

    try {
      final savedPolicy = await _client.getContentFilterPolicy();
      unawaited(
        _client.loadPluginsFromStore(policy: savedPolicy, isTvMode: _isTvMode),
      );
      final loadedSpaces = await _client.listSpaces(
        policy: ContentFilterPolicy(
          allowMature: savedPolicy.allowMature,
          allowNsfw: true,
          blurNsfwThumbnails: savedPolicy.blurNsfwThumbnails,
          tvSafeLock: false,
        ),
      );
      final followsPage = await _client.listFollowsSummaryPage(
        includePrivate: savedPolicy.allowNsfw,
        isTvMode: _isTvMode,
        limit: 24,
      );
      final recs = await _client.listActiveRecordings();
      if (!mounted) return;

      final nextSpaces = _mergeSpaces(loadedSpaces);
      if (followsPage.items.isNotEmpty) {
        final cards = <LiveCardItem>[];
        final seen = <String>{};
        for (final f in followsPage.items) {
          final card = _followToCard(f);
          if (seen.add(card.roomKey)) {
            cards.add(card);
          }
        }
        setState(() {
          _policy = savedPolicy;
          _spaces = nextSpaces;
          _activeRecordings = recs;
          _feed = cards;
          _followsCursor = followsPage.nextCursor;
          _hasMoreFollows = followsPage.hasMore;
          _showingDiscoveryFallback = false;
          _initialLoading = false;
          _hydrationError = null;
          if (!_hasActiveStage && cards.isNotEmpty) {
            _activeRoom = cards.first;
          }
        });
        _syncMultiViewDefaults(cards);
        unawaited(
          _probeRoomsBatch(
            followsPage.items
                .map(
                  (f) =>
                      FollowRefDto(platformId: f.platformId, roomId: f.roomId),
                )
                .toList(),
            requestId: 'home_follows_probe',
          ),
        );
        return;
      }

      // User has 0 saved follows: pull real multi-platform live rooms so Home
      // is immediately playable with 1-tap follow persistence.
      setState(() {
        _policy = savedPolicy;
        _spaces = nextSpaces;
        _activeRecordings = recs;
        _followsCursor = null;
        _hasMoreFollows = false;
        _showingDiscoveryFallback = true;
        _popularPage = 1;
      });

      final pop = await _fetchPopularDiscoveryPage(
        1,
        includePrivate: savedPolicy.allowNsfw && !_isTvMode,
      );
      if (!mounted) return;
      setState(() {
        _feed = pop.items;
        _hasMorePopular = pop.hasMore;
        _initialLoading = false;
        _hydrationError = null;
        if (!_hasActiveStage && pop.items.isNotEmpty) {
          _activeRoom = pop.items.first;
        }
      });
      _syncMultiViewDefaults(pop.items);
    } on AppErrorDto catch (e) {
      if (!mounted) return;
      setState(() {
        _initialLoading = false;
        _hydrationError = e.detail;
      });
      if (_feed.isNotEmpty) {
        _showNotice('刷新失败：${e.detail}');
      }
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _initialLoading = false;
        _hydrationError = e.toString();
      });
      if (_feed.isNotEmpty) {
        _showNotice('刷新失败：$e');
      }
    }
  }

  void _syncMultiViewDefaults(List<LiveCardItem> items) {
    if (_hasActiveStage || items.isEmpty) return;
    if (_multiView.slots.isEmpty) {
      for (final item in items.take(3)) {
        _multiView.addSlot(item);
      }
    } else {
      final limit = items.length < _multiView.slots.length
          ? items.length
          : _multiView.slots.length;
      for (var i = 0; i < limit; i++) {
        _multiView.replaceSlot(i, items[i]);
      }
    }
  }

  Future<void> _probeRoomsBatch(
    List<FollowRefDto> targets, {
    required String requestId,
  }) async {
    if (targets.isEmpty) return;
    try {
      final snaps = await _client.checkLiveBatch(
        targets,
        maxConcurrency: 4,
        requestId: requestId,
      );
      if (!mounted || snaps.isEmpty) return;
      final byKey = <String, LiveStatusSnapshotDto>{
        for (final s in snaps) '${s.platformId}:${s.roomId}': s,
      };
      var failedCount = 0;
      for (final s in snaps) {
        if (s.error != null) failedCount++;
      }
      setState(() {
        _feed = _feed.map((item) {
          final snap = byKey[item.roomKey];
          if (snap == null) return item;
          if (snap.error != null) {
            return item.copyWith(
              isLive: false,
              viewerLabel: '探活失败',
              specBadge: '探活失败',
            );
          }
          final vStr = formatViewerCount(snap.viewerCount);
          return item.copyWith(
            isLive: snap.isLive,
            title: snap.title.isNotEmpty ? snap.title : item.title,
            creatorName: snap.creatorName.isNotEmpty
                ? snap.creatorName
                : item.creatorName,
            coverUrl: snap.coverUrl ?? item.coverUrl,
            viewerLabel: vStr.isNotEmpty
                ? vStr
                : (snap.isLive ? 'LIVE' : '未开播'),
            specBadge: snap.isLive ? '原画直连' : '离线',
          );
        }).toList();
      });
      if (failedCount == snaps.length && failedCount > 0) {
        _showNotice('部分关注房间探活失败，下拉可重试');
      }
    } on Object catch (e) {
      if (mounted) {
        final targetKeys = targets
            .map((t) => '${t.platformId}:${t.roomId}')
            .toSet();
        setState(() {
          _feed = _feed.map((item) {
            if (!targetKeys.contains(item.roomKey) ||
                item.specBadge != '检测中…') {
              return item;
            }
            return item.copyWith(
              isLive: false,
              viewerLabel: '探活超时',
              specBadge: '探活超时',
            );
          }).toList();
        });
        _showNotice('直播状态探活异常：$e');
      }
    }
  }

  Future<void> _rotateDiscoveryRecommendations() async {
    if (_loadingMore || _initialLoading) return;
    final nextPage = _hasMorePopular ? _popularPage + 1 : 1;
    setState(() {
      _loadingMore = true;
      _loadMoreError = null;
    });
    try {
      var pop = await _fetchPopularDiscoveryPage(
        nextPage,
        includePrivate: _policy.allowNsfw && !_isTvMode,
      );
      var effectivePage = nextPage;
      if (pop.items.isEmpty && nextPage != 1) {
        effectivePage = 1;
        pop = await _fetchPopularDiscoveryPage(
          1,
          includePrivate: _policy.allowNsfw && !_isTvMode,
        );
      }
      if (!mounted) return;
      setState(() {
        _feed = pop.items;
        _popularPage = effectivePage;
        _hasMorePopular = pop.hasMore;
        _heroIndex = 0;
        _loadingMore = false;
        if (!_hasActiveStage && pop.items.isNotEmpty) {
          _activeRoom = pop.items.first;
        }
      });
      _syncMultiViewDefaults(pop.items);
      _showNotice('已切换第 $effectivePage 批热门推荐');
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _loadingMore = false;
        _loadMoreError = e is AppErrorDto ? e.detail : e.toString();
      });
      _showNotice('换一批失败：$e');
    }
  }

  void _openIptvChannelsScreen() {
    Navigator.of(context)
        .push(
          MaterialPageRoute<void>(
            builder: (ctx) => StatefulBuilder(
              builder: (ctx, setRouteState) => ChannelsScreen(
                client: _client,
                policy: _policy,
                isTvMode: _isTvMode,
                favoriteUrls: widget.uiPreferences.favoriteIptvUrls,
                onToggleFavoriteUrl: (streamUrl) {
                  final cur = [...widget.uiPreferences.favoriteIptvUrls];
                  final removed = cur.remove(streamUrl);
                  if (!removed) cur.insert(0, streamUrl);
                  widget.onUiPreferencesChanged?.call(
                    widget.uiPreferences.copyWith(favoriteIptvUrls: cur),
                  );
                  setRouteState(() {});
                  _showNotice(removed ? '已移出常看收藏' : '已加入 ★ 收藏频道');
                },
                onOpenChannel: (item) {
                  Navigator.of(ctx).pop();
                  _openRoom(item);
                },
                onOpenSettings: () {
                  Navigator.of(ctx).pop();
                  _selectTab(2);
                },
                onNotify: _showNotice,
              ),
            ),
          ),
        )
        .then((_) => _bumpVaultRevision());
  }

  Future<void> _probeFollowedRooms() async {
    if (_refreshingHome) return;
    setState(() => _refreshingHome = true);
    try {
      final followed = _feed
          .where((e) => e.isFollowed && e.platformId != 'vault')
          .map((e) => FollowRefDto(platformId: e.platformId, roomId: e.roomId))
          .toList();
      if (followed.isEmpty) {
        _showNotice('正在刷新直播列表…');
        await _hydrateFromBackend(isRefresh: true);
        if (mounted) _showNotice('直播列表已刷新');
        return;
      }
      _showNotice('正在刷新 ${followed.length} 个关注频道…');
      await _probeRoomsBatch(
        followed,
        requestId: 'manual_probe_${DateTime.now().millisecondsSinceEpoch}',
      );
      if (mounted) {
        _showNotice('关注频道状态已全部刷新');
      }
    } finally {
      if (mounted) setState(() => _refreshingHome = false);
    }
  }

  Future<void> _loadMoreHomeFeed() async {
    if (_loadingMore || _initialLoading) return;
    if (_showingDiscoveryFallback) {
      if (!_hasMorePopular) return;
      final nextPage = _popularPage + 1;
      setState(() {
        _loadingMore = true;
        _loadMoreError = null;
      });
      try {
        final pop = await _fetchPopularDiscoveryPage(
          nextPage,
          includePrivate: _policy.allowNsfw && !_isTvMode,
        );
        if (!mounted) return;
        final existing = _feed.map(_cardKey).toSet();
        final appended = pop.items
            .where((c) => existing.add(_cardKey(c)))
            .toList();
        setState(() {
          _feed = [..._feed, ...appended];
          _popularPage = nextPage;
          _hasMorePopular = pop.hasMore && appended.isNotEmpty;
          _loadingMore = false;
        });
      } on Object catch (e) {
        if (!mounted) return;
        setState(() {
          _loadingMore = false;
          _loadMoreError = e is AppErrorDto ? e.detail : e.toString();
        });
      }
      return;
    }

    if (!_hasMoreFollows || _followsCursor == null) return;
    setState(() {
      _loadingMore = true;
      _loadMoreError = null;
    });
    try {
      final page = await _client.listFollowsSummaryPage(
        cursor: _followsCursor,
        limit: 24,
        includePrivate: _policy.allowNsfw,
        isTvMode: _isTvMode,
      );
      if (!mounted) return;
      final existing = _feed.map(_cardKey).toSet();
      final appended = <LiveCardItem>[];
      final toProbe = <FollowRefDto>[];
      for (final f in page.items) {
        final card = _followToCard(f);
        if (existing.add(card.roomKey)) {
          appended.add(card);
          toProbe.add(FollowRefDto(platformId: f.platformId, roomId: f.roomId));
        }
      }
      setState(() {
        _feed = [..._feed, ...appended];
        _followsCursor = page.nextCursor;
        _hasMoreFollows = page.hasMore && appended.isNotEmpty;
        _loadingMore = false;
      });
      if (toProbe.isNotEmpty) {
        unawaited(
          _probeRoomsBatch(
            toProbe,
            requestId: 'follows_more_${DateTime.now().millisecondsSinceEpoch}',
          ),
        );
      }
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _loadingMore = false;
        _loadMoreError = e is AppErrorDto ? e.detail : e.toString();
      });
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.paused) {
      unawaited(_client.onAppPause());
      if (_policy.allowNsfw && !PrismPlatformBridge.inPipMode.value) {
        _lockPrivateSpaceNow();
      }
    } else if (state == AppLifecycleState.resumed) {
      unawaited(_client.onAppResume());
    }
  }

  @override
  void dispose() {
    PrismPlatformBridge.setMediaActionListener(null);
    unawaited(PrismPlatformBridge.stopMediaNotification());
    WidgetsBinding.instance.removeObserver(this);
    _homeScrollController.removeListener(_onHomeScroll);
    _homeScrollController.dispose();
    _eventSub?.cancel();
    _noticeTimer?.cancel();
    _multiView.dispose();
    super.dispose();
  }

  List<LiveCardItem> get _policyAllowedFeed => _feed
      .where((item) => _policy.allows(item.contentRating, isTvMode: _isTvMode))
      .toList();

  List<LiveCardItem> get _heroPool {
    final source = _selectedSpaceId == 'all'
        ? _policyAllowedFeed
        : _filteredFeed;
    final poolSource = source.isNotEmpty ? source : _policyAllowedFeed;
    return poolSource.take(4).toList();
  }

  List<LiveCardItem> get _filteredFeed {
    final space = _spaces.firstWhere(
      (s) => s.id == _selectedSpaceId,
      orElse: () => _spaces.first,
    );
    return _policyAllowedFeed.where((item) {
      if (space.id == 'all') return true;
      if (space.requiresNsfwOptIn) {
        return item.contentRating == ContentRating.nsfw;
      }
      if (item.customSpaceId == space.id) return true;
      if (space.domains.isEmpty) return false;
      return space.domains.contains(item.domain);
    }).toList();
  }

  void _showNotice(String text) {
    _noticeTimer?.cancel();
    setState(() => _notice = text);
    _noticeTimer = Timer(const Duration(milliseconds: 2200), () {
      if (mounted) setState(() => _notice = null);
    });
  }

  void _updateHero(int idx) {
    final pool = _heroPool;
    if (pool.isEmpty) return;
    final clamped = idx.clamp(0, pool.length - 1);
    setState(() => _heroIndex = clamped);
    widget.onDynamicSeedChanged?.call(Color(pool[clamped].accentColorValue));
  }

  void _openRoom(
    LiveCardItem item, {
    StageLayoutMode? mode,
    bool autoStartRecording = false,
  }) {
    HapticFeedback.selectionClick();
    setState(() {
      _activeRoom = item;
      _stageMode =
          mode ??
          (item.aspect == AspectProfile.portrait9x16
              ? StageLayoutMode.vertical
              : StageLayoutMode.cinema);
      _hasActiveStage = true;
      _stageOpen = true;
      _miniVisible = true;
      _miniAudioOnly = false;
      _miniPaused = false;
      _pendingAutoRecord = autoStartRecording;
      _expandedCardKey = null;
    });
    _syncMediaNotification();
    widget.onDynamicSeedChanged?.call(Color(item.accentColorValue));
  }

  void _startAudioOnlySession(LiveCardItem item) {
    HapticFeedback.selectionClick();
    setState(() {
      _activeRoom = item;
      _hasActiveStage = true;
      _stageOpen = false;
      _miniVisible = true;
      _miniAudioOnly = true;
      _miniPaused = false;
      _pendingAutoRecord = false;
      _expandedCardKey = null;
    });
    _syncMediaNotification();
    widget.onDynamicSeedChanged?.call(Color(item.accentColorValue));
    _showNotice('已进入纯音频后台听播：${item.creatorName}');
  }

  void _handleStageRoomChanged(LiveCardItem nextRoom) {
    if (!mounted) return;
    setState(() {
      _activeRoom = nextRoom;
      _pendingAutoRecord = false;
    });
    _syncMediaNotification();
    widget.onDynamicSeedChanged?.call(Color(nextRoom.accentColorValue));
  }

  void _handleRoomHydrated(LiveCardItem hydrated) {
    if (!mounted) return;
    final key = _cardKey(hydrated);
    setState(() {
      _feed = _feed
          .map(
            (item) => _cardKey(item) == key
                ? item.copyWith(
                    title: hydrated.title,
                    creatorName: hydrated.creatorName,
                    isLive: hydrated.isLive,
                    viewerLabel: hydrated.viewerLabel.isNotEmpty
                        ? hydrated.viewerLabel
                        : item.viewerLabel,
                    coverUrl: hydrated.coverUrl ?? item.coverUrl,
                    domain: hydrated.domain != ContentDomainKind.custom
                        ? hydrated.domain
                        : item.domain,
                    aspect: hydrated.aspect != AspectProfile.auto
                        ? hydrated.aspect
                        : item.aspect,
                  )
                : item,
          )
          .toList();
      if (_activeRoom != null && _cardKey(_activeRoom!) == key) {
        _activeRoom = _activeRoom!.copyWith(
          title: hydrated.title,
          creatorName: hydrated.creatorName,
          isLive: hydrated.isLive,
          viewerLabel: hydrated.viewerLabel.isNotEmpty
              ? hydrated.viewerLabel
              : _activeRoom!.viewerLabel,
          coverUrl: hydrated.coverUrl ?? _activeRoom!.coverUrl,
        );
      }
    });
  }

  void _collapseStage() {
    setState(() {
      _stageOpen = false;
      _miniVisible = true;
      _pendingAutoRecord = false;
    });
    _showNotice('画面已收起至灵动声画条');
  }

  final Map<String, int> _followMutationSeq = {};

  void _toggleFollow(LiveCardItem target) {
    final key = _cardKey(target);
    final currentInFeed = _feed.cast<LiveCardItem?>().firstWhere(
      (e) => e != null && _cardKey(e) == key,
      orElse: () => null,
    );
    final prevFollowed = currentInFeed?.isFollowed ?? target.isFollowed;
    final nowFollowed = !prevFollowed;
    final seq = (_followMutationSeq[key] ?? 0) + 1;
    _followMutationSeq[key] = seq;

    void applyState(bool followed) {
      if (!mounted) return;
      setState(() {
        final exists = _feed.any((e) => _cardKey(e) == key);
        if (exists) {
          _feed = _feed
              .map(
                (item) => _cardKey(item) == key
                    ? item.copyWith(isFollowed: followed)
                    : item,
              )
              .toList();
        } else if (followed) {
          _feed = [target.copyWith(isFollowed: true), ..._feed];
        }
        if (_activeRoom != null && _cardKey(_activeRoom!) == key) {
          _activeRoom = _activeRoom!.copyWith(isFollowed: followed);
        }
      });
    }

    applyState(nowFollowed);
    final fut = nowFollowed
        ? _client.upsertFollow(
            FollowSummaryDto(
              platformId: target.platformId,
              roomId: target.roomId,
              creatorName: target.creatorName,
              title: target.title,
              coverUrl: target.coverUrl,
              domain: target.domain,
              aspect: target.aspect,
              contentRating: target.contentRating,
              customSpaceId: target.customSpaceId,
              followedAtMs: DateTime.now().millisecondsSinceEpoch,
            ),
            domain: target.domain,
            aspect: target.aspect,
            contentRating: target.contentRating,
          )
        : _client.removeFollow(target.platformId, target.roomId);

    fut
        .then((_) {
          if (_followMutationSeq[key] != seq) return;
          _bumpVaultRevision();
          _showNotice(nowFollowed ? '已关注 ${target.creatorName}' : '已取消关注');
        })
        .catchError((Object e) {
          if (_followMutationSeq[key] != seq) return;
          applyState(prevFollowed);
          _showNotice('操作失败已回滚：$e');
        });
  }

  Future<void> _openCreateSpaceDialog({LiveCardItem? moveItemAfter}) async {
    final p = PrismPalette.of(context);
    final ctrl = TextEditingController();
    final createdName = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        backgroundColor: p.sheet,
        title: Text('新建自定义空间', style: TextStyle(color: p.textPrimary)),
        content: TextField(
          controller: ctrl,
          autofocus: true,
          style: TextStyle(color: p.textPrimary, fontSize: 13.5),
          decoration: InputDecoration(
            hintText: '例如：深夜电台、户外露营、常看赛事',
            hintStyle: TextStyle(color: p.textMuted, fontSize: 12.5),
          ),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(),
            child: Text('取消', style: TextStyle(color: p.textMuted)),
          ),
          TextButton(
            onPressed: () => Navigator.of(ctx).pop(ctrl.text.trim()),
            child: Text('创建', style: TextStyle(color: p.textPrimary)),
          ),
        ],
      ),
    );
    ctrl.dispose();
    if (createdName == null || createdName.isEmpty || !mounted) return;
    final id = 'space_${DateTime.now().millisecondsSinceEpoch}';
    final dto = SpaceCollectionDto(id: id, name: createdName, icon: 'folder');
    try {
      await _client.upsertSpace(dto, sortOrder: _spaces.length + 1);
      if (!mounted) return;
      final newItem = SpaceItem(
        id: id,
        name: createdName,
        subtitle: '自定义空间',
        domains: const [],
        isCustom: true,
      );
      setState(() {
        final privIdx = _spaces.indexWhere((s) => s.requiresNsfwOptIn);
        if (privIdx >= 0) {
          _spaces = [
            ..._spaces.sublist(0, privIdx),
            newItem,
            ..._spaces.sublist(privIdx),
          ];
        } else {
          _spaces = [..._spaces, newItem];
        }
      });
      if (moveItemAfter != null) {
        await _assignItemToSpace(moveItemAfter, id, createdName);
      } else {
        setState(() => _selectedSpaceId = id);
        _showNotice('已创建空间「$createdName」');
      }
    } on Object catch (e) {
      _showNotice('创建空间失败：$e');
    }
  }

  Future<void> _assignItemToSpace(
    LiveCardItem item,
    String? spaceId,
    String spaceLabel,
  ) async {
    final key = _cardKey(item);
    final prevSpace = item.customSpaceId;
    final prevFollowed = item.isFollowed;

    setState(() {
      _expandedCardKey = null;
      _feed = _feed
          .map(
            (e) => _cardKey(e) == key
                ? e.copyWith(
                    isFollowed: true,
                    customSpaceId: spaceId,
                    clearCustomSpaceId: spaceId == null,
                  )
                : e,
          )
          .toList();
    });

    try {
      if (!prevFollowed) {
        await _client.upsertFollow(
          FollowSummaryDto(
            platformId: item.platformId,
            roomId: item.roomId,
            creatorName: item.creatorName,
            title: item.title,
            coverUrl: item.coverUrl,
            domain: item.domain,
            aspect: item.aspect,
            contentRating: item.contentRating,
            customSpaceId: spaceId,
            followedAtMs: DateTime.now().millisecondsSinceEpoch,
          ),
        );
      } else {
        await _client.moveFollowsToSpace([
          FollowRefDto(platformId: item.platformId, roomId: item.roomId),
        ], spaceId);
      }
      _showNotice(spaceId == null ? '已移出自定义空间' : '已移至「$spaceLabel」空间');
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _feed = _feed
            .map(
              (el) => _cardKey(el) == key
                  ? el.copyWith(
                      isFollowed: prevFollowed,
                      customSpaceId: prevSpace,
                      clearCustomSpaceId: prevSpace == null,
                    )
                  : el,
            )
            .toList();
      });
      _showNotice('移动空间失败：$e');
    }
  }

  void _openMoveToSpaceSheet(LiveCardItem item) {
    final p = PrismPalette.of(context);
    final privateUnlocked = _policy.allowNsfw && !_isTvMode;
    final targetSpaces = _spaces
        .where(
          (s) => s.id != 'all' && (!s.requiresNsfwOptIn || privateUnlocked),
        )
        .toList();

    showModalBottomSheet<void>(
      context: context,
      backgroundColor: Colors.transparent,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
          child: PrismOpticalSurface(
            color: p.sheet,
            radius: PrismTheme.sheetRadius,
            elevatedShadow: true,
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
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
                const SizedBox(height: 14),
                Row(
                  mainAxisAlignment: MainAxisAlignment.spaceBetween,
                  children: [
                    Expanded(
                      child: Text(
                        '移动「${item.creatorName}」至空间',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 16.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                    TextButton.icon(
                      onPressed: () {
                        Navigator.of(ctx).pop();
                        unawaited(_openCreateSpaceDialog(moveItemAfter: item));
                      },
                      icon: const Icon(Icons.add_rounded, size: 16),
                      label: const Text('新建空间'),
                    ),
                  ],
                ),
                const SizedBox(height: 8),
                for (final sp in targetSpaces)
                  Padding(
                    padding: const EdgeInsets.only(bottom: 8),
                    child: ExpressivePressable(
                      pressedScale: 0.98,
                      onTap: () {
                        Navigator.of(ctx).pop();
                        unawaited(_assignItemToSpace(item, sp.id, sp.name));
                      },
                      child: Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 14,
                          vertical: 11,
                        ),
                        decoration: BoxDecoration(
                          color: item.customSpaceId == sp.id
                              ? p.pillActiveBg
                              : p.pillIdleBg,
                          borderRadius: BorderRadius.circular(16),
                        ),
                        child: Row(
                          mainAxisAlignment: MainAxisAlignment.spaceBetween,
                          children: [
                            Text(
                              sp.name,
                              style: TextStyle(
                                color: item.customSpaceId == sp.id
                                    ? p.pillActiveFg
                                    : p.textPrimary,
                                fontSize: 13.5,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                            if (item.customSpaceId == sp.id)
                              Icon(
                                Icons.check_rounded,
                                size: 17,
                                color: p.pillActiveFg,
                              ),
                          ],
                        ),
                      ),
                    ),
                  ),
                if (item.customSpaceId != null)
                  ExpressivePressable(
                    pressedScale: 0.98,
                    onTap: () {
                      Navigator.of(ctx).pop();
                      unawaited(_assignItemToSpace(item, null, '全部关注'));
                    },
                    child: Container(
                      width: double.infinity,
                      padding: const EdgeInsets.symmetric(vertical: 11),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: p.pillIdleBg,
                        borderRadius: BorderRadius.circular(16),
                        border: Border.all(color: p.specularBorder),
                      ),
                      child: Text(
                        '移出自定义分组',
                        style: TextStyle(
                          color: p.textMuted,
                          fontSize: 13,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  void _lockPrivateSpaceNow() {
    HapticFeedback.mediumImpact();
    final nextPolicy = _policy.copyWith(allowNsfw: false);
    setState(() {
      _policy = nextPolicy;
      if (_selectedSpaceId == 'private') _selectedSpaceId = 'all';
      if (_activeRoom?.contentRating == ContentRating.nsfw) {
        _stageOpen = false;
        _hasActiveStage = false;
        _miniVisible = false;
        final safe = _feed
            .where((e) => e.contentRating != ContentRating.nsfw)
            .toList();
        _activeRoom = safe.isNotEmpty ? safe.first : null;
      }
    });
    unawaited(_client.setContentFilterPolicy(nextPolicy));
    unawaited(
      _client.loadPluginsFromStore(policy: nextPolicy, isTvMode: _isTvMode),
    );
    _showNotice('私密空间已清屏锁定');
  }

  void _openOmniSearchSheet({String initialQuery = ''}) {
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (ctx) => _OmniSearchSheet(
        client: _client,
        includePrivate: _policy.allowNsfw && !_isTvMode,
        isTvMode: _isTvMode,
        initialQuery: initialQuery,
        followedKeys: _feed.where((e) => e.isFollowed).map(_cardKey).toSet(),
        roomSummaryToCard: _roomSummaryToCard,
        onOpenRoom: (card) {
          Navigator.of(ctx).pop();
          _openRoom(card);
        },
        onToggleFollow: _toggleFollow,
        onNotify: _showNotice,
      ),
    );
  }

  Future<void> _pasteClipboardQuickOpen() async {
    final data = await Clipboard.getData(Clipboard.kTextPlain);
    final raw = data?.text?.trim() ?? '';
    if (raw.isEmpty) {
      _openOmniSearchSheet();
      return;
    }
    final resolved = await _client.resolveLiveInput(raw);
    if (!mounted) return;
    if (resolved != null) {
      RoomSummary? detail;
      try {
        detail = await _client.fetchRoomDetail(
          resolved.platformId,
          resolved.roomId,
          includePrivate: _policy.allowNsfw && !_isTvMode,
          isTvMode: _isTvMode,
          requestId: 'clipboard_resolve',
        );
      } on Object {
        detail = null;
      }
      if (!mounted) return;
      final card = detail != null
          ? _roomSummaryToCard(detail)
          : LiveCardItem(
              platformId: resolved.platformId,
              roomId: resolved.roomId,
              platformLabel: resolved.platformId.toUpperCase(),
              title: '剪贴板直达 · ${resolved.platformId}:${resolved.roomId}',
              creatorName: resolved.platformId.toUpperCase(),
              domain: ContentDomainKind.custom,
              aspect: AspectProfile.landscape16x9,
              isFollowed: false,
            );
      _openRoom(card);
    } else {
      _openOmniSearchSheet(initialQuery: raw);
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final statusOverlay = (p.isLight && !_stageOpen && _selectedTab != 0)
        ? SystemUiOverlayStyle.dark
        : SystemUiOverlayStyle.light;

    return AnnotatedRegion<SystemUiOverlayStyle>(
      value: statusOverlay.copyWith(
        statusBarColor: Colors.transparent,
        systemNavigationBarColor: Colors.transparent,
      ),
      child: PopScope(
        canPop: false,
        onPopInvokedWithResult: (didPop, _) {
          if (didPop) return;
          if (_stageOpen) {
            return;
          }
          if (_expandedCardKey != null) {
            setState(() => _expandedCardKey = null);
            return;
          }
          if (_selectedTab != 0) {
            _selectTab(0);
            return;
          }
          final now = DateTime.now();
          if (_lastBackPressedAt != null &&
              now.difference(_lastBackPressedAt!) <
                  const Duration(seconds: 2)) {
            SystemNavigator.pop();
          } else {
            _lastBackPressedAt = now;
            _showNotice('再按一次返回键退出应用');
          }
        },
        child: LayoutBuilder(
        builder: (context, rootConstraints) {
          final useSideRail = rootConstraints.maxWidth >= 600;
          bool textInputFocused() {
            final focus = FocusManager.instance.primaryFocus;
            final ctx = focus?.context;
            if (ctx == null) return false;
            return ctx.widget is EditableText ||
                ctx.findAncestorWidgetOfExactType<EditableText>() != null;
          }

          return CallbackShortcuts(
            bindings: <ShortcutActivator, VoidCallback>{
              const SingleActivator(LogicalKeyboardKey.digit1): () {
                if (!_stageOpen && !textInputFocused()) _selectTab(0);
              },
              const SingleActivator(LogicalKeyboardKey.digit2): () {
                if (!_stageOpen && !textInputFocused()) _selectTab(1);
              },
              const SingleActivator(LogicalKeyboardKey.digit3): () {
                if (!_stageOpen && !textInputFocused()) _selectTab(2);
              },
              const SingleActivator(LogicalKeyboardKey.slash): () {
                if (!_stageOpen && !textInputFocused()) _openOmniSearchSheet();
              },
            },
            child: Focus(
              autofocus: true,
              child: Scaffold(
                backgroundColor: p.canvas,
                body: Stack(
                  children: [
                    // Main responsive layout
                    Row(
                      children: [
                        if (useSideRail && !_stageOpen)
                          _buildSideRail(context, p),
                        Expanded(
                          child: IndexedStack(
                            index: _selectedTab,
                            children: [
                              TickerMode(
                                enabled: _selectedTab == 0 && !_stageOpen,
                                child: _buildHomeView(
                                  context,
                                  p,
                                  isWide: useSideRail,
                                ),
                              ),
                              _mountedTabs.contains(1)
                                  ? TickerMode(
                                      enabled: _selectedTab == 1 && !_stageOpen,
                                      child: DiscoverScreen(
                                        client: _client,
                                        includePrivate:
                                            _policy.allowNsfw && !_isTvMode,
                                        isTvMode: _isTvMode,
                                        vaultRevision: _vaultRevision,
                                        rooms: _policyAllowedFeed,
                                        followedKeys: _feed
                                            .where((e) => e.isFollowed)
                                            .map(_cardKey)
                                            .toSet(),
                                        animateArtwork: widget.animateArtwork,
                                        onOpenRoom: _openRoom,
                                        onToggleFollow: _toggleFollow,
                                        onSelectDomain: (dom) {
                                          final matches = _policyAllowedFeed
                                              .where((r) => r.domain == dom)
                                              .toList();
                                          if (matches.isNotEmpty) {
                                            _openRoom(matches.first);
                                          } else {
                                            _showNotice(
                                              '当前列表暂无该品类在播房间，可在漫游列表切换站点探索',
                                            );
                                          }
                                        },
                                        onNotify: _showNotice,
                                        onOpenPassport: (plat) {
                                          _selectTab(2);
                                          _showNotice(
                                            '请在「片库 → 站点通行证」完成 $plat 登录',
                                          );
                                        },
                                      ),
                                    )
                                  : const SizedBox.shrink(),
                              _mountedTabs.contains(2)
                                  ? TickerMode(
                                      enabled: _selectedTab == 2 && !_stageOpen,
                                      child: SettingsScreen(
                                client: _client,
                                coreVersion: widget.coreVersion,
                                appFilesDir: widget.appFilesDir,
                                nativeConnected: widget.nativeConnected,
                                vaultRevision: _vaultRevision,
                                policy: _policy,
                                isTvMode: _isTvMode,
                                themeMode: widget.themeMode,
                                aesthetic: widget.aesthetic,
                                uiPreferences: widget.uiPreferences,
                                onUiPreferencesChanged:
                                    widget.onUiPreferencesChanged,
                                activeRecordings: _activeRecordings,
                                onThemeModeChanged: widget.onThemeModeChanged,
                                onAestheticChanged: widget.onAestheticChanged,
                                onPolicyChanged: (next) {
                                  setState(() {
                                    _policy = next;
                                    _vaultRevision++;
                                    if (!next.allowNsfw &&
                                        _selectedSpaceId == 'private') {
                                      _selectedSpaceId = 'all';
                                    }
                                  });
                                  unawaited(
                                    _client.setContentFilterPolicy(next),
                                  );
                                  unawaited(
                                    _client.loadPluginsFromStore(
                                      policy: next,
                                      isTvMode: _isTvMode,
                                    ),
                                  );
                                  if (!_usePreviewSeed) {
                                    unawaited(
                                      _hydrateFromBackend(isRefresh: true),
                                    );
                                  }
                                },
                                onTvModePreviewChanged: (v) {
                                  final nextPolicy = v
                                      ? _policy.copyWith(tvSafeLock: true)
                                      : _policy;
                                  setState(() {
                                    _isTvMode = v;
                                    _policy = nextPolicy;
                                    _vaultRevision++;
                                    if (v && _selectedSpaceId == 'private') {
                                      _selectedSpaceId = 'all';
                                    }
                                  });
                                  widget.onUiPreferencesChanged?.call(
                                    widget.uiPreferences.copyWith(isTvMode: v),
                                  );
                                  unawaited(
                                    _client.setContentFilterPolicy(nextPolicy),
                                  );
                                  unawaited(
                                    _client.loadPluginsFromStore(
                                      policy: nextPolicy,
                                      isTvMode: v,
                                    ),
                                  );
                                  if (!_usePreviewSeed) {
                                    unawaited(
                                      _hydrateFromBackend(isRefresh: true),
                                    );
                                  }
                                },
                                onOpenChannel: _openRoom,
                                onTriggerBackupImport: () =>
                                    unawaited(_probeFollowedRooms()),
                                onFollowsChanged: () {
                                  _bumpVaultRevision();
                                  unawaited(
                                    _hydrateFromBackend(isRefresh: true),
                                  );
                                },
                                onRecordingsChanged: () {
                                  _bumpVaultRevision();
                                  unawaited(_refreshRecordings());
                                },
                                onNotify: _showNotice,
                                onProxyPresetChanged:
                                    (preset, proxyUrl, {routingMode}) {
                                      final mode =
                                          preset == NetworkProxyPreset.direct
                                          ? 'direct'
                                          : (routingMode ??
                                                widget
                                                    .uiPreferences
                                                    .proxyRoutingMode);
                                      unawaited(
                                        _client
                                            .setNetworkProxy(
                                              proxyUrl,
                                              routingMode: mode,
                                            )
                                            .then((_) {
                                              final modeLabel = switch (mode) {
                                                'global_proxy' => '全局代理',
                                                'direct' => '全部直连',
                                                _ => '国内直连·海外代理',
                                              };
                                              _showNotice(
                                                proxyUrl == null
                                                    ? '网络路由：$modeLabel（直连）'
                                                    : '网络路由：$modeLabel · $proxyUrl',
                                              );
                                            })
                                            .catchError((Object err) {
                                              final detail = err is AppErrorDto
                                                  ? err.detail
                                                  : '$err';
                                              _showNotice(
                                                '代理地址无效（已拒绝静默直连）：$detail',
                                              );
                                            }),
                                      );
                                    },
                                  ),
                                )
                                  : const SizedBox.shrink(),
                            ],
                          ),
                        ),
                      ],
                    ),

                    // Top 2px streaming progress hairline
                    if (_probeProgress > 0)
                      Positioned(
                        top: 0,
                        left: 0,
                        right: 0,
                        child: SafeArea(
                          bottom: false,
                          child: SizedBox(
                            height: 2,
                            child: LinearProgressIndicator(
                              value: _probeProgress,
                              backgroundColor: Colors.transparent,
                              valueColor: AlwaysStoppedAnimation(p.liveRed),
                            ),
                          ),
                        ),
                      ),

                    // Soft bottom fade scrim beneath floating dock so scrolled text settles cleanly
                    if (!useSideRail && !_stageOpen)
                      Positioned(
                        key: const ValueKey<String>('dock_bottom_scrim'),
                        left: 0,
                        right: 0,
                        bottom: 0,
                        height: 158,
                        child: IgnorePointer(
                          child: DecoratedBox(
                            decoration: BoxDecoration(
                              gradient: LinearGradient(
                                begin: Alignment.topCenter,
                                end: Alignment.bottomCenter,
                                colors: [
                                  p.canvas.withValues(alpha: 0.0),
                                  p.canvas.withValues(alpha: 0.72),
                                  p.canvas.withValues(alpha: 0.96),
                                ],
                              ),
                            ),
                          ),
                        ),
                      ),

                    // Docked Dynamic-Island Live Capsule + 3+1 Optical Floating Dock (Mobile)
                    if (!useSideRail && !_stageOpen)
                      Positioned(
                        key: const ValueKey<String>('dock_floating_shell'),
                        left: 14,
                        right: 14,
                        bottom: MediaQuery.paddingOf(context).bottom + 12,
                        child: Column(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            if (_miniVisible && _activeRoom != null) ...[
                              _buildMiniPlayerWidget(_activeRoom!),
                              const SizedBox(height: 10),
                            ],
                            _buildFloatingDock(p),
                          ],
                        ),
                      ),

                    // Floating Dynamic-Island Live Capsule on Wide Foldable / Desktop layouts
                    if (useSideRail &&
                        !_stageOpen &&
                        _miniVisible &&
                        _activeRoom != null)
                      Positioned(
                        right: 20,
                        bottom: 20,
                        width: 360,
                        child: _buildMiniPlayerWidget(_activeRoom!),
                      ),

                    // Immersive 3-Mode Live Stage Overlay (stable key so vertical swipe
                    // channel switching never unmounts PlayerScreen or resets PageView).
                    if (_hasActiveStage && _activeRoom != null)
                      Positioned.fill(
                        key: const ValueKey<String>('active_live_stage'),
                        child: Offstage(
                          offstage: !_stageOpen,
                          child: TickerMode(
                            enabled: _stageOpen,
                            child: PlayerScreen(
                              item: _activeRoom!,
                              client: _client,
                              appFilesDir: widget.appFilesDir,
                              initialMode: _stageMode,
                              queue: _policyAllowedFeed,
                              multiViewController: _multiView,
                              includePrivate: _policy.allowNsfw && !_isTvMode,
                              isTvMode: _isTvMode,
                              enablePreviewSeed: _usePreviewSeed,
                              isCollapsed: !_stageOpen,
                              audioOnly: _miniAudioOnly && !_stageOpen,
                              autoStartRecording: _pendingAutoRecord,
                              isBackgroundPaused: _miniPaused,
                              uiPreferences: widget.uiPreferences,
                              onUiPreferencesChanged:
                                  widget.onUiPreferencesChanged,
                              animateArtwork: widget.animateArtwork,
                              onCollapseToMiniPlayer: _collapseStage,
                              onActiveRoomChanged: _handleStageRoomChanged,
                              onRoomHydrated: _handleRoomHydrated,
                              onToggleFollow: _toggleFollow,
                              onRecordingChanged: () {
                                _bumpVaultRevision();
                                unawaited(_refreshRecordings());
                              },
                              onPlayAudioOnlyCollapse: _startAudioOnlySession,
                              onNotify: _showNotice,
                            ),
                          ),
                        ),
                      ),

                    // Floating global quick-stealth pill on Discover/Vault when Private Space is unlocked
                    if (!_stageOpen &&
                        _selectedTab != 0 &&
                        _policy.allowNsfw &&
                        !_isTvMode)
                      Positioned(
                        top: MediaQuery.paddingOf(context).top + 8,
                        right: 16,
                        child: ExpressivePressable(
                          pressedScale: 0.92,
                          onTap: _lockPrivateSpaceNow,
                          child: Container(
                            height: 30,
                            padding: const EdgeInsets.symmetric(horizontal: 11),
                            decoration: BoxDecoration(
                              color: const Color(0xDC18140E),
                              borderRadius: BorderRadius.circular(
                                PrismTheme.pillRadius,
                              ),
                              border: Border.all(
                                color: p.warnAmber.withValues(alpha: 0.50),
                              ),
                            ),
                            child: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                Icon(
                                  Icons.lock_rounded,
                                  size: 13,
                                  color: p.warnAmber,
                                ),
                                const SizedBox(width: 4),
                                Text(
                                  '一键隐身',
                                  style: TextStyle(
                                    color: p.warnAmber,
                                    fontSize: 11.5,
                                    fontWeight: FontWeight.w700,
                                  ),
                                ),
                              ],
                            ),
                          ),
                        ),
                      ),

                    // Minimal Dynamic Top Notification Pill
                    if (_notice != null)
                      Positioned(
                        top:
                            MediaQuery.paddingOf(context).top +
                            (_stageOpen ? 58 : 52),
                        left: 24,
                        right: 24,
                        child: IgnorePointer(
                          child: Center(
                            child: PrismOpticalSurface(
                              color: p.isLight
                                  ? const Color(0xEB09090B)
                                  : const Color(0xEE181822),
                              radius: PrismTheme.pillRadius,
                              borderColor: Colors.white.withValues(alpha: 0.16),
                              elevatedShadow: true,
                              padding: const EdgeInsets.symmetric(
                                horizontal: 16,
                                vertical: 8,
                              ),
                              child: Text(
                                _notice!,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: const TextStyle(
                                  color: Colors.white,
                                  fontSize: 12,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                  ],
                ),
              ),
            ),
          );
        },
      ),
    ),
  );
  }

  Widget _buildMiniPlayerWidget(LiveCardItem activeItem) {
    return _DynamicIslandMiniPlayer(
      item: activeItem,
      audioOnly: _miniAudioOnly,
      paused: _miniPaused,
      isLiveSession: _hasActiveStage,
      animate: widget.animateArtwork,
      onTapOpen: () => _openRoom(activeItem),
      onToggleAudio: () {
        HapticFeedback.selectionClick();
        if (_hasActiveStage) {
          setState(() => _miniPaused = !_miniPaused);
          _syncMediaNotification();
          _showNotice(_miniPaused ? '已暂停后台听播' : '已恢复后台听播');
        } else {
          _startAudioOnlySession(activeItem);
        }
      },
      onClose: () {
        setState(() {
          _miniVisible = false;
          _hasActiveStage = false;
          _stageOpen = false;
          _miniAudioOnly = false;
          _miniPaused = false;
          _pendingAutoRecord = false;
        });
        _syncMediaNotification();
      },
    );
  }

  Widget _buildHomeView(
    BuildContext context,
    PrismPalette p, {
    required bool isWide,
  }) {
    final pool = _heroPool;
    final hero = pool.isEmpty
        ? null
        : pool[_heroIndex.clamp(0, pool.length - 1)];
    final rawCards = _filteredFeed;
    final cards =
        (hero != null && _selectedSpaceId == 'all' && rawCards.length >= 4)
        ? rawCards
              .where((c) => _cardKey(c) != _cardKey(hero))
              .toList(growable: false)
        : rawCards;
    final topPad = MediaQuery.paddingOf(context).top;
    final privateUnlocked = _policy.allowNsfw && !_isTvMode;
    final visibleSpaces = _spaces
        .where((s) => !s.requiresNsfwOptIn || privateUnlocked)
        .toList();

    return RefreshIndicator(
      color: p.pillActiveFg,
      backgroundColor: p.pillActiveBg,
      onRefresh: () => _hydrateFromBackend(isRefresh: true),
      child: ListView(
        key: const PageStorageKey<String>('home_v3_scroll'),
        controller: _homeScrollController,
        physics: const AlwaysScrollableScrollPhysics(),
        padding: EdgeInsets.only(bottom: isWide ? 48 : 168),
        children: [
          // 1. Edge-to-Edge Bleeding Hero Spotlight Stage (4:5 Presence)
          _buildHeroSpotlight(
            context,
            p,
            hero: hero,
            pool: pool,
            topPad: topPad,
            privateUnlocked: privateUnlocked,
          ),

          // 2. Live Pulse Avatar Rings (linked to selected space + real thumbnails)
          if (rawCards.isNotEmpty) ...[
            const SizedBox(height: 6),
            SizedBox(
              height: 82,
              child: ListView.separated(
                scrollDirection: Axis.horizontal,
                padding: const EdgeInsets.symmetric(horizontal: 16),
                itemCount: rawCards.length,
                separatorBuilder: (_, __) => const SizedBox(width: 14),
                itemBuilder: (_, idx) {
                  final item = rawCards[idx];
                  final accent = Color(item.accentColorValue);
                  final avatarCover = item.resolvedCoverUrl;
                  final veiledAvatar =
                      item.contentRating == ContentRating.nsfw &&
                      _policy.blurNsfwThumbnails;
                  final mono = item.creatorName.trim().isEmpty
                      ? 'P'
                      : item.creatorName.characters.take(2).string.toUpperCase();
                  final monoFallback = Container(
                    alignment: Alignment.center,
                    color: accent.withValues(alpha: 0.85),
                    child: Text(
                      mono,
                      style: const TextStyle(
                        color: Colors.white,
                        fontSize: 12,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  );
                  return ExpressivePressable(
                    pressedScale: 0.92,
                    onTap: () {
                      if (idx < pool.length) _updateHero(idx);
                      _openRoom(item);
                    },
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Container(
                          padding: const EdgeInsets.all(2.2),
                          decoration: BoxDecoration(
                            shape: BoxShape.circle,
                            gradient: LinearGradient(
                              colors: [
                                item.isLive ? p.liveRed : p.textMuted,
                                accent,
                              ],
                            ),
                          ),
                          child: Container(
                            width: 48,
                            height: 48,
                            decoration: BoxDecoration(
                              shape: BoxShape.circle,
                              border: Border.all(color: p.canvas, width: 2.2),
                            ),
                            child: ClipOval(
                              child: (!veiledAvatar && avatarCover != null)
                                  ? Image.network(
                                      avatarCover,
                                      headers: coverHeadersFor(
                                        item.platformId,
                                        avatarCover,
                                      ),
                                      gaplessPlayback: true,
                                      fit: BoxFit.cover,
                                      errorBuilder: (_, __, ___) => monoFallback,
                                    )
                                  : monoFallback,
                            ),
                          ),
                        ),
                        const SizedBox(height: 6),
                        SizedBox(
                          width: 68,
                          child: Text(
                            item.creatorName,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            textAlign: TextAlign.center,
                            style: TextStyle(
                              color: p.textMuted,
                              fontSize: 11.5,
                              fontWeight: FontWeight.w500,
                            ),
                          ),
                        ),
                      ],
                    ),
                  );
                },
              ),
            ),
          ],

          // 3. Single-Row Monochrome Space Capsules + Create Space Pill
          const SizedBox(height: 10),
          SizedBox(
            height: 36,
            child: ListView.separated(
              scrollDirection: Axis.horizontal,
              padding: const EdgeInsets.symmetric(horizontal: 16),
              itemCount: visibleSpaces.length + 1,
              separatorBuilder: (_, __) => const SizedBox(width: 8),
              itemBuilder: (_, idx) {
                if (idx == visibleSpaces.length) {
                  return ExpressivePressable(
                    pressedScale: 0.94,
                    onTap: () => unawaited(_openCreateSpaceDialog()),
                    child: Container(
                      padding: const EdgeInsets.symmetric(horizontal: 13),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: p.pillIdleBg,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                        border: Border.all(color: p.specularBorder),
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Icon(
                            Icons.add_rounded,
                            size: 15,
                            color: p.textPrimary,
                          ),
                          const SizedBox(width: 3),
                          Text(
                            '空间',
                            style: TextStyle(
                              color: p.textPrimary,
                              fontSize: 12,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ],
                      ),
                    ),
                  );
                }
                final sp = visibleSpaces[idx];
                final active = sp.id == _selectedSpaceId;
                return ExpressivePressable(
                  pressedScale: 0.94,
                  onTap: () => setState(() => _selectedSpaceId = sp.id),
                  onLongPress: sp.isCustom
                      ? () async {
                          await _client.deleteSpace(sp.id);
                          if (!mounted) return;
                          setState(() {
                            _spaces = _spaces
                                .where((e) => e.id != sp.id)
                                .toList();
                            if (_selectedSpaceId == sp.id) {
                              _selectedSpaceId = 'all';
                            }
                          });
                          _showNotice('已删除空间「${sp.name}」');
                        }
                      : null,
                  child: AnimatedContainer(
                    duration: const Duration(milliseconds: 180),
                    padding: const EdgeInsets.symmetric(horizontal: 16),
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: active ? p.pillActiveBg : p.pillIdleBg,
                      borderRadius: BorderRadius.circular(
                        PrismTheme.pillRadius,
                      ),
                    ),
                    child: Text(
                      sp.name,
                      style: TextStyle(
                        color: active ? p.pillActiveFg : p.pillIdleFg,
                        fontSize: 12.5,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                );
              },
            ),
          ),
          if (_showingDiscoveryFallback && _feed.isNotEmpty) ...[
            const SizedBox(height: 12),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 18),
              child: Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Expanded(
                    child: Text(
                      '尚未关注主播 · 推荐全网热门，轻点爱心加入关注',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: p.textMuted,
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                  const SizedBox(width: 10),
                  GestureDetector(
                    onTap: () => unawaited(_rotateDiscoveryRecommendations()),
                    child: Text(
                      '换一批',
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 12,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                ],
              ),
            ),
          ],
          if (_selectedSpaceId == 'tv') ...[
            const SizedBox(height: 10),
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16),
              child: ExpressivePressable(
                pressedScale: 0.98,
                onTap: _openIptvChannelsScreen,
                child: PrismOpticalSurface(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 14,
                    vertical: 11,
                  ),
                  child: Row(
                    children: [
                      Icon(
                        Icons.live_tv_rounded,
                        size: 18,
                        color: p.textPrimary,
                      ),
                      const SizedBox(width: 10),
                      Expanded(
                        child: Text(
                          'IPTV 与 XMLTV 节目单中心',
                          style: TextStyle(
                            color: p.textPrimary,
                            fontSize: 13,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                      ),
                      Text(
                        '打开 IPTV 与节目单',
                        style: TextStyle(
                          color: p.textMuted,
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(width: 4),
                      Icon(
                        Icons.chevron_right_rounded,
                        size: 16,
                        color: p.textMuted,
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ],
          const SizedBox(height: 14),

          // 4. Loading / Error+Retry / Empty / Frameless Bento Poster Feed
          if (_initialLoading && _feed.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16),
              child: PrismOpticalSurface(
                padding: const EdgeInsets.symmetric(
                  horizontal: 20,
                  vertical: 38,
                ),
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
                    const SizedBox(height: 12),
                    Text(
                      '正在同步关注列表与实时直播信号…',
                      style: TextStyle(
                        color: p.textMuted,
                        fontSize: 13,
                        fontWeight: FontWeight.w500,
                      ),
                    ),
                  ],
                ),
              ),
            )
          else if (_hydrationError != null && _feed.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16),
              child: PrismOpticalSurface(
                padding: const EdgeInsets.all(22),
                child: Column(
                  children: [
                    Icon(Icons.wifi_off_rounded, size: 32, color: p.warnAmber),
                    const SizedBox(height: 10),
                    Text(
                      '无法拉取直播流数据',
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 15,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                    const SizedBox(height: 6),
                    Text(
                      _hydrationError!,
                      maxLines: 3,
                      overflow: TextOverflow.ellipsis,
                      textAlign: TextAlign.center,
                      style: TextStyle(color: p.textMuted, fontSize: 12.5),
                    ),
                    const SizedBox(height: 14),
                    Row(
                      mainAxisAlignment: MainAxisAlignment.center,
                      children: [
                        ExpressivePressable(
                          onTap: () => _hydrateFromBackend(isRefresh: true),
                          child: Container(
                            height: 38,
                            padding: const EdgeInsets.symmetric(horizontal: 18),
                            alignment: Alignment.center,
                            decoration: BoxDecoration(
                              color: p.pillActiveBg,
                              borderRadius: BorderRadius.circular(
                                PrismTheme.pillRadius,
                              ),
                            ),
                            child: Text(
                              '重试连接',
                              style: TextStyle(
                                color: p.pillActiveFg,
                                fontSize: 12.5,
                                fontWeight: FontWeight.w700,
                              ),
                            ),
                          ),
                        ),
                        const SizedBox(width: 10),
                        ExpressivePressable(
                          onTap: _openOmniSearchSheet,
                          child: Container(
                            height: 38,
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
                              '链接直达',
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
                  ],
                ),
              ),
            )
          else if (cards.isEmpty)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16),
              child: PrismOpticalSurface(
                padding: const EdgeInsets.all(24),
                child: Column(
                  children: [
                    Icon(
                      Icons.favorite_border_rounded,
                      size: 32,
                      color: p.textMuted,
                    ),
                    const SizedBox(height: 10),
                    Text(
                      _selectedSpaceId == 'all' ? '暂无关注或推荐在播频道' : '该空间下暂无频道',
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 15,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                    const SizedBox(height: 6),
                    Text(
                      _selectedSpaceId == 'all'
                          ? '可前往「漫游」探索 34 个直播平台，或点击右下角搜索按钮粘贴直播链接直达。'
                          : (_selectedSpaceId == 'tv'
                                ? '打开 IPTV 与节目单中心管理 M3U 订阅与 XMLTV 实时节目单。'
                                : '可在任意直播卡片展开「••• → 分组」将主播移入此空间。'),
                      textAlign: TextAlign.center,
                      style: TextStyle(color: p.textMuted, fontSize: 12.5),
                    ),
                    const SizedBox(height: 14),
                    Wrap(
                      alignment: WrapAlignment.center,
                      spacing: 8,
                      runSpacing: 8,
                      children: [
                        ExpressivePressable(
                          onTap: () {
                            if (_selectedSpaceId == 'tv') {
                              _openIptvChannelsScreen();
                            } else if (_selectedSpaceId != 'all') {
                              setState(() => _selectedSpaceId = 'all');
                            } else {
                              _selectTab(1);
                            }
                          },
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
                              _selectedSpaceId == 'tv'
                                  ? '管理与播放 IPTV 频道'
                                  : (_selectedSpaceId != 'all'
                                        ? '返回全部关注'
                                        : '前往漫游探索'),
                              style: TextStyle(
                                color: p.pillActiveFg,
                                fontSize: 12.5,
                                fontWeight: FontWeight.w700,
                              ),
                            ),
                          ),
                        ),
                        const SizedBox(width: 8),
                        ExpressivePressable(
                          onTap: _openOmniSearchSheet,
                          child: Container(
                            height: 36,
                            padding: const EdgeInsets.symmetric(horizontal: 14),
                            alignment: Alignment.center,
                            decoration: BoxDecoration(
                              color: p.pillIdleBg,
                              borderRadius: BorderRadius.circular(
                                PrismTheme.pillRadius,
                              ),
                              border: Border.all(color: p.specularBorder),
                            ),
                            child: Text(
                              '搜索 / 粘贴链接',
                              style: TextStyle(
                                color: p.textPrimary,
                                fontSize: 12.5,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                        ),
                        if (_selectedSpaceId == 'all') ...[
                          ExpressivePressable(
                            onTap: _pasteClipboardQuickOpen,
                            child: Container(
                              height: 36,
                              padding: const EdgeInsets.symmetric(
                                horizontal: 14,
                              ),
                              alignment: Alignment.center,
                              decoration: BoxDecoration(
                                color: p.pillIdleBg,
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
                                border: Border.all(color: p.specularBorder),
                              ),
                              child: Text(
                                '剪贴板直达',
                                style: TextStyle(
                                  color: p.textPrimary,
                                  fontSize: 12.5,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                            ),
                          ),
                          ExpressivePressable(
                            onTap: _openIptvChannelsScreen,
                            child: Container(
                              height: 36,
                              padding: const EdgeInsets.symmetric(
                                horizontal: 14,
                              ),
                              alignment: Alignment.center,
                              decoration: BoxDecoration(
                                color: p.pillIdleBg,
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
                                border: Border.all(color: p.specularBorder),
                              ),
                              child: Text(
                                '电视 M3U',
                                style: TextStyle(
                                  color: p.textPrimary,
                                  fontSize: 12.5,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                            ),
                          ),
                          ExpressivePressable(
                            onTap: () => _selectTab(2),
                            child: Container(
                              height: 36,
                              padding: const EdgeInsets.symmetric(
                                horizontal: 14,
                              ),
                              alignment: Alignment.center,
                              decoration: BoxDecoration(
                                color: p.pillIdleBg,
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
                                border: Border.all(color: p.specularBorder),
                              ),
                              child: Text(
                                '恢复备份',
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
              ),
            )
          else if (isWide)
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16),
              child: LayoutBuilder(
                builder: (_, constraints) {
                  final cols = constraints.maxWidth >= 980 ? 3 : 2;
                  const gap = 14.0;
                  final itemW =
                      (constraints.maxWidth - gap * (cols - 1)) / cols;
                  return Wrap(
                    spacing: gap,
                    runSpacing: gap,
                    children: [
                      for (final item in cards)
                        SizedBox(width: itemW, child: _buildCard(item)),
                    ],
                  );
                },
              ),
            )
          else
            Padding(
              padding: const EdgeInsets.symmetric(horizontal: 16),
              child: Column(
                children: [
                  for (final item in cards) ...[
                    _buildCard(item),
                    const SizedBox(height: 14),
                  ],
                ],
              ),
            ),

          if (_loadingMore)
            Padding(
              padding: const EdgeInsets.symmetric(vertical: 16),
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
          else if (_loadMoreError != null)
            Padding(
              padding: const EdgeInsets.only(bottom: 16),
              child: Center(
                child: ExpressivePressable(
                  onTap: _loadMoreHomeFeed,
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
            ),
        ],
      ),
    );
  }

  Widget _buildHeroSpotlight(
    BuildContext context,
    PrismPalette p, {
    required LiveCardItem? hero,
    required List<LiveCardItem> pool,
    required double topPad,
    required bool privateUnlocked,
  }) {
    final heroCover = hero?.resolvedCoverUrl;
    final onlineCount = _policyAllowedFeed.where((e) => e.isLive).length;

    return GestureDetector(
      onHorizontalDragEnd: (details) {
        if (pool.length <= 1) return;
        final vx = details.primaryVelocity ?? 0;
        if (vx < -220) {
          _updateHero((_heroIndex + 1) % pool.length);
        } else if (vx > 220) {
          _updateHero((_heroIndex - 1 + pool.length) % pool.length);
        }
      },
      child: SizedBox(
      height: 368,
      width: double.infinity,
      child: Stack(
        fit: StackFit.expand,
        children: [
          if (hero != null &&
              heroCover != null &&
              hero.contentRating != ContentRating.nsfw)
            Image.network(
              heroCover,
              headers: coverHeadersFor(hero.platformId, heroCover),
              gaplessPlayback: true,
              fit: BoxFit.cover,
              frameBuilder: (ctx, child, frame, wasSync) =>
                  wasSync || frame != null
                  ? child
                  : CinemaStageArtwork(
                      scene: hero.resolvedScene,
                      animate: widget.animateArtwork,
                    ),
              errorBuilder: (_, __, ___) => CinemaStageArtwork(
                scene: hero.resolvedScene,
                animate: widget.animateArtwork,
              ),
            )
          else
            CinemaStageArtwork(
              scene: hero?.resolvedScene ?? ArtworkScene.auroraMountain,
              animate: widget.animateArtwork,
            ),
          // High-contrast dark readability gradient behind Hero text across both dark & light themes
          DecoratedBox(
            decoration: BoxDecoration(
              gradient: LinearGradient(
                begin: Alignment.topCenter,
                end: Alignment.bottomCenter,
                stops: const [0.0, 0.30, 0.68, 1.0],
                colors: [
                  const Color(0xFF070709).withValues(alpha: 0.45),
                  Colors.transparent,
                  const Color(0xFF070709).withValues(alpha: 0.78),
                  p.isLight ? const Color(0xE80A0A10) : p.canvas,
                ],
              ),
            ),
          ),
          // Floating minimal top chrome over Hero
          Positioned(
            top: topPad + 10,
            left: 16,
            right: 16,
            child: Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                Container(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 6,
                  ),
                  decoration: BoxDecoration(
                    color: const Color(0x88121218),
                    borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
                    border: Border.all(
                      color: Colors.white.withValues(alpha: 0.14),
                    ),
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      const Text(
                        'PRISM',
                        style: TextStyle(
                          color: Colors.white,
                          fontSize: 13.5,
                          fontWeight: FontWeight.w800,
                          letterSpacing: 2.2,
                        ),
                      ),
                      const SizedBox(width: 8),
                      Container(
                        width: 3.5,
                        height: 3.5,
                        decoration: BoxDecoration(
                          color: Colors.white.withValues(alpha: 0.50),
                          shape: BoxShape.circle,
                        ),
                      ),
                      const SizedBox(width: 8),
                      Text(
                        '$onlineCount 在线',
                        style: TextStyle(
                          color: Colors.white.withValues(alpha: 0.88),
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                          fontFeatures: PrismTheme.tabularFeatures,
                        ),
                      ),
                    ],
                  ),
                ),
                Row(
                  children: [
                    if (privateUnlocked) ...[
                      ExpressivePressable(
                        pressedScale: 0.92,
                        onTap: _lockPrivateSpaceNow,
                        child: Container(
                          height: 32,
                          padding: const EdgeInsets.symmetric(horizontal: 11),
                          decoration: BoxDecoration(
                            color: const Color(0xC218140E),
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                            border: Border.all(
                              color: p.warnAmber.withValues(alpha: 0.45),
                            ),
                          ),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Icon(
                                Icons.lock_rounded,
                                size: 13,
                                color: p.warnAmber,
                              ),
                              const SizedBox(width: 5),
                              Text(
                                '隐身',
                                style: TextStyle(
                                  color: p.warnAmber,
                                  fontSize: 12,
                                  fontWeight: FontWeight.w700,
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                      const SizedBox(width: 8),
                    ],
                    ExpressivePressable(
                      pressedScale: 0.90,
                      onTap: () => unawaited(_probeFollowedRooms()),
                      child: Semantics(
                        button: true,
                        label: '刷新直播状态',
                        child: Container(
                          width: 34,
                          height: 34,
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: const Color(0x9A121218),
                            shape: BoxShape.circle,
                            border: Border.all(
                              color: Colors.white.withValues(alpha: 0.16),
                            ),
                          ),
                          child: _refreshingHome
                              ? const SizedBox(
                                  width: 15,
                                  height: 15,
                                  child: CircularProgressIndicator(
                                    strokeWidth: 2,
                                    color: Colors.white,
                                  ),
                                )
                              : const Icon(
                                  Icons.refresh_rounded,
                                  size: 17,
                                  color: Colors.white,
                                ),
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    ExpressivePressable(
                      pressedScale: 0.90,
                      onTap: hero != null
                          ? () =>
                                _openRoom(hero, mode: StageLayoutMode.director)
                          : _openOmniSearchSheet,
                      child: Semantics(
                        button: true,
                        label: '多画面导播台',
                        child: Container(
                          width: 34,
                          height: 34,
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: const Color(0x9A121218),
                            shape: BoxShape.circle,
                            border: Border.all(
                              color: Colors.white.withValues(alpha: 0.16),
                            ),
                          ),
                          child: const Icon(
                            Icons.grid_view_rounded,
                            size: 17,
                            color: Colors.white,
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ],
            ),
          ),
          // Hero Editorial Title & CTAs
          Positioned(
            left: 16,
            right: 16,
            bottom: 14,
            child: hero != null
                ? Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Row(
                        children: [
                          Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 10,
                              vertical: 4,
                            ),
                            decoration: BoxDecoration(
                              color: hero.isLive
                                  ? p.liveRed
                                  : Colors.black.withValues(alpha: 0.56),
                              borderRadius: BorderRadius.circular(
                                PrismTheme.pillRadius,
                              ),
                            ),
                            child: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                CircleAvatar(
                                  radius: 2.8,
                                  backgroundColor: hero.isLive
                                      ? Colors.white
                                      : Colors.white54,
                                ),
                                const SizedBox(width: 5),
                                Text(
                                  hero.isLive ? 'LIVE' : 'OFFLINE',
                                  style: const TextStyle(
                                    color: Colors.white,
                                    fontSize: 11,
                                    fontWeight: FontWeight.w800,
                                    letterSpacing: 0.6,
                                  ),
                                ),
                              ],
                            ),
                          ),
                          const SizedBox(width: 8),
                          Flexible(
                            child: Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 10,
                                vertical: 4,
                              ),
                              decoration: BoxDecoration(
                                color: Colors.black.withValues(alpha: 0.44),
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
                                border: Border.all(
                                  color: Colors.white.withValues(alpha: 0.14),
                                ),
                              ),
                              child: Text(
                                hero.viewerLabel.isEmpty ||
                                        hero.viewerLabel == 'LIVE'
                                    ? '${hero.specBadge} · 正在直播'
                                    : '${hero.specBadge} · ${hero.viewerLabel}在看',
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: const TextStyle(
                                  color: Colors.white,
                                  fontSize: 11.5,
                                  fontWeight: FontWeight.w600,
                                  fontFeatures: PrismTheme.tabularFeatures,
                                ),
                              ),
                            ),
                          ),
                        ],
                      ),
                      const SizedBox(height: 10),
                      Text(
                        hero.title,
                        maxLines: 2,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          color: Colors.white,
                          fontSize: 24,
                          fontWeight: FontWeight.w800,
                          letterSpacing: -0.6,
                          height: 1.18,
                        ),
                      ),
                      const SizedBox(height: 5),
                      Text(
                        '${hero.creatorName} · ${hero.displayPlatform} · 零延迟原画直连',
                        style: TextStyle(
                          color: Colors.white.withValues(alpha: 0.86),
                          fontSize: 12.5,
                          fontWeight: FontWeight.w500,
                        ),
                      ),
                      const SizedBox(height: 14),
                      Row(
                        mainAxisAlignment: MainAxisAlignment.spaceBetween,
                        children: [
                          Row(
                            children: [
                              ExpressivePressable(
                                pressedScale: 0.94,
                                onTap: () => _openRoom(hero),
                                child: Container(
                                  height: 40,
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 20,
                                  ),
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
                                        Icons.play_arrow_rounded,
                                        size: 19,
                                        color: Colors.black,
                                      ),
                                      SizedBox(width: 4),
                                      Text(
                                        '进入舞台',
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
                              const SizedBox(width: 8),
                              ExpressivePressable(
                                pressedScale: 0.94,
                                onTap: () => _startAudioOnlySession(hero),
                                child: Container(
                                  height: 40,
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 14,
                                  ),
                                  decoration: BoxDecoration(
                                    color: Colors.white.withValues(alpha: 0.16),
                                    borderRadius: BorderRadius.circular(
                                      PrismTheme.pillRadius,
                                    ),
                                    border: Border.all(
                                      color: Colors.white.withValues(alpha: 0.24),
                                    ),
                                  ),
                                  child: const Row(
                                    mainAxisSize: MainAxisSize.min,
                                    children: [
                                      Icon(
                                        Icons.headphones_rounded,
                                        size: 16,
                                        color: Colors.white,
                                      ),
                                      SizedBox(width: 6),
                                      Text(
                                        '听播',
                                        style: TextStyle(
                                          color: Colors.white,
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
                          Row(
                            children: [
                              for (var i = 0; i < pool.length; i++)
                                GestureDetector(
                                  behavior: HitTestBehavior.opaque,
                                  onTap: () => _updateHero(i),
                                  child: Padding(
                                    padding: const EdgeInsets.symmetric(
                                      horizontal: 5,
                                      vertical: 12,
                                    ),
                                    child: AnimatedContainer(
                                      duration: const Duration(milliseconds: 220),
                                      width: i == _heroIndex ? 22 : 7,
                                      height: 7,
                                      decoration: BoxDecoration(
                                        color: i == _heroIndex
                                            ? Colors.white
                                            : Colors.white.withValues(
                                                alpha: 0.38,
                                              ),
                                        borderRadius: BorderRadius.circular(99),
                                      ),
                                    ),
                                  ),
                                ),
                            ],
                          ),
                        ],
                      ),
                    ],
                  )
                : Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(
                        _initialLoading ? '正在连接无界舞台…' : '棱镜直播 · 无界舞台',
                        style: const TextStyle(
                          color: Colors.white,
                          fontSize: 23,
                          fontWeight: FontWeight.w800,
                          letterSpacing: -0.5,
                        ),
                      ),
                      const SizedBox(height: 6),
                      Text(
                        '支持 34 大直播站点原画直连、高帧率弹幕与无损录制',
                        style: TextStyle(
                          color: Colors.white.withValues(alpha: 0.80),
                          fontSize: 12.5,
                        ),
                      ),
                    ],
                  ),
          ),
        ],
      ),
    ),
    );
  }

  void _openCardActionsSheet(LiveCardItem item) {
    final p = PrismPalette.of(context);
    showModalBottomSheet<void>(
      context: context,
      backgroundColor: Colors.transparent,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(12, 0, 12, 12),
          child: PrismOpticalSurface(
            color: p.sheet,
            radius: PrismTheme.sheetRadius,
            elevatedShadow: true,
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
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
                const SizedBox(height: 14),
                Text(
                  item.title,
                  maxLines: 1,
                  overflow: TextOverflow.ellipsis,
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 16,
                    fontWeight: FontWeight.w700,
                  ),
                ),
                const SizedBox(height: 2),
                Text(
                  '${item.creatorName} · ${item.displayPlatform}',
                  style: TextStyle(color: p.textMuted, fontSize: 12),
                ),
                const SizedBox(height: 14),
                for (final act in [
                  (
                    Icons.grid_view_rounded,
                    '加入 1+2 导播同屏',
                    () {
                      Navigator.of(ctx).pop();
                      _multiView.addSlot(item);
                      final idx = _multiView.slots.indexWhere(
                        (s) => s.roomKey == item.roomKey,
                      );
                      if (idx > 0) _multiView.promoteToPrimary(idx);
                      _openRoom(item, mode: StageLayoutMode.director);
                    },
                  ),
                  (
                    Icons.headphones_rounded,
                    '后台纯音频听播',
                    () {
                      Navigator.of(ctx).pop();
                      _startAudioOnlySession(item);
                    },
                  ),
                  (
                    Icons.folder_outlined,
                    '移入自定义空间',
                    () {
                      Navigator.of(ctx).pop();
                      _openMoveToSpaceSheet(item);
                    },
                  ),
                  (
                    Icons.fiber_manual_record_rounded,
                    '开始原画直录',
                    () {
                      Navigator.of(ctx).pop();
                      _openRoom(item, autoStartRecording: true);
                    },
                  ),
                  (
                    item.isFollowed
                        ? Icons.favorite_rounded
                        : Icons.favorite_border_rounded,
                    item.isFollowed ? '取消关注' : '加入关注',
                    () {
                      Navigator.of(ctx).pop();
                      _toggleFollow(item);
                    },
                  ),
                ])
                  Padding(
                    padding: const EdgeInsets.only(bottom: 8),
                    child: ExpressivePressable(
                      pressedScale: 0.98,
                      onTap: act.$3,
                      child: Container(
                        width: double.infinity,
                        padding: const EdgeInsets.symmetric(
                          horizontal: 14,
                          vertical: 12,
                        ),
                        decoration: BoxDecoration(
                          color: p.pillIdleBg,
                          borderRadius: BorderRadius.circular(14),
                        ),
                        child: Row(
                          children: [
                            Icon(act.$1, size: 19, color: p.textPrimary),
                            const SizedBox(width: 12),
                            Text(
                              act.$2,
                              style: TextStyle(
                                color: p.textPrimary,
                                fontSize: 13.5,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildCard(LiveCardItem item) {
    final key = _cardKey(item);
    final relayKey = 'relay_${item.platformId}_${item.roomId}';
    final isRec =
        _activeRecordings.contains(relayKey) || _activeRecordings.contains(key);

    return AdaptiveLiveCard(
      key: ValueKey(key),
      item: item,
      policy: _policy,
      isTvMode: _isTvMode,
      isRecording: isRec,
      animateArtwork: widget.animateArtwork,
      isExpanded: false,
      onTap: () => _openRoom(item),
      onPrefetchStart: () =>
          _client.fetchRoomDetail(item.platformId, item.roomId, requestId: key),
      onPrefetchCancel: () => _client.cancelRequest(key),
      onToggleFollow: () => _toggleFollow(item),
      onToggleExpand: () => _openCardActionsSheet(item),
      onAddToMultiView: () {
        _multiView.addSlot(item);
        _openRoom(item, mode: StageLayoutMode.director);
      },
      onPlayAudioOnly: () => _startAudioOnlySession(item),
      onMoveToSpace: () => _openMoveToSpaceSheet(item),
      onStartRecord: () => _openRoom(item, autoStartRecording: true),
    );
  }

  Widget _buildFloatingDock(PrismPalette p) {
    const items = [
      (Icons.favorite_rounded, '关注'),
      (Icons.explore_outlined, '漫游'),
      (Icons.layers_outlined, '片库'),
    ];
    return Row(
      children: [
        Expanded(
          child: PrismOpticalSurface(
            color: p.dock,
            radius: PrismTheme.pillRadius,
            elevatedShadow: true,
            padding: const EdgeInsets.all(5),
            child: SizedBox(
              height: 44,
              child: Row(
                children: [
                  for (var i = 0; i < items.length; i++)
                    Expanded(
                      child: ExpressivePressable(
                        pressedScale: 0.94,
                        onTap: () => _selectTab(i),
                        child: AnimatedContainer(
                          duration: const Duration(milliseconds: 220),
                          curve: Curves.easeOutCubic,
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: _selectedTab == i
                                ? p.pillActiveBg
                                : Colors.transparent,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Icon(
                                items[i].$1,
                                size: 16,
                                color: _selectedTab == i
                                    ? p.pillActiveFg
                                    : p.textMuted,
                              ),
                              const SizedBox(width: 5),
                              Text(
                                items[i].$2,
                                style: TextStyle(
                                  color: _selectedTab == i
                                      ? p.pillActiveFg
                                      : p.textMuted,
                                  fontSize: 12.5,
                                  fontWeight: _selectedTab == i
                                      ? FontWeight.w700
                                      : FontWeight.w500,
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),
                ],
              ),
            ),
          ),
        ),
        const SizedBox(width: 10),
        ExpressivePressable(
          pressedScale: 0.90,
          onTap: _openOmniSearchSheet,
          onLongPress: _pasteClipboardQuickOpen,
          child: Semantics(
            button: true,
            label: '搜索或粘贴直播链接',
            child: Container(
              width: 54,
              height: 54,
              alignment: Alignment.center,
              decoration: BoxDecoration(
                color: p.pillActiveBg,
                shape: BoxShape.circle,
                boxShadow: [
                  BoxShadow(
                    color: Colors.black.withValues(
                      alpha: p.isLight ? 0.14 : 0.65,
                    ),
                    blurRadius: 24,
                    offset: const Offset(0, 10),
                    spreadRadius: -6,
                  ),
                ],
              ),
              child: Icon(
                Icons.search_rounded,
                size: 22,
                color: p.pillActiveFg,
              ),
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildSideRail(BuildContext context, PrismPalette p) {
    const items = [
      (Icons.favorite_rounded, '关注'),
      (Icons.explore_outlined, '漫游'),
      (Icons.layers_outlined, '片库'),
    ];
    return Container(
      width: 82,
      padding: EdgeInsets.fromLTRB(
        10,
        MediaQuery.paddingOf(context).top + 16,
        10,
        24,
      ),
      decoration: BoxDecoration(
        color: p.card,
        border: Border(right: BorderSide(color: p.divider)),
      ),
      child: Column(
        children: [
          for (var i = 0; i < items.length; i++) ...[
            ExpressivePressable(
              onTap: () => _selectTab(i),
              child: Container(
                width: 60,
                padding: const EdgeInsets.symmetric(vertical: 10),
                decoration: BoxDecoration(
                  color: _selectedTab == i
                      ? p.pillActiveBg
                      : Colors.transparent,
                  borderRadius: BorderRadius.circular(18),
                ),
                child: Column(
                  children: [
                    Icon(
                      items[i].$1,
                      size: 20,
                      color: _selectedTab == i ? p.pillActiveFg : p.textMuted,
                    ),
                    const SizedBox(height: 4),
                    Text(
                      items[i].$2,
                      style: TextStyle(
                        color: _selectedTab == i ? p.pillActiveFg : p.textMuted,
                        fontSize: 11.5,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ],
                ),
              ),
            ),
            const SizedBox(height: 10),
          ],
          const Spacer(),
          ExpressivePressable(
            onTap: _openOmniSearchSheet,
            onLongPress: _pasteClipboardQuickOpen,
            child: Semantics(
              button: true,
              label: '搜索或粘贴直播链接',
              child: Container(
                width: 48,
                height: 48,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  color: p.pillActiveBg,
                  shape: BoxShape.circle,
                ),
                child: Icon(
                  Icons.search_rounded,
                  size: 21,
                  color: p.pillActiveFg,
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}

/// Stateful Multi-Platform OmniSearch & Direct Link Resolver Sheet.
class _OmniSearchSheet extends StatefulWidget {
  const _OmniSearchSheet({
    required this.client,
    required this.includePrivate,
    required this.isTvMode,
    required this.initialQuery,
    required this.followedKeys,
    required this.roomSummaryToCard,
    required this.onOpenRoom,
    required this.onToggleFollow,
    required this.onNotify,
  });

  final PrismCoreClient client;
  final bool includePrivate;
  final bool isTvMode;
  final String initialQuery;
  final Set<String> followedKeys;
  final LiveCardItem Function(RoomSummary r, {bool isFollowed})
  roomSummaryToCard;
  final ValueChanged<LiveCardItem> onOpenRoom;
  final ValueChanged<LiveCardItem> onToggleFollow;
  final ValueChanged<String> onNotify;

  @override
  State<_OmniSearchSheet> createState() => _OmniSearchSheetState();
}

class _OmniSearchSheetState extends State<_OmniSearchSheet> {
  late final TextEditingController _ctrl;
  late final Set<String> _followed;
  String _scope = 'ALL';
  List<LiveCardItem> _results = const [];
  int _page = 1;
  bool _hasMore = false;
  bool _searching = false;
  String? _error;
  String? _activeReqId;

  static const _scopes = [
    ('ALL', '全网聚合'),
    ('bilibili', 'Bilibili'),
    ('douyu', '斗鱼'),
    ('huya', '虎牙'),
    ('douyin', '抖音'),
    ('twitch', 'Twitch'),
    ('youtube', 'YouTube'),
  ];

  @override
  void initState() {
    super.initState();
    _ctrl = TextEditingController(text: widget.initialQuery);
    _followed = Set<String>.from(widget.followedKeys);
    if (widget.initialQuery.trim().isNotEmpty) {
      unawaited(_executeSearchOrResolve(resetPage: true));
    }
  }

  @override
  void dispose() {
    if (_activeReqId != null) {
      unawaited(widget.client.cancelRequest(_activeReqId!));
    }
    _ctrl.dispose();
    super.dispose();
  }

  Future<void> _executeSearchOrResolve({required bool resetPage}) async {
    FocusManager.instance.primaryFocus?.unfocus();
    final raw = _ctrl.text.trim();
    if (raw.isEmpty) {
      setState(() => _error = '请输入主播昵称、房间号或直播间分享链接');
      return;
    }

    if (resetPage) {
      final resolved = await widget.client.resolveLiveInput(raw);
      if (!mounted) return;
      if (resolved != null) {
        setState(() {
          _searching = true;
          _error = null;
        });
        RoomSummary? detail;
        try {
          detail = await widget.client.fetchRoomDetail(
            resolved.platformId,
            resolved.roomId,
            includePrivate: widget.includePrivate,
            isTvMode: widget.isTvMode,
            requestId: 'omni_direct_resolve',
          );
        } on Object {
          detail = null;
        }
        if (!mounted) return;
        final key = '${resolved.platformId}:${resolved.roomId}';
        final card = detail != null
            ? widget.roomSummaryToCard(
                detail,
                isFollowed: _followed.contains(key),
              )
            : LiveCardItem(
                platformId: resolved.platformId,
                roomId: resolved.roomId,
                platformLabel: resolved.platformId.toUpperCase(),
                title: '${resolved.platformId}:${resolved.roomId}',
                creatorName: resolved.platformId.toUpperCase(),
                domain: ContentDomainKind.custom,
                aspect: AspectProfile.landscape16x9,
                isFollowed: _followed.contains(key),
              );
        widget.onOpenRoom(card);
        return;
      }
    }

    final prevReq = _activeReqId;
    if (prevReq != null) {
      unawaited(widget.client.cancelRequest(prevReq));
    }
    final targetPage = resetPage ? 1 : _page + 1;
    final reqId =
        'omni_search_${_scope}_${DateTime.now().millisecondsSinceEpoch}';
    _activeReqId = reqId;

    setState(() {
      _searching = true;
      _error = null;
      if (resetPage) {
        _results = const [];
        _hasMore = false;
      }
    });

    try {
      final LiveRoomPageDto pageDto;
      if (_scope == 'ALL') {
        pageDto = await widget.client.searchAllPlatforms(
          raw,
          page: targetPage,
          includePrivate: widget.includePrivate,
          requestId: reqId,
        );
      } else {
        pageDto = await widget.client.searchRooms(
          _scope,
          raw,
          page: targetPage,
          includePrivate: widget.includePrivate,
          requestId: reqId,
        );
      }
      if (!mounted) return;
      final mapped = pageDto.rooms
          .map(
            (r) => widget.roomSummaryToCard(
              r,
              isFollowed: _followed.contains('${r.platformId}:${r.roomId}'),
            ),
          )
          .toList();
      final existing = resetPage
          ? <String>{}
          : _results.map((e) => e.roomKey).toSet();
      final deduped = mapped.where((c) => existing.add(c.roomKey)).toList();
      setState(() {
        _results = resetPage ? deduped : [..._results, ...deduped];
        _page = targetPage;
        _hasMore = pageDto.hasMore && deduped.isNotEmpty;
        _searching = false;
      });
    } on AppErrorDto catch (e) {
      if (e.isCancelled || !mounted) return;
      setState(() {
        _searching = false;
        _error = e.detail;
      });
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _searching = false;
        _error = e.toString();
      });
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return SafeArea(
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          10,
          0,
          10,
          MediaQuery.viewInsetsOf(context).bottom + 10,
        ),
        child: PrismOpticalSurface(
          color: p.sheet,
          radius: PrismTheme.sheetRadius,
          elevatedShadow: true,
          padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
          child: ConstrainedBox(
            constraints: BoxConstraints(
              maxHeight: MediaQuery.sizeOf(context).height * 0.78,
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
                const SizedBox(height: 14),
                Text(
                  '全网直达与链接解析',
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 17,
                    fontWeight: FontWeight.w700,
                  ),
                ),
                const SizedBox(height: 12),
                Row(
                  children: [
                    Expanded(
                      child: TextField(
                        controller: _ctrl,
                        autofocus: true,
                        textInputAction: TextInputAction.search,
                        style: TextStyle(color: p.textPrimary, fontSize: 13.5),
                        decoration: InputDecoration(
                          hintText: '搜索主播，或粘贴 34 站分享链接...',
                          hintStyle: TextStyle(
                            color: p.textMuted,
                            fontSize: 13,
                          ),
                          prefixIcon: Icon(
                            Icons.search_rounded,
                            color: p.textMuted,
                            size: 20,
                          ),
                          filled: true,
                          fillColor: p.pillIdleBg,
                          border: OutlineInputBorder(
                            borderRadius: BorderRadius.circular(18),
                            borderSide: BorderSide.none,
                          ),
                        ),
                        onSubmitted: (_) =>
                            unawaited(_executeSearchOrResolve(resetPage: true)),
                      ),
                    ),
                    const SizedBox(width: 8),
                    ExpressivePressable(
                      pressedScale: 0.92,
                      onTap: () =>
                          unawaited(_executeSearchOrResolve(resetPage: true)),
                      child: Container(
                        height: 46,
                        padding: const EdgeInsets.symmetric(horizontal: 16),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: p.pillActiveBg,
                          borderRadius: BorderRadius.circular(18),
                        ),
                        child: Text(
                          '直达',
                          style: TextStyle(
                            color: p.pillActiveFg,
                            fontSize: 13,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 10),
                SingleChildScrollView(
                  scrollDirection: Axis.horizontal,
                  child: Row(
                    children: [
                      for (final sc in _scopes) ...[
                        ExpressivePressable(
                          pressedScale: 0.94,
                          onTap: () {
                            setState(() => _scope = sc.$1);
                            if (_ctrl.text.trim().isNotEmpty) {
                              unawaited(
                                _executeSearchOrResolve(resetPage: true),
                              );
                            }
                          },
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 5.5,
                            ),
                            decoration: BoxDecoration(
                              color: _scope == sc.$1
                                  ? p.pillActiveBg
                                  : p.pillIdleBg,
                              borderRadius: BorderRadius.circular(
                                PrismTheme.pillRadius,
                              ),
                            ),
                            child: Text(
                              sc.$2,
                              style: TextStyle(
                                color: _scope == sc.$1
                                    ? p.pillActiveFg
                                    : p.pillIdleFg,
                                fontSize: 11.5,
                                fontWeight: FontWeight.w700,
                              ),
                            ),
                          ),
                        ),
                        const SizedBox(width: 6),
                      ],
                    ],
                  ),
                ),
                const SizedBox(height: 10),
                if (_results.isEmpty && !_searching && _error == null)
                  Wrap(
                    spacing: 8,
                    runSpacing: 8,
                    children: [
                      for (final chip in const [
                        'bilibili:21452505',
                        'https://live.bilibili.com/21452505',
                        '音乐现场',
                        '户外慢直播',
                      ])
                        ExpressivePressable(
                          pressedScale: 0.94,
                          onTap: () {
                            _ctrl.text = chip;
                            unawaited(_executeSearchOrResolve(resetPage: true));
                          },
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 6,
                            ),
                            decoration: BoxDecoration(
                              color: p.pillIdleBg,
                              borderRadius: BorderRadius.circular(
                                PrismTheme.pillRadius,
                              ),
                            ),
                            child: Text(
                              chip,
                              style: TextStyle(
                                color: p.pillIdleFg,
                                fontSize: 12,
                                fontWeight: FontWeight.w500,
                              ),
                            ),
                          ),
                        ),
                    ],
                  ),
                if (_error != null) ...[
                  const SizedBox(height: 8),
                  Container(
                    width: double.infinity,
                    padding: const EdgeInsets.all(12),
                    decoration: BoxDecoration(
                      color: p.pillIdleBg,
                      borderRadius: BorderRadius.circular(16),
                    ),
                    child: Row(
                      children: [
                        Icon(
                          Icons.error_outline_rounded,
                          size: 18,
                          color: p.warnAmber,
                        ),
                        const SizedBox(width: 8),
                        Expanded(
                          child: Text(
                            _error!,
                            style: TextStyle(color: p.textMuted, fontSize: 12),
                          ),
                        ),
                        TextButton(
                          onPressed: () => unawaited(
                            _executeSearchOrResolve(resetPage: true),
                          ),
                          child: const Text('重试'),
                        ),
                      ],
                    ),
                  ),
                ],
                if (_results.isNotEmpty) ...[
                  const SizedBox(height: 6),
                  Flexible(
                    child: ListView.separated(
                      shrinkWrap: true,
                      itemCount: _results.length + (_hasMore ? 1 : 0),
                      separatorBuilder: (_, __) => const SizedBox(height: 8),
                      itemBuilder: (_, idx) {
                        if (idx == _results.length) {
                          return Center(
                            child: TextButton(
                              onPressed: _searching
                                  ? null
                                  : () => unawaited(
                                      _executeSearchOrResolve(resetPage: false),
                                    ),
                              child: Text(
                                _searching ? '正在加载…' : '加载更多搜索结果',
                                style: TextStyle(color: p.textPrimary),
                              ),
                            ),
                          );
                        }
                        final item = _results[idx];
                        final isFol = _followed.contains(item.roomKey);
                        return ExpressivePressable(
                          pressedScale: 0.98,
                          onTap: () => widget.onOpenRoom(item),
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 10,
                            ),
                            decoration: BoxDecoration(
                              color: p.pillIdleBg,
                              borderRadius: BorderRadius.circular(16),
                            ),
                            child: Row(
                              children: [
                                Container(
                                  width: 8,
                                  height: 8,
                                  decoration: BoxDecoration(
                                    color: item.isLive
                                        ? p.liveRed
                                        : p.textMuted,
                                    shape: BoxShape.circle,
                                  ),
                                ),
                                const SizedBox(width: 10),
                                Expanded(
                                  child: Column(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.start,
                                    children: [
                                      Text(
                                        item.title,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: TextStyle(
                                          color: p.textPrimary,
                                          fontSize: 13.5,
                                          fontWeight: FontWeight.w700,
                                        ),
                                      ),
                                      const SizedBox(height: 2),
                                      Text(
                                        '${item.creatorName} · ${item.displayPlatform} · ${item.isLive ? item.viewerLabel : '未开播'}',
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: TextStyle(
                                          color: p.textMuted,
                                          fontSize: 11.5,
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                                IconButton(
                                  visualDensity: VisualDensity.compact,
                                  icon: Icon(
                                    isFol
                                        ? Icons.favorite_rounded
                                        : Icons.favorite_border_rounded,
                                    size: 18,
                                    color: isFol ? p.liveRed : p.textMuted,
                                  ),
                                  onPressed: () {
                                    final nextItem = item.copyWith(
                                      isFollowed: isFol,
                                    );
                                    widget.onToggleFollow(nextItem);
                                    setState(() {
                                      if (isFol) {
                                        _followed.remove(item.roomKey);
                                      } else {
                                        _followed.add(item.roomKey);
                                      }
                                    });
                                  },
                                ),
                              ],
                            ),
                          ),
                        );
                      },
                    ),
                  ),
                ] else if (_searching) ...[
                  const Padding(
                    padding: EdgeInsets.symmetric(vertical: 20),
                    child: Center(
                      child: SizedBox(
                        width: 22,
                        height: 22,
                        child: CircularProgressIndicator(strokeWidth: 2),
                      ),
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _DynamicIslandMiniPlayer extends StatelessWidget {
  const _DynamicIslandMiniPlayer({
    required this.item,
    required this.audioOnly,
    required this.animate,
    required this.onTapOpen,
    required this.onToggleAudio,
    required this.onClose,
    this.paused = false,
    this.isLiveSession = false,
  });

  final LiveCardItem item;
  final bool audioOnly;
  final bool paused;
  final bool isLiveSession;
  final bool animate;
  final VoidCallback onTapOpen;
  final VoidCallback onToggleAudio;
  final VoidCallback onClose;

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final cover = item.resolvedCoverUrl;
    return PrismOpticalSurface(
      color: p.dock,
      radius: 24,
      elevatedShadow: true,
      padding: const EdgeInsets.fromLTRB(8, 8, 10, 8),
      child: Row(
        children: [
          Expanded(
            child: ExpressivePressable(
              pressedScale: 0.98,
              onTap: onTapOpen,
              child: Row(
                children: [
                  ClipRRect(
                    borderRadius: BorderRadius.circular(15),
                    child: SizedBox(
                      width: 50,
                      height: 36,
                      child: Stack(
                        fit: StackFit.expand,
                        children: [
                          if (cover != null &&
                              item.contentRating != ContentRating.nsfw)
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
                                      animate: animate && !audioOnly,
                                    ),
                              errorBuilder: (_, __, ___) => CinemaStageArtwork(
                                scene: item.resolvedScene,
                                animate: animate && !audioOnly,
                              ),
                            )
                          else
                            CinemaStageArtwork(
                              scene: item.resolvedScene,
                              animate: animate && !audioOnly,
                            ),
                          Center(
                            child: audioOnly
                                ? const Icon(
                                    Icons.headphones_rounded,
                                    size: 16,
                                    color: Colors.white,
                                  )
                                : Container(
                                    width: 6,
                                    height: 6,
                                    decoration: BoxDecoration(
                                      color: p.liveRed,
                                      shape: BoxShape.circle,
                                    ),
                                  ),
                          ),
                        ],
                      ),
                    ),
                  ),
                  const SizedBox(width: 10),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Text(
                          item.title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: TextStyle(
                            color: p.textPrimary,
                            fontSize: 12.5,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                        const SizedBox(height: 2),
                        Row(
                          children: [
                            Container(
                              width: 5,
                              height: 5,
                              decoration: BoxDecoration(
                                color: p.liveRed,
                                shape: BoxShape.circle,
                              ),
                            ),
                            const SizedBox(width: 5),
                            Expanded(
                              child: Text(
                                paused
                                    ? '${item.creatorName} · 已暂停'
                                    : (audioOnly || isLiveSession)
                                    ? '${item.creatorName} · 后台听播中'
                                    : '${item.creatorName} · ${item.displayPlatform}',
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: TextStyle(
                                  color: p.textMuted,
                                  fontSize: 11.5,
                                ),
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
          ),
          const SizedBox(width: 6),
          ExpressivePressable(
            pressedScale: 0.90,
            onTap: onToggleAudio,
            child: Semantics(
              button: true,
              label: isLiveSession
                  ? (paused ? '恢复听播' : '暂停听播')
                  : (audioOnly ? '恢复画面' : '纯音频听播'),
              child: Container(
                width: 32,
                height: 32,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  color: (audioOnly && !isLiveSession)
                      ? p.pillActiveBg
                      : p.pillIdleBg,
                  shape: BoxShape.circle,
                ),
                child: Icon(
                  isLiveSession
                      ? (paused
                            ? Icons.play_arrow_rounded
                            : Icons.pause_rounded)
                      : Icons.headphones_rounded,
                  size: 16,
                  color: (audioOnly && !isLiveSession)
                      ? p.pillActiveFg
                      : p.textPrimary,
                ),
              ),
            ),
          ),
          const SizedBox(width: 6),
          ExpressivePressable(
            pressedScale: 0.90,
            onTap: onClose,
            child: Semantics(
              button: true,
              label: '关闭灵动小窗',
              child: Container(
                width: 32,
                height: 32,
                alignment: Alignment.center,
                decoration: BoxDecoration(
                  color: p.pillIdleBg,
                  shape: BoxShape.circle,
                ),
                child: Icon(
                  Icons.close_rounded,
                  size: 16,
                  color: p.textPrimary,
                ),
              ),
            ),
          ),
        ],
      ),
    );
  }
}
