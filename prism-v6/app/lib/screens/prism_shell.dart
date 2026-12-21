import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';

import '../models/prism_models.dart';
import '../theme/apple_hig_theme.dart';
import '../widgets/adaptive_live_card.dart';
import 'channels_screen.dart';
import 'discover_screen.dart';
import 'multiview_screen.dart';
import 'player_screen.dart';
import 'settings_screen.dart';

/// Adaptive 4-Tab Apple HIG Navigation Shell:
/// - Desktop/macOS/Tablet (>= 840px): NavigationRail split layout
/// - Mobile (< 840px): Clean iOS 18 bottom tab bar
/// - Uses `IndexedStack` to preserve tab state & scroll position
/// - Uses `FocusTraversalGroup` per section for deterministic Android TV D-Pad navigation
/// - Separates 9:16 Portrait Poster Shelf from 16:9 Landscape Grid (zero RenderFlex overflow)
class PrismShell extends StatefulWidget {
  const PrismShell({
    super.key,
    required this.themeMode,
    required this.onThemeModeChanged,
  });

  final ThemeMode themeMode;
  final ValueChanged<ThemeMode> onThemeModeChanged;

  @override
  State<PrismShell> createState() => _PrismShellState();
}

class _PrismShellState extends State<PrismShell> {
  int _selectedTab = 0;
  String _selectedSpaceId = 'all';
  ContentFilterPolicy _policy = const ContentFilterPolicy();
  bool _isTvMode = false;

  static const _spaces = [
    SpaceItem(id: 'all', name: '全部', subtitle: '多元直播聚合', domains: []),
    SpaceItem(
      id: 'travel',
      name: '旅行户外',
      subtitle: '自驾 / 露营 / 慢直播',
      domains: [ContentDomainKind.travelOutdoor, ContentDomainKind.slowLive],
    ),
    SpaceItem(
      id: 'music_stage',
      name: '音乐与舞台',
      subtitle: '弹唱 / 舞蹈 / 音乐现场',
      domains: [
        ContentDomainKind.musicPerformance,
        ContentDomainKind.danceStage,
      ],
    ),
    SpaceItem(
      id: 'gaming',
      name: '游戏电竞',
      subtitle: '赛事 / 主机 / 独立游戏',
      domains: [ContentDomainKind.gamingEsports],
    ),
    SpaceItem(
      id: 'tv',
      name: '电视频道',
      subtitle: 'IPTV / EPG 节目单',
      domains: [ContentDomainKind.liveTv],
    ),
  ];

  static const _sampleFeed = [
    LiveCardItem(
      platformId: 'huya',
      roomId: '660000',
      title: '川西高原自驾露营 · 实时星空慢直播',
      creatorName: '阿远在路上',
      domain: ContentDomainKind.travelOutdoor,
      aspect: AspectProfile.portrait9x16,
      viewerLabel: '1.8万',
    ),
    LiveCardItem(
      platformId: 'bilibili',
      roomId: '21452505',
      title: '深夜木吉他不插电弹唱会',
      creatorName: '民谣拾光',
      domain: ContentDomainKind.musicPerformance,
      aspect: AspectProfile.landscape16x9,
      viewerLabel: '9.4千',
    ),
    LiveCardItem(
      platformId: 'douyin',
      roomId: '80017709309',
      title: '古典舞排练厅 · 4K 竖屏直拍',
      creatorName: '舞者清欢',
      domain: ContentDomainKind.danceStage,
      aspect: AspectProfile.portrait9x16,
      viewerLabel: '2.3万',
    ),
    LiveCardItem(
      platformId: 'youtube',
      roomId: 'jfKfPfyJRdk',
      title: 'Shibuya Crossing 24/7 Scenic Live Cam',
      creatorName: 'TokyoLiveCam',
      domain: ContentDomainKind.slowLive,
      aspect: AspectProfile.landscape16x9,
      viewerLabel: '4.1千',
    ),
    LiveCardItem(
      platformId: 'douyu',
      roomId: '9999',
      title: '主机动作冒险 · 60fps 原画实况',
      creatorName: '像素老陈',
      domain: ContentDomainKind.gamingEsports,
      aspect: AspectProfile.landscape16x9,
      viewerLabel: '1.2万',
    ),
    LiveCardItem(
      platformId: 'twitch',
      roomId: 'tokyo_dj_live',
      title: 'Private Test Stream (NSFW Tagged)',
      creatorName: 'LocalTestSource',
      domain: ContentDomainKind.custom,
      aspect: AspectProfile.landscape16x9,
      contentRating: ContentRating.nsfw,
      viewerLabel: '测试源',
    ),
  ];

  List<LiveCardItem> get _policyAllowedFeed {
    return _sampleFeed
        .where((item) => _policy.allows(item.contentRating, isTvMode: _isTvMode))
        .toList();
  }

