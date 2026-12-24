import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../bridge/platform_bridge.dart';
import '../bridge/prism_core_client.dart';
import '../models/prism_models.dart';
import '../state/multiview_controller.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import '../widgets/adaptive_live_card.dart';
import '../widgets/cinema_stage_artwork.dart';
import 'discover_screen.dart';
import 'player_screen.dart';
import 'settings_screen.dart';

/// Flagship Android-first PRISM v6 Shell ("暗曜棱镜 × 无界舞台"):
/// - View 0 (关注): edge-to-edge 4:5 Hero Spotlight Stage bleeding under the
///   status bar, Live Pulse avatar rings, monochrome Space capsules, and
///   frameless Bento feed with interruptible inline card expansion.
/// - View 1 (漫游): 7:5 asymmetric curated Bento + 34-platform matrix sheet.
/// - View 2 (片库): zero-copy recording cabin, encrypted passports, IPTV EPG,
///   3-way flagship aesthetic switcher, SSRF proxy presets, & Private Space.
/// - Docked Dynamic-Island Live Capsule above the 3+1 Optical Floating Dock.
/// - Seamless side-rail expansion on foldables / tablets (`>= 600dp`).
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
  final bool animateArtwork;

  @override
  State<PrismShell> createState() => _PrismShellState();
}

class _PrismShellState extends State<PrismShell> with WidgetsBindingObserver {
  late final PrismCoreClient _client;
  late final MultiViewController _multiView;
  StreamSubscription<AppEventDto>? _eventSub;

  int _selectedTab = 0;
  int _heroIndex = 0;
  String _selectedSpaceId = 'all';
  String? _expandedCardKey;
  ContentFilterPolicy _policy = const ContentFilterPolicy();
  bool _isTvMode = false;

  late List<LiveCardItem> _feed;
  late LiveCardItem _activeRoom;
  bool _hasActiveStage = false;
  bool _stageOpen = false;
  StageLayoutMode _stageMode = StageLayoutMode.cinema;
  bool _miniVisible = true;
  bool _miniAudioOnly = false;
  bool _miniPaused = false;
  double _probeProgress = 0.0;
  String? _notice;
  Timer? _noticeTimer;
  Timer? _probeTimer;
  List<String> _activeRecordings = const [];

  static const _spaces = [
    SpaceItem(id: 'all', name: '全部在播', subtitle: '多元精选', domains: []),
    SpaceItem(
      id: 'outdoor',
      name: '自然慢直播',
      subtitle: '雪山 / 铁道 / 风景',
      domains: [ContentDomainKind.travelOutdoor, ContentDomainKind.slowLive],
    ),
    SpaceItem(
      id: 'stage',
      name: '音乐与舞台',
      subtitle: '竖屏直拍 / 黑胶弹唱',
      domains: [
        ContentDomainKind.musicPerformance,
        ContentDomainKind.danceStage,
      ],
    ),
    SpaceItem(
      id: 'esports',
      name: '赛事主舞台',
      subtitle: '低延迟 60fps',
      domains: [ContentDomainKind.gamingEsports],
    ),
    SpaceItem(
      id: 'private',
      name: '私密空间',
      subtitle: '防窥保护频道',
      domains: [],
      requiresNsfwOptIn: true,
    ),
  ];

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