  List<LiveCardItem> get _filteredFeed {
    final activeSpace = _spaces.firstWhere(
      (s) => s.id == _selectedSpaceId,
      orElse: () => _spaces.first,
    );
    return _policyAllowedFeed.where((item) {
      if (activeSpace.domains.isEmpty) return true;
      return activeSpace.domains.contains(item.domain);
    }).toList();
  }

  void _openPlayer(LiveCardItem item) {
    Navigator.of(context).push(
      CupertinoPageRoute<void>(
        builder: (_) => PlayerScreen(item: item),
      ),
    );
  }

  void _openMultiView() {
    final allowed = _policyAllowedFeed;
    final initial = _filteredFeed.isNotEmpty
        ? _filteredFeed.take(2).toList()
        : allowed.take(2).toList();
    Navigator.of(context).push(
      CupertinoPageRoute<void>(
        builder: (_) => MultiViewScreen(
          initialSlots: initial,
          availableRooms: allowed,
        ),
      ),
    );
  }

  void _jumpToDomainSpace(ContentDomainKind domain) {
    final match = _spaces.firstWhere(
      (s) => s.domains.contains(domain),
      orElse: () => _spaces.first,
    );
    setState(() {
      _selectedSpaceId = match.id;
      _selectedTab = domain == ContentDomainKind.liveTv ? 2 : 0;
    });
  }

  @override
  Widget build(BuildContext context) {
    final width = MediaQuery.sizeOf(context).width;
    final isWide = width >= 840;

    final pages = [
      _buildSpacesView(context),
      DiscoverScreen(
        onOpenRoom: _openPlayer,
        onSelectDomain: _jumpToDomainSpace,
      ),
      ChannelsScreen(
        policy: _policy,
        isTvMode: _isTvMode,
        onOpenChannel: _openPlayer,
        onOpenSettings: () => setState(() => _selectedTab = 3),
      ),
      SettingsScreen(
        policy: _policy,
        isTvMode: _isTvMode,
        themeMode: widget.themeMode,
        onThemeModeChanged: widget.onThemeModeChanged,
        onPolicyChanged: (p) => setState(() => _policy = p),
        onTvModePreviewChanged: (tv) => setState(() => _isTvMode = tv),
      ),
    ];

    final content = IndexedStack(
      index: _selectedTab,
      children: pages,
    );

    if (isWide) {
      return Scaffold(
        body: Row(
          children: [
            FocusTraversalGroup(
              policy: ReadingOrderTraversalPolicy(),
              child: NavigationRail(
                selectedIndex: _selectedTab,
                onDestinationSelected: (idx) =>
                    setState(() => _selectedTab = idx),
                extended: width >= 1120,
                destinations: const [
                  NavigationRailDestination(
                    icon: Icon(CupertinoIcons.sparkles),
                    label: Text('空间'),
                  ),
                  NavigationRailDestination(
                    icon: Icon(CupertinoIcons.compass),
                    label: Text('发现'),
                  ),
                  NavigationRailDestination(
                    icon: Icon(CupertinoIcons.tv),
                    label: Text('频道'),
                  ),
                  NavigationRailDestination(
                    icon: Icon(CupertinoIcons.settings),
                    label: Text('设置'),
                  ),
                ],
              ),
            ),
            const VerticalDivider(width: 1),
            Expanded(child: SafeArea(child: content)),
          ],
        ),
      );
    }

    return Scaffold(
      body: SafeArea(child: content),
      bottomNavigationBar: NavigationBar(
        selectedIndex: _selectedTab,
        onDestinationSelected: (idx) => setState(() => _selectedTab = idx),
        destinations: const [
          NavigationDestination(
            icon: Icon(CupertinoIcons.sparkles),
            label: '空间',
          ),
          NavigationDestination(
            icon: Icon(CupertinoIcons.compass),
            label: '发现',
          ),
          NavigationDestination(
            icon: Icon(CupertinoIcons.tv),
            label: '频道',
          ),
          NavigationDestination(
            icon: Icon(CupertinoIcons.settings),
            label: '设置',
          ),
        ],
      ),
    );
  }