  String _cardKey(LiveCardItem item) => '${item.platformId}:${item.roomId}';

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _client = widget.client ?? StubPrismCoreClient();
    _feed = _buildSeedFeed();
    _activeRoom = _feed.first;
    _multiView = MultiViewController(
      initialSlots: [_feed[3], _feed[0], _feed[2]],
    );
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
        final viewers = (ev.payload['viewer_count'] as num?)?.toInt() ?? 0;
        setState(() {
          _feed = _feed
              .map(
                (item) => item.platformId == pid && item.roomId == rid
                    ? item.copyWith(
                        isLive: isLive,
                        title: title.isNotEmpty ? title : item.title,
                        viewerLabel: viewers > 0
                            ? '$viewers'
                            : item.viewerLabel,
                      )
                    : item,
              )
              .toList();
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
    if (widget.nativeConnected) {
      unawaited(_hydrateFromBackend());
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

  Future<void> _hydrateFromBackend() async {
    try {
      final savedPolicy = await _client.getContentFilterPolicy();
      unawaited(
        _client.loadPluginsFromStore(policy: savedPolicy, isTvMode: _isTvMode),
      );
      final followsPage = await _client.listFollowsSummaryPage(
        includePrivate: savedPolicy.allowNsfw,
        isTvMode: _isTvMode,
        limit: 40,
      );
      final recs = await _client.listActiveRecordings();
      if (!mounted) return;
      setState(() {
        _policy = savedPolicy;
        _activeRecordings = recs;
      });

      final merged = <LiveCardItem>[];
      final seen = <String>{};
      for (final f in followsPage.items) {
        final key = '${f.platformId}:${f.roomId}';
        if (!seen.add(key)) continue;
        merged.add(
          LiveCardItem(
            platformId: f.platformId,
            roomId: f.roomId,
            platformLabel: f.platformId.toUpperCase(),
            title: f.title.isEmpty ? '${f.platformId}:${f.roomId}' : f.title,
            creatorName: f.creatorName.isEmpty ? f.roomId : f.creatorName,
            domain: ContentDomainKind.custom,
            aspect: AspectProfile.landscape16x9,
            isFollowed: true,
          ),
        );
      }

      // Pull fresh live popular rooms across core fast platforms in parallel.
      final results = await Future.wait(
        const ['bilibili', 'douyu', 'huya'].map(
          (pid) => _client
              .fetchPopular(pid, page: 1, pageSize: 8, requestId: 'boot_$pid')
              .then<LiveRoomPageDto?>((v) => v)
              .catchError((_) => null),
        ),
      );
      for (final page in results) {
        if (page == null) continue;
        for (final r in page.rooms.take(4)) {
          final key = '${r.platformId}:${r.roomId}';
          if (!seen.add(key)) continue;
          final viewers =
              r.metadata['viewer_count'] ?? r.metadata['online'] ?? '';
          merged.add(
            LiveCardItem(
              platformId: r.platformId,
              roomId: r.roomId,
              platformLabel: r.platformId.toUpperCase(),
              title: r.title.isEmpty ? '${r.platformId}:${r.roomId}' : r.title,
              creatorName: r.creatorName.isEmpty ? r.roomId : r.creatorName,
              domain: ContentDomainKind.custom,
              aspect: AspectProfile.landscape16x9,
              isLive: r.isLive,
              viewerLabel: viewers.isEmpty ? 'LIVE' : viewers,
              specBadge: r.isLive ? '原画直连' : '离线',
              coverUrl: r.coverUrl,
              isFollowed: false,
            ),
          );
        }
      }

      if (!mounted || merged.isEmpty) return;
      setState(() {
        _feed = merged;
        if (!_stageOpen) _activeRoom = merged.first;
      });
      if (!_hasActiveStage) {
        final limit = merged.length < _multiView.slots.length
            ? merged.length
            : _multiView.slots.length;
        for (var i = 0; i < limit; i++) {
          _multiView.replaceSlot(i, merged[i]);
        }
      }
      if (followsPage.items.isNotEmpty) {
        unawaited(
          _client.checkLiveBatch(
            followsPage.items
                .take(12)
                .map(
                  (f) =>
                      FollowRefDto(platformId: f.platformId, roomId: f.roomId),
                )
                .toList(),
            requestId: 'boot_probe',
          ),
        );
      }
    } on Object {
      // Keep seed preview feed if offline.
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
    WidgetsBinding.instance.removeObserver(this);
    _eventSub?.cancel();
    _noticeTimer?.cancel();
    _probeTimer?.cancel();
    _multiView.dispose();
    super.dispose();
  }

  List<LiveCardItem> get _policyAllowedFeed => _feed
      .where((item) => _policy.allows(item.contentRating, isTvMode: _isTvMode))
      .toList();

  List<LiveCardItem> get _heroPool => _policyAllowedFeed.take(4).toList();

  List<LiveCardItem> get _filteredFeed {
    final space = _spaces.firstWhere(
      (s) => s.id == _selectedSpaceId,
      orElse: () => _spaces.first,
    );
    return _policyAllowedFeed.where((item) {
      if (space.requiresNsfwOptIn) {
        return item.contentRating == ContentRating.nsfw;
      }
      if (space.domains.isEmpty) return true;
      return space.domains.contains(item.domain);
    }).toList();
  }

  void _showNotice(String text) {
    _noticeTimer?.cancel();
    setState(() => _notice = text);
    _noticeTimer = Timer(const Duration(milliseconds: 2100), () {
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

  void _openRoom(LiveCardItem item, {StageLayoutMode? mode}) {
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
    });
    widget.onDynamicSeedChanged?.call(Color(item.accentColorValue));
  }

  void _collapseStage() {
    setState(() {
      _stageOpen = false;
      _miniVisible = true;
    });
    _showNotice('画面已收起至灵动声画条');
  }

  void _toggleFollow(LiveCardItem target) {
    final key = _cardKey(target);
    final prevFollowed = target.isFollowed;
    final nowFollowed = !prevFollowed;

    void applyState(bool followed) {
      if (!mounted) return;
      setState(() {
        _feed = _feed
            .map(
              (item) => _cardKey(item) == key
                  ? item.copyWith(isFollowed: followed)
                  : item,
            )
            .toList();
        if (_cardKey(_activeRoom) == key) {
          _activeRoom = _activeRoom.copyWith(isFollowed: followed);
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
              followedAtMs: DateTime.now().millisecondsSinceEpoch,
            ),
            domain: target.domain,
            aspect: target.aspect,
            contentRating: target.contentRating,
          )
        : _client.removeFollow(target.platformId, target.roomId);

    fut
        .then((_) {
          _showNotice(nowFollowed ? '已关注 ${target.creatorName}' : '已取消关注');
        })
        .catchError((Object e) {
          // Optimistic rollback on failure.
          applyState(prevFollowed);
          _showNotice('操作失败已回滚：$e');
        });
  }

  void _lockPrivateSpaceNow() {
    HapticFeedback.mediumImpact();
    final nextPolicy = _policy.copyWith(allowNsfw: false);
    setState(() {
      _policy = nextPolicy;
      if (_selectedSpaceId == 'private') _selectedSpaceId = 'all';
      if (_activeRoom.contentRating == ContentRating.nsfw) {
        _stageOpen = false;
        _hasActiveStage = false;
        _miniVisible = false;
        _activeRoom = _feed.first;
      }
    });
    unawaited(_client.setContentFilterPolicy(nextPolicy));
    unawaited(
      _client.loadPluginsFromStore(policy: nextPolicy, isTvMode: _isTvMode),
    );
    _showNotice('私密空间已清屏锁定');
  }

  void _runStreamingProgressDemo() {
    _probeTimer?.cancel();
    setState(() => _probeProgress = 0.25);
    _showNotice('正在执行事务流式迁移与探活...');
    _probeTimer = Timer.periodic(const Duration(milliseconds: 180), (timer) {
      if (!mounted) {
        timer.cancel();
        return;
      }
      final next = _probeProgress + 0.28;
      if (next >= 1.0) {
        timer.cancel();
        setState(() => _probeProgress = 1.0);
        _showNotice('同步完成 · 列表已就地更新');
        Future<void>.delayed(const Duration(milliseconds: 220), () {
          if (mounted) setState(() => _probeProgress = 0.0);
        });
      } else {
        setState(() => _probeProgress = next);
      }
    });
  }

  void _openOmniSearchSheet() {
    final p = PrismPalette.of(context);
    final ctrl = TextEditingController();
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: EdgeInsets.fromLTRB(
            10,
            0,
            10,
            MediaQuery.viewInsetsOf(ctx).bottom + 10,
          ),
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
                        controller: ctrl,
                        autofocus: true,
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
                        onSubmitted: (val) async {
                          final raw = val.trim();
                          Navigator.of(ctx).pop();
                          if (raw.isEmpty) {
                            _openRoom(_feed[2]);
                            return;
                          }
                          final resolved = await _client.resolveLiveInput(raw);
                          if (!mounted) return;
                          if (resolved != null) {
                            _openRoom(
                              LiveCardItem(
                                platformId: resolved.platformId,
                                roomId: resolved.roomId,
                                title: '直达直播间 · $raw',
                                creatorName: resolved.platformId.toUpperCase(),
                                domain: ContentDomainKind.custom,
                                aspect: AspectProfile.landscape16x9,
                              ),
                            );
                          } else {
                            _showNotice('已按关键词「$raw」发起聚合检索');
                          }
                        },
                      ),
                    ),
                    const SizedBox(width: 8),
                    ExpressivePressable(
                      pressedScale: 0.92,
                      onTap: () async {
                        final raw = ctrl.text.trim();
                        Navigator.of(ctx).pop();
                        if (raw.isEmpty) {
                          _showNotice('请输入关键词、roomId 或直播链接');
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
                              requestId: 'omni_resolve',
                            );
                          } on Object {
                            detail = null;
                          }
                          if (!mounted) return;
                          _openRoom(
                            LiveCardItem(
                              platformId: resolved.platformId,
                              roomId: resolved.roomId,
                              platformLabel: resolved.platformId.toUpperCase(),
                              title: detail?.title.isNotEmpty == true
                                  ? detail!.title
                                  : '${resolved.platformId}:${resolved.roomId}',
                              creatorName:
                                  detail?.creatorName.isNotEmpty == true
                                  ? detail!.creatorName
                                  : resolved.roomId,
                              domain: ContentDomainKind.custom,
                              aspect: AspectProfile.landscape16x9,
                              isLive: detail?.isLive ?? true,
                              coverUrl: detail?.coverUrl,
                              isFollowed: false,
                            ),
                          );
                          return;
                        }
                        try {
                          final page = await _client.searchRooms(
                            'bilibili',
                            raw,
                            includePrivate: _policy.allowNsfw,
                            requestId: 'omni_search',
                          );
                          if (!mounted) return;
                          if (page.rooms.isNotEmpty) {
                            final r = page.rooms.first;
                            _openRoom(
                              LiveCardItem(
                                platformId: r.platformId,
                                roomId: r.roomId,
                                platformLabel: r.platformId.toUpperCase(),
                                title: r.title,
                                creatorName: r.creatorName,
                                domain: ContentDomainKind.custom,
                                aspect: AspectProfile.landscape16x9,
                                isLive: r.isLive,
                                coverUrl: r.coverUrl,
                                isFollowed: false,
                              ),
                            );
                          } else {
                            _showNotice('未找到「$raw」相关直播间');
                          }
                        } on Object catch (e) {
                          _showNotice('检索失败：$e');
                        }
                      },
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
                const SizedBox(height: 12),
                Wrap(
                  spacing: 8,
                  runSpacing: 8,
                  children: [
                    for (final chip in const [
                      '贡嘎雪山慢直播',
                      'bilibili:21452505',
                      'VCT 冠军赛',
                    ])
                      ExpressivePressable(
                        pressedScale: 0.94,
                        onTap: () {
                          Navigator.of(ctx).pop();
                          _openRoom(
                            chip.contains('21452505')
                                ? _feed[2]
                                : (chip.contains('VCT') ? _feed[3] : _feed[0]),
                          );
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
              ],
            ),
          ),
        ),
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
      _openRoom(
        LiveCardItem(
          platformId: resolved.platformId,
          roomId: resolved.roomId,
          title: '剪贴板直达 · $raw',
          creatorName: resolved.platformId.toUpperCase(),
          domain: ContentDomainKind.custom,
          aspect: AspectProfile.landscape16x9,
        ),
      );
    } else {
      _showNotice('剪贴板未识别到直播链接');
    }
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final statusOverlay = (p.isLight && (_selectedTab != 0 || _stageOpen))
        ? SystemUiOverlayStyle.dark
        : SystemUiOverlayStyle.light;

    return AnnotatedRegion<SystemUiOverlayStyle>(
      value: statusOverlay.copyWith(
        statusBarColor: Colors.transparent,
        systemNavigationBarColor: Colors.transparent,
      ),
      child: LayoutBuilder(
        builder: (context, rootConstraints) {
          final useSideRail = rootConstraints.maxWidth >= 600;
          return Scaffold(
            backgroundColor: p.canvas,
            body: Stack(
              children: [
                // Main responsive layout
                Row(
                  children: [
                    if (useSideRail && !_stageOpen) _buildSideRail(context, p),
                    Expanded(
                      child: IndexedStack(
                        index: _selectedTab,
                        children: [
                          _buildHomeView(context, p, isWide: useSideRail),
                          DiscoverScreen(
                            client: _client,
                            includePrivate: _policy.allowNsfw && !_isTvMode,
                            rooms: _policyAllowedFeed,
                            animateArtwork: widget.animateArtwork,
                            onOpenRoom: _openRoom,
                            onSelectDomain: (dom) {
                              final match = _policyAllowedFeed.firstWhere(
                                (r) => r.domain == dom,
                                orElse: () => _feed.first,
                              );
                              _openRoom(match);
                            },
                            onNotify: _showNotice,
                            onOpenPassport: (plat) {
                              setState(() => _selectedTab = 2);
                              _showNotice('请在「片库 → 站点通行证」完成 $plat 登录');
                            },
                          ),
                          SettingsScreen(
                            client: _client,
                            coreVersion: widget.coreVersion,
                            nativeConnected: widget.nativeConnected,
                            policy: _policy,
                            isTvMode: _isTvMode,
                            themeMode: widget.themeMode,
                            aesthetic: widget.aesthetic,
                            activeRecordings: _activeRecordings,
                            onThemeModeChanged: widget.onThemeModeChanged,
                            onAestheticChanged: widget.onAestheticChanged,
                            onPolicyChanged: (next) {
                              setState(() {
                                _policy = next;
                                if (!next.allowNsfw &&
                                    _selectedSpaceId == 'private') {
                                  _selectedSpaceId = 'all';
                                }
                              });
                              unawaited(_client.setContentFilterPolicy(next));
                              unawaited(
                                _client.loadPluginsFromStore(
                                  policy: next,
                                  isTvMode: _isTvMode,
                                ),
                              );
                            },
                            onTvModePreviewChanged: (v) {
                              setState(() => _isTvMode = v);
                              unawaited(
                                _client.loadPluginsFromStore(
                                  policy: _policy,
                                  isTvMode: v,
                                ),
                              );
                            },
                            onOpenChannel: _openRoom,
                            onTriggerBackupImport: _runStreamingProgressDemo,
                            onNotify: _showNotice,
                            onProxyPresetChanged: (preset, proxyUrl) {
                              unawaited(_client.setNetworkProxy(proxyUrl));
                            },
                          ),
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
                        if (_miniVisible) ...[
                          _DynamicIslandMiniPlayer(
                            item: _activeRoom,
                            audioOnly: _miniAudioOnly,
                            paused: _miniPaused,
                            isLiveSession: _hasActiveStage,
                            animate: widget.animateArtwork,
                            onTapOpen: () => _openRoom(_activeRoom),
                            onToggleAudio: () {
                              HapticFeedback.selectionClick();
                              setState(() {
                                if (_hasActiveStage) {
                                  _miniPaused = !_miniPaused;
                                } else {
                                  _miniAudioOnly = !_miniAudioOnly;
                                }
                              });
                              _showNotice(
                                _hasActiveStage
                                    ? (_miniPaused ? '已暂停后台听播' : '已恢复后台听播')
                                    : (_miniAudioOnly
                                          ? '已切入纯音频省电听播'
                                          : '已恢复实时微缩画面'),
                              );
                            },
                            onClose: () => setState(() {
                              _miniVisible = false;
                              _hasActiveStage = false;
                              _stageOpen = false;
                              _miniPaused = false;
                            }),
                          ),
                          const SizedBox(height: 10),
                        ],
                        _buildFloatingDock(p),
                      ],
                    ),
                  ),

                // Immersive 3-Mode Live Stage Overlay (keyed on Positioned.fill so toggling
                // sibling dock widgets never unmounts PlayerScreen — live audio stays active
                // with 0ms instant restore).
                if (_hasActiveStage)
                  Positioned.fill(
                    key: ValueKey<String>(
                      'active_stage_${_activeRoom.platformId}:${_activeRoom.roomId}',
                    ),
                    child: Offstage(
                      offstage: !_stageOpen,
                      child: TickerMode(
                        enabled: _stageOpen,
                        child: PlayerScreen(
                          item: _activeRoom,
                          client: _client,
                          appFilesDir: widget.appFilesDir,
                          initialMode: _stageMode,
                          queue: _policyAllowedFeed,
                          multiViewController: _multiView,
                          includePrivate: _policy.allowNsfw && !_isTvMode,
                          isTvMode: _isTvMode,
                          isCollapsed: !_stageOpen,
                          isBackgroundPaused: _miniPaused,
                          animateArtwork: widget.animateArtwork,
                          onCollapseToMiniPlayer: _collapseStage,
                          onToggleFollow: _toggleFollow,
                          onRecordingChanged: _refreshRecordings,
                          onPlayAudioOnlyCollapse: (item) {
                            setState(() {
                              _activeRoom = item;
                              _hasActiveStage = true;
                              _stageOpen = false;
                              _miniVisible = true;
                              _miniAudioOnly = true;
                              _miniPaused = false;
                            });
                            _showNotice('已进入纯音频后台听播');
                          },
                          onNotify: _showNotice,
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
          );
        },
      ),
    );
  }

  Widget _buildHomeView(
    BuildContext context,
    PrismPalette p, {
    required bool isWide,
  }) {
    final pool = _heroPool;
    final hero = pool.isEmpty
        ? _feed.first
        : pool[_heroIndex.clamp(0, pool.length - 1)];
    final rawCards = _filteredFeed;
    final cards = (_selectedSpaceId == 'all' && rawCards.length >= 4)
        ? rawCards
              .where((c) => _cardKey(c) != _cardKey(hero))
              .toList(growable: false)
        : rawCards;
    final topPad = MediaQuery.paddingOf(context).top;
    final privateUnlocked = _policy.allowNsfw && !_isTvMode;
    final visibleSpaces = _spaces
        .where((s) => !s.requiresNsfwOptIn || privateUnlocked)
        .toList();

    return ListView(
      key: const PageStorageKey<String>('home_v3_scroll'),
      padding: EdgeInsets.only(bottom: isWide ? 40 : 168),
      children: [
        // 1. Edge-to-Edge Bleeding Hero Spotlight Stage (4:5 Presence)
        SizedBox(
          height: 368,
          width: double.infinity,
          child: Stack(
            fit: StackFit.expand,
            children: [
              if (hero.coverUrl != null &&
                  hero.coverUrl!.startsWith('http') &&
                  hero.contentRating != ContentRating.nsfw)
                Image.network(
                  hero.coverUrl!,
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
                  scene: hero.resolvedScene,
                  animate: widget.animateArtwork,
                ),
              // Seamless vertical fade into current canvas
              DecoratedBox(
                decoration: BoxDecoration(
                  gradient: LinearGradient(
                    begin: Alignment.topCenter,
                    end: Alignment.bottomCenter,
                    stops: const [0.0, 0.34, 0.78, 1.0],
                    colors: [
                      const Color(0xFF070709).withValues(alpha: 0.42),
                      Colors.transparent,
                      p.canvas.withValues(alpha: 0.80),
                      p.canvas,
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
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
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
                            '${_policyAllowedFeed.length} 在线',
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
                              padding: const EdgeInsets.symmetric(
                                horizontal: 11,
                              ),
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
                          onTap: () =>
                              _openRoom(hero, mode: StageLayoutMode.director),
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
                child: Column(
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
                            color: p.liveRed,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: const Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              CircleAvatar(
                                radius: 2.8,
                                backgroundColor: Colors.white,
                              ),
                              SizedBox(width: 5),
                              Text(
                                'LIVE',
                                style: TextStyle(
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
                      style: TextStyle(
                        color: p.textPrimary,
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
                        color: p.textMuted,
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
                                  color: p.pillActiveBg,
                                  borderRadius: BorderRadius.circular(
                                    PrismTheme.pillRadius,
                                  ),
                                ),
                                child: Row(
                                  mainAxisSize: MainAxisSize.min,
                                  children: [
                                    Icon(
                                      Icons.play_arrow_rounded,
                                      size: 19,
                                      color: p.pillActiveFg,
                                    ),
                                    const SizedBox(width: 4),
                                    Text(
                                      '进入舞台',
                                      style: TextStyle(
                                        color: p.pillActiveFg,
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
                              onTap: () {
                                setState(() {
                                  _activeRoom = hero;
                                  _miniVisible = true;
                                  _miniAudioOnly = true;
                                });
                                _showNotice('已切入纯音频后台听播');
                              },
                              child: Container(
                                height: 40,
                                padding: const EdgeInsets.symmetric(
                                  horizontal: 14,
                                ),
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
                                      Icons.headphones_rounded,
                                      size: 16,
                                      color: p.textPrimary,
                                    ),
                                    const SizedBox(width: 6),
                                    Text(
                                      '听播',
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
                        // Hero Switcher Indicators
                        Row(
                          children: [
                            for (var i = 0; i < pool.length; i++)
                              GestureDetector(
                                onTap: () => _updateHero(i),
                                child: AnimatedContainer(
                                  duration: const Duration(milliseconds: 220),
                                  margin: const EdgeInsets.only(left: 6),
                                  width: i == _heroIndex ? 22 : 7,
                                  height: 7,
                                  decoration: BoxDecoration(
                                    color: i == _heroIndex
                                        ? p.pillActiveBg
                                        : p.textMuted.withValues(alpha: 0.35),
                                    borderRadius: BorderRadius.circular(99),
                                  ),
                                ),
                              ),
                          ],
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),

        // 2. Live Pulse Avatar Rings
        const SizedBox(height: 6),
        SizedBox(
          height: 82,
          child: ListView.separated(
            scrollDirection: Axis.horizontal,
            padding: const EdgeInsets.symmetric(horizontal: 16),
            itemCount: _policyAllowedFeed.length,
            separatorBuilder: (_, __) => const SizedBox(width: 14),
            itemBuilder: (_, idx) {
              final item = _policyAllowedFeed[idx];
              final accent = Color(item.accentColorValue);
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
                        gradient: LinearGradient(colors: [p.liveRed, accent]),
                      ),
                      child: Container(
                        width: 48,
                        height: 48,
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          shape: BoxShape.circle,
                          color: accent.withValues(alpha: 0.85),
                          border: Border.all(color: p.canvas, width: 2.2),
                        ),
                        child: Text(
                          item.creatorName.characters
                              .take(2)
                              .string
                              .toUpperCase(),
                          style: const TextStyle(
                            color: Colors.white,
                            fontSize: 12,
                            fontWeight: FontWeight.w700,
                          ),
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

        // 3. Single-Row Monochrome Space Capsules
        const SizedBox(height: 10),
        SizedBox(
          height: 36,
          child: ListView.separated(
            scrollDirection: Axis.horizontal,
            padding: const EdgeInsets.symmetric(horizontal: 16),
            itemCount: visibleSpaces.length,
            separatorBuilder: (_, __) => const SizedBox(width: 8),
            itemBuilder: (_, idx) {
              final sp = visibleSpaces[idx];
              final active = sp.id == _selectedSpaceId;
              return ExpressivePressable(
                pressedScale: 0.94,
                onTap: () => setState(() => _selectedSpaceId = sp.id),
                child: AnimatedContainer(
                  duration: const Duration(milliseconds: 180),
                  padding: const EdgeInsets.symmetric(horizontal: 16),
                  alignment: Alignment.center,
                  decoration: BoxDecoration(
                    color: active ? p.pillActiveBg : p.pillIdleBg,
                    borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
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
        const SizedBox(height: 14),

        // 4. Frameless Bento Poster Feed with Interruptible Inline Expand
        if (isWide)
          Padding(
            padding: const EdgeInsets.symmetric(horizontal: 16),
            child: LayoutBuilder(
              builder: (_, constraints) {
                final cols = constraints.maxWidth >= 980 ? 3 : 2;
                const gap = 14.0;
                final itemW = (constraints.maxWidth - gap * (cols - 1)) / cols;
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
      ],
    );
  }

  Widget _buildCard(LiveCardItem item) {
    final key = _cardKey(item);
    return AdaptiveLiveCard(
      item: item,
      policy: _policy,
      isTvMode: _isTvMode,
      animateArtwork: widget.animateArtwork,
      isExpanded: _expandedCardKey == key,
      onTap: () => _openRoom(item),
      onPrefetchStart: () =>
          _client.fetchRoomDetail(item.platformId, item.roomId, requestId: key),
      onPrefetchCancel: () => _client.cancelRequest(key),
      onToggleFollow: () => _toggleFollow(item),
      onToggleExpand: () => setState(() {
        _expandedCardKey = _expandedCardKey == key ? null : key;
      }),
      onAddToMultiView: () {
        _multiView.addSlot(item);
        _openRoom(item, mode: StageLayoutMode.director);
      },
      onPlayAudioOnly: () {
        setState(() {
          _activeRoom = item;
          _miniVisible = true;
          _miniAudioOnly = true;
          _expandedCardKey = null;
        });
        _showNotice('已进入纯音频后台听播');
      },
      onMoveToSpace: () {
        _client.moveFollowsToSpace([
          FollowRefDto(platformId: item.platformId, roomId: item.roomId),
        ], 'outdoor');
        setState(() => _expandedCardKey = null);
        _showNotice('已移至「自然慢直播」空间');
      },
      onStartRecord: () {
        setState(() {
          _activeRecordings = [..._activeRecordings, key];
          _expandedCardKey = null;
        });
        _showNotice('已开启零拷贝后台录制');
      },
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
                        onTap: () => setState(() => _selectedTab = i),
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
              onTap: () => setState(() => _selectedTab = i),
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
        ],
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
                          if (item.coverUrl != null &&
                              item.coverUrl!.startsWith('http') &&
                              item.contentRating != ContentRating.nsfw)
                            Image.network(
                              item.coverUrl!,
                              fit: BoxFit.cover,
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