  Widget _buildSpacesView(BuildContext context) {
    final items = _filteredFeed;
    final portraitItems =
        items.where((i) => i.aspect == AspectProfile.portrait9x16).toList();
    final landscapeItems =
        items.where((i) => i.aspect != AspectProfile.portrait9x16).toList();

    return CustomScrollView(
      key: const PageStorageKey<String>('spaces_scroll'),
      slivers: [
        SliverPadding(
          padding: const EdgeInsets.fromLTRB(20, 20, 20, 12),
          sliver: SliverToBoxAdapter(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Text(
                      'PrismLive',
                      style: Theme.of(context).textTheme.headlineMedium,
                    ),
                    const Spacer(),
                    if (_isTvMode) ...[
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 10,
                          vertical: 4,
                        ),
                        decoration: BoxDecoration(
                          color: AppleHigTheme.accentBlue
                              .withValues(alpha: 0.14),
                          borderRadius: BorderRadius.circular(999),
                        ),
                        child: const Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Icon(
                              CupertinoIcons.tv,
                              size: 13,
                              color: AppleHigTheme.accentBlue,
                            ),
                            SizedBox(width: 5),
                            Text(
                              'TV 安全预览',
                              style: TextStyle(
                                fontSize: 11,
                                fontWeight: FontWeight.w600,
                                color: AppleHigTheme.accentBlue,
                              ),
                            ),
                          ],
                        ),
                      ),
                      const SizedBox(width: 8),
                    ],
                    FilledButton.tonalIcon(
                      onPressed: _openMultiView,
                      icon: const Icon(
                        CupertinoIcons.rectangle_grid_2x2,
                        size: 15,
                      ),
                      label: const Text('多屏同看'),
                    ),
                  ],
                ),
                const SizedBox(height: 14),
                FocusTraversalGroup(
                  policy: ReadingOrderTraversalPolicy(),
                  child: SingleChildScrollView(
                    scrollDirection: Axis.horizontal,
                    child: Row(
                      children: _spaces.map((space) {
                        final selected = space.id == _selectedSpaceId;
                        return Padding(
                          padding: const EdgeInsets.only(right: 8),
                          child: ChoiceChip(
                            label: Text(space.name),
                            selected: selected,
                            selectedColor: AppleHigTheme.accentBlue
                                .withValues(alpha: 0.16),
                            onSelected: (_) {
                              if (space.id == 'tv') {
                                setState(() => _selectedTab = 2);
                                return;
                              }
                              setState(() => _selectedSpaceId = space.id);
                            },
                          ),
                        );
                      }).toList(),
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
        if (items.isEmpty)
          SliverFillRemaining(
            hasScrollBody: false,
            child: Center(
              child: Padding(
                padding: const EdgeInsets.all(32),
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Icon(
                      CupertinoIcons.sparkles,
                      size: 40,
                      color: Theme.of(context)
                          .colorScheme
                          .onSurface
                          .withValues(alpha: 0.35),
                    ),
                    const SizedBox(height: 12),
                    Text(
                      '当前空间暂无可见直播',
                      style: Theme.of(context).textTheme.titleMedium,
                    ),
                    const SizedBox(height: 6),
                    Text(
                      '可前往「发现」粘贴任意平台链接，或在「设置」中检查内容过滤策略',
                      textAlign: TextAlign.center,
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                    const SizedBox(height: 16),
                    FilledButton.tonalIcon(
                      onPressed: () => setState(() => _selectedTab = 1),
                      icon: const Icon(CupertinoIcons.compass, size: 16),
                      label: const Text('前往发现页'),
                    ),
                  ],
                ),
              ),
            ),
          ),
        if (portraitItems.isNotEmpty) ...[
          SliverPadding(
            padding: const EdgeInsets.fromLTRB(20, 8, 20, 10),
            sliver: SliverToBoxAdapter(
              child: Text(
                '竖屏沉浸现场 · 9:16',
                style: Theme.of(context).textTheme.titleMedium,
              ),
            ),
          ),
          SliverToBoxAdapter(
            child: FocusTraversalGroup(
              policy: ReadingOrderTraversalPolicy(),
              child: SizedBox(
                height: 368,
                child: ListView.separated(
                  padding: const EdgeInsets.symmetric(horizontal: 20),
                  scrollDirection: Axis.horizontal,
                  itemCount: portraitItems.length,
                  separatorBuilder: (_, __) => const SizedBox(width: 14),
                  itemBuilder: (context, index) => SizedBox(
                    width: 186,
                    child: AdaptiveLiveCard(
                      item: portraitItems[index],
                      policy: _policy,
                      isTvMode: _isTvMode,
                      onTap: () => _openPlayer(portraitItems[index]),
                    ),
                  ),
                ),
              ),
            ),
          ),
        ],
        if (landscapeItems.isNotEmpty) ...[
          SliverPadding(
            padding: const EdgeInsets.fromLTRB(20, 14, 20, 10),
            sliver: SliverToBoxAdapter(
              child: Text(
                '宽屏精选 · 16:9',
                style: Theme.of(context).textTheme.titleMedium,
              ),
            ),
          ),
          SliverPadding(
            padding: const EdgeInsets.fromLTRB(20, 0, 20, 28),
            sliver: SliverGrid(
              gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
                maxCrossAxisExtent: 340,
                mainAxisSpacing: 16,
                crossAxisSpacing: 16,
                childAspectRatio: 1.24,
              ),
              delegate: SliverChildBuilderDelegate(
                (context, index) => AdaptiveLiveCard(
                  item: landscapeItems[index],
                  policy: _policy,
                  isTvMode: _isTvMode,
                  onTap: () => _openPlayer(landscapeItems[index]),
                ),
                childCount: landscapeItems.length,
              ),
            ),
          ),
        ],
      ],
    );
  }
}
