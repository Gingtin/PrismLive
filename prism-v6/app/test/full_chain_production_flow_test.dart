import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_live_app/bridge/prism_core_client.dart';
import 'package:prism_live_app/main.dart';
import 'package:prism_live_app/models/prism_models.dart';
import 'package:prism_live_app/models/prism_preferences.dart';
import 'package:prism_live_app/screens/player_screen.dart';
import 'package:prism_live_app/screens/settings_screen.dart';
import 'package:prism_live_app/theme/prism_theme.dart';

/// Programmable [PrismCoreClient] exercising real production UI branches
/// (`enablePreviewSeed: false`, error/retry, pagination, spaces, search, EPG, history).
class ProgrammableTestCoreClient extends StubPrismCoreClient {
  bool failFollowsLoad = false;
  bool failDanmakuConnect = false;
  final Map<String, List<RoomSummary>> searchCatalog = {};
  final Map<int, List<RoomSummary>> popularPages = {};
  final List<int> requestedPopularPages = [];
  final List<String> requestedSearchKeywords = [];
  final Map<String, LiveStatusSnapshotDto> liveBatchOverrides = {};
  final Map<String, IptvFetchResultDto> iptvCatalog = {};
  final Map<String, List<EpgNowNextEntryDto>> epgCatalog = {};

  @override
  Future<LiveRoomPageDto> fetchPopular(
    String platformId, {
    int page = 1,
    int pageSize = 20,
    bool includePrivate = false,
    String? requestId,
  }) async {
    requestedPopularPages.add(page);
    if (platformId != 'bilibili') {
      return const LiveRoomPageDto(rooms: [], hasMore: false);
    }
    final items = popularPages[page] ?? const [];
    final hasMore = popularPages.containsKey(page + 1);
    return LiveRoomPageDto(rooms: items, hasMore: hasMore);
  }

  @override
  Future<List<LiveStatusSnapshotDto>> checkLiveBatch(
    List<FollowRefDto> targets, {
    int maxConcurrency = 4,
    String? requestId,
  }) async {
    return [
      for (final t in targets)
        liveBatchOverrides['${t.platformId}:${t.roomId}'] ??
            LiveStatusSnapshotDto(
              platformId: t.platformId,
              roomId: t.roomId,
              isLive: false,
              title: '',
              creatorName: '',
              viewerCount: 0,
              checkedAtMs: DateTime.now().millisecondsSinceEpoch,
            ),
    ];
  }

  @override
  Future<int> connectLiveDanmaku(
    String platformId,
    String roomId, {
    int chatCap = 512,
    int priorityCap = 128,
    int dedupWindow = 256,
  }) async {
    if (failDanmakuConnect) {
      throw const AppErrorDto(code: 'network', detail: '弹幕网关握手失败');
    }
    return 7001;
  }

  @override
  Future<CursorPageDto<FollowSummaryDto>> listFollowsSummaryPage({
    String? customSpaceId,
    PageCursorDto? cursor,
    int limit = 30,
    bool includePrivate = false,
    bool isTvMode = false,
  }) async {
    if (failFollowsLoad) {
      throw const AppErrorDto(code: 'network', detail: '上游网关连接超时');
    }
    return super.listFollowsSummaryPage(
      customSpaceId: customSpaceId,
      cursor: cursor,
      limit: limit,
      includePrivate: includePrivate,
      isTvMode: isTvMode,
    );
  }

  @override
  Future<LiveRoomPageDto> searchAllPlatforms(
    String keyword, {
    List<String> platforms = const [],
    int page = 1,
    bool includePrivate = false,
    int maxConcurrency = 4,
    String? requestId,
  }) async {
    final items = searchCatalog[keyword] ?? const [];
    requestedSearchKeywords.add(keyword);
    return LiveRoomPageDto(rooms: items, hasMore: false);
  }

  @override
  Future<IptvFetchResultDto> fetchIptvM3u(
    String url, {
    String? etag,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    String? requestId,
  }) async {
    return iptvCatalog[url] ??
        const IptvFetchResultDto(notModified: false, channels: []);
  }

  @override
  Future<List<EpgNowNextEntryDto>> fetchIptvEpg(
    String url,
    List<String> channelIds,
    int nowKey, {
    String? requestId,
  }) async {
    return epgCatalog[url] ?? const [];
  }
}

Future<void> _pumpFrames(WidgetTester tester, [int ms = 260]) async {
  await tester.pump();
  await tester.pump(Duration(milliseconds: ms));
}

void main() {
  testWidgets(
    'Production Home handles network error -> retry recovery, space assignment, audio-only & direct recording',
    (tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(() {
        tester.view.resetPhysicalSize();
        tester.view.resetDevicePixelRatio();
      });

      final client = ProgrammableTestCoreClient()..failFollowsLoad = true;
      for (var i = 1; i <= 4; i++) {
        await client.upsertFollow(
          FollowSummaryDto(
            platformId: 'bilibili',
            roomId: '100$i',
            creatorName: '主播$i号',
            title: '真机实测舞台 $i',
            domain: ContentDomainKind.musicPerformance,
            aspect: AspectProfile.landscape16x9,
            followedAtMs: 1700000000000 + i * 1000,
          ),
        );
      }

      await tester.pumpWidget(
        PrismLiveApp(
          clientOverride: client,
          enablePreviewSeed: false,
          animateArtwork: false,
        ),
      );
      await _pumpFrames(tester);

      // 1. Error state is surfaced transparently (zero fake seed data!)
      expect(find.text('无法拉取直播流数据'), findsOneWidget);
      expect(find.textContaining('上游网关连接超时'), findsOneWidget);
      expect(find.text('川西贡嘎雪山 · 银河星空慢直播'), findsNothing);

      // 2. Recover on Retry tap -> loads real persisted follows
      client.failFollowsLoad = false;
      await tester.tap(find.text('重试连接'));
      await _pumpFrames(tester);

      expect(find.text('无法拉取直播流数据'), findsNothing);
      expect(find.text('真机实测舞台 4'), findsWidgets);

      // 3. Hero '听播' mounts real background audio session & updates mini-player
      await tester.tap(find.text('听播').first);
      await _pumpFrames(tester);
      expect(find.textContaining('后台听播中'), findsOneWidget);
      expect((await client.listHistoryPage()).items, isNotEmpty);

      // 4. Expand first feed card -> '分组' opens real Space Picker sheet -> move to '游戏赛事'
      await tester.drag(find.byType(ListView).first, const Offset(0, -320));
      await _pumpFrames(tester);
      final expandBtn = find.bySemanticsLabel('展开快捷操作').first;
      await tester.ensureVisible(expandBtn);
      await tester.pump();
      await tester.tap(expandBtn);
      await _pumpFrames(tester, 320);

      await tester.tap(find.text('移入自定义空间'));
      await _pumpFrames(tester, 320);
      expect(find.textContaining('移动「'), findsOneWidget);
      await tester.tap(find.text('游戏赛事').last);
      await _pumpFrames(tester);

      // 5. Re-open card action sheet -> '开始原画直录' opens stage & invokes startZeroCopyRecord
      final expandBtn2 = find.bySemanticsLabel('展开快捷操作').first;
      await tester.ensureVisible(expandBtn2);
      await tester.pump();
      await tester.tap(expandBtn2);
      await _pumpFrames(tester, 320);

      await tester.tap(find.text('开始原画直录'));
      await _pumpFrames(tester, 300);
      expect(await client.listActiveRecordings(), isNotEmpty);
    },
  );

  testWidgets(
    'Vertical stage swipe genuinely switches active channel and syncs mini-player & watch history',
    (tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(() {
        tester.view.resetPhysicalSize();
        tester.view.resetDevicePixelRatio();
      });

      final client = ProgrammableTestCoreClient();
      await client.upsertFollow(
        const FollowSummaryDto(
          platformId: 'douyin',
          roomId: 'v1',
          creatorName: '竖屏舞者A',
          title: '第一直播间',
          domain: ContentDomainKind.danceStage,
          aspect: AspectProfile.portrait9x16,
          followedAtMs: 2000,
        ),
      );
      await client.upsertFollow(
        const FollowSummaryDto(
          platformId: 'douyin',
          roomId: 'v2',
          creatorName: '竖屏歌手B',
          title: '第二直播间',
          domain: ContentDomainKind.musicPerformance,
          aspect: AspectProfile.portrait9x16,
          followedAtMs: 1000,
        ),
      );

      await tester.pumpWidget(
        PrismLiveApp(
          clientOverride: client,
          enablePreviewSeed: false,
          animateArtwork: false,
        ),
      );
      await _pumpFrames(tester);

      // Enter stage (auto-selects vertical mode for portrait9x16 room v1)
      await tester.tap(find.text('进入舞台'));
      await _pumpFrames(tester);
      expect(find.text('上下滑切台'), findsOneWidget);
      expect(find.text('第一直播间'), findsWidgets);

      // Swipe up to switch to room v2
      await tester.drag(find.byType(PageView), const Offset(0, -640));
      await _pumpFrames(tester, 400);
      expect(find.text('第二直播间'), findsWidgets);

      // Collapse stage -> mini-player reflects newly switched room v2!
      await tester.tap(find.text('灵动小窗'));
      await _pumpFrames(tester);
      expect(find.textContaining('竖屏歌手B'), findsWidgets);

      final history = await client.listHistoryPage();
      expect(history.items.map((e) => e.roomId), containsAll(['v1', 'v2']));
    },
  );

  testWidgets(
    'OmniSearch multi-platform aggregation, Watch History sheet, and IPTV XMLTV EPG end-to-end',
    (tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(() {
        tester.view.resetPhysicalSize();
        tester.view.resetDevicePixelRatio();
      });

      final client = ProgrammableTestCoreClient();
      client.searchCatalog['交响乐'] = const [
        RoomSummary(
          platformId: 'bilibili',
          roomId: 'symphony_01',
          title: '柏林之夜现场交响',
          creatorName: '古典音乐台',
          isLive: true,
        ),
      ];
      client.iptvCatalog['https://example.com/tv.m3u'] =
          const IptvFetchResultDto(
            notModified: false,
            etag: '"v1"',
            channels: [
              IptvChannelDto(
                id: 'cctv1',
                tvgId: 'CCTV1',
                name: 'CCTV-1 综合',
                group: '央视频道',
                streamUrl: 'https://example.com/cctv1.m3u8',
              ),
            ],
          );
      client.epgCatalog['https://example.com/epg.xml.gz'] = const [
        EpgNowNextEntryDto(
          channelId: 'CCTV1',
          now: EpgProgrammeDto(
            channelId: 'CCTV1',
            title: '晚间新闻直播',
            startKey: 20200101000000,
            stopKey: 20990101000000,
          ),
          next: EpgProgrammeDto(
            channelId: 'CCTV1',
            title: '纪录片精选',
            startKey: 20990101000000,
            stopKey: 20990101020000,
          ),
        ),
      ];
      await client.upsertIptvSubscription(
        const IptvSubscriptionDto(
          id: 'sub_1',
          name: '高清电视源',
          m3uUrl: 'https://example.com/tv.m3u',
          epgUrl: 'https://example.com/epg.xml.gz',
          updatedAtMs: 1700000000000,
        ),
      );
      await client.recordHistory(
        const WatchHistoryEntryDto(
          id: 'h_1',
          platformId: 'huya',
          roomId: '8801',
          title: '历史回看测试房',
          creatorName: '老主播',
          watchedAtMs: 1700000050000,
          durationSecs: 185,
        ),
      );

      await tester.pumpWidget(
        PrismLiveApp(
          clientOverride: client,
          enablePreviewSeed: false,
          animateArtwork: false,
        ),
      );
      await _pumpFrames(tester);

      // 1. Multi-platform OmniSearch
      await tester.tap(find.bySemanticsLabel('搜索或粘贴直播链接'));
      await _pumpFrames(tester, 300);
      await tester.enterText(find.byType(TextField).first, '交响乐');
      await tester.tap(find.text('直达'));
      await _pumpFrames(tester, 300);
      expect(find.text('柏林之夜现场交响'), findsOneWidget);
      Navigator.of(tester.element(find.text('柏林之夜现场交响'))).pop();
      await _pumpFrames(tester, 300);

      // 2. Vault -> Watch History Sheet
      await tester.tap(find.text('片库'));
      await _pumpFrames(tester);
      await tester.tap(find.text('观看足迹'));
      await _pumpFrames(tester, 300);
      expect(find.text('历史回看测试房'), findsOneWidget);
      expect(find.textContaining('观看 3m 5s'), findsOneWidget);
      await tester.tap(find.text('清空足迹'));
      await _pumpFrames(tester);
      expect(find.text('暂无观看足迹'), findsOneWidget);
      Navigator.of(tester.element(find.text('暂无观看足迹'))).pop();
      await _pumpFrames(tester, 300);

      // 3. Vault -> scroll down above floating dock -> IPTV & XMLTV Live EPG
      await tester.drag(find.byType(ListView).last, const Offset(0, -340));
      await _pumpFrames(tester);
      await tester.tap(find.text('IPTV 与节目单'));
      await _pumpFrames(tester, 350);
      expect(find.text('CCTV-1 综合'), findsOneWidget);
      expect(find.textContaining('晚间新闻直播'), findsOneWidget);
      expect(find.textContaining('稍后：纪录片精选'), findsOneWidget);
    },
  );

  testWidgets(
    'Honest follow probe error badges never fake LIVE and rotation advances popular page',
    (tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(() {
        tester.view.resetPhysicalSize();
        tester.view.resetDevicePixelRatio();
      });

      // 1. Saved follow whose live probe fails must show '探活失败' rather than 'LIVE'
      final followClient = ProgrammableTestCoreClient();
      followClient.liveBatchOverrides['bilibili:probe_err'] =
          const LiveStatusSnapshotDto(
            platformId: 'bilibili',
            roomId: 'probe_err',
            isLive: false,
            title: '',
            creatorName: '',
            viewerCount: 0,
            checkedAtMs: 1700000000000,
            error: AppErrorDto(code: 'network', detail: 'timeout'),
          );
      await followClient.upsertFollow(
        const FollowSummaryDto(
          platformId: 'bilibili',
          roomId: 'probe_err',
          creatorName: '测试主播X',
          title: '探活失败校验房',
          domain: ContentDomainKind.gamingEsports,
          aspect: AspectProfile.landscape16x9,
          followedAtMs: 1700000001000,
        ),
      );
      await tester.pumpWidget(
        PrismLiveApp(
          clientOverride: followClient,
          enablePreviewSeed: false,
          animateArtwork: false,
        ),
      );
      await _pumpFrames(tester, 350);
      expect(find.textContaining('探活失败'), findsWidgets);
      expect(find.text('OFFLINE'), findsOneWidget);
      expect(find.text('LIVE'), findsNothing);

      // 2. 0-follow discovery mode '换一批' advances fetchPopular to page 2
      final popClient = ProgrammableTestCoreClient();
      popClient.popularPages[1] = const [
        RoomSummary(
          platformId: 'bilibili',
          roomId: 'pop_p1_1',
          title: '第一批热门舞台',
          creatorName: '首批主播1',
          isLive: true,
        ),
        RoomSummary(
          platformId: 'bilibili',
          roomId: 'pop_p1_2',
          title: '第一批热门舞台二',
          creatorName: '首批主播2',
          isLive: true,
        ),
        RoomSummary(
          platformId: 'bilibili',
          roomId: 'pop_p1_3',
          title: '第一批热门舞台三',
          creatorName: '首批主播3',
          isLive: true,
        ),
        RoomSummary(
          platformId: 'bilibili',
          roomId: 'pop_p1_4',
          title: '第一批热门舞台四',
          creatorName: '首批主播4',
          isLive: true,
        ),
      ];
      popClient.popularPages[2] = const [
        RoomSummary(
          platformId: 'bilibili',
          roomId: 'pop_p2',
          title: '第二批热门舞台',
          creatorName: '次批主播',
          isLive: true,
        ),
      ];
      await tester.pumpWidget(
        PrismLiveApp(
          key: const ValueKey<String>('pop_rotation_app'),
          clientOverride: popClient,
          enablePreviewSeed: false,
          animateArtwork: false,
        ),
      );
      await _pumpFrames(tester, 350);
      expect(find.text('第一批热门舞台'), findsWidgets);

      final rotateBtn = find.text('换一批');
      await tester.tap(rotateBtn);
      await _pumpFrames(tester, 350);

      expect(popClient.requestedPopularPages, contains(2));
      expect(find.text('第二批热门舞台'), findsWidgets);
    },
  );

  testWidgets(
    'Discover Bento domain card triggers searchAllPlatforms and heart toggle syncs to Home',
    (tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(() {
        tester.view.resetPhysicalSize();
        tester.view.resetDevicePixelRatio();
      });

      final client = ProgrammableTestCoreClient();
      client.searchCatalog['户外 风景 航拍'] = const [
        RoomSummary(
          platformId: 'bilibili',
          roomId: 'slow_99',
          title: '雪域高原24h实景',
          creatorName: '极光观测站',
          isLive: true,
        ),
      ];

      await tester.pumpWidget(
        PrismLiveApp(
          clientOverride: client,
          enablePreviewSeed: false,
          animateArtwork: false,
        ),
      );
      await _pumpFrames(tester, 300);

      await tester.tap(find.text('漫游'));
      await _pumpFrames(tester, 300);

      await tester.tap(find.text('24h 极光与铁道'));
      await _pumpFrames(tester, 350);

      expect(client.requestedSearchKeywords, contains('户外 风景 航拍'));
      expect(find.text('雪域高原24h实景'), findsOneWidget);

      await tester.tap(find.bySemanticsLabel('加入关注').first);
      await _pumpFrames(tester, 300);

      await tester.tap(find.text('关注'));
      await _pumpFrames(tester, 300);
      expect(find.text('雪域高原24h实景'), findsWidgets);
    },
  );

  testWidgets(
    'Player danmaku failure displays retry recovery and Vault lists/plays/deletes saved recordings',
    (tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(() {
        tester.view.resetPhysicalSize();
        tester.view.resetDevicePixelRatio();
      });

      // 1. Danmaku failure surfaces error + '重连弹幕' button and recovers
      final dmClient = ProgrammableTestCoreClient()..failDanmakuConnect = true;
      await tester.pumpWidget(
        MaterialApp(
          theme: PrismTheme.build(PrismAesthetic.obsidianCinema),
          home: Scaffold(
            body: PlayerScreen(
              item: const LiveCardItem(
                platformId: 'bilibili',
                roomId: 'dm_1',
                title: '弹幕重连测试房',
                creatorName: '测试主播',
                domain: ContentDomainKind.musicPerformance,
                aspect: AspectProfile.landscape16x9,
              ),
              client: dmClient,
              enablePreviewSeed: false,
              animateArtwork: false,
            ),
          ),
        ),
      );
      await _pumpFrames(tester, 300);
      expect(find.textContaining('弹幕连接失败'), findsOneWidget);
      expect(find.text('重连弹幕'), findsOneWidget);

      dmClient.failDanmakuConnect = false;
      await tester.tap(find.text('重连弹幕'));
      await _pumpFrames(tester, 300);
      expect(find.text('弹幕通道已连接，等待观众实时发言…'), findsOneWidget);

      // 2. Saved zero-copy recording appears in Vault, opens via '回放', and deletes from disk
      final tempDir = Directory.systemTemp.createTempSync('prism_rec_test_');
      final recDir = Directory(
        '${tempDir.path}${Platform.pathSeparator}recordings',
      )..createSync(recursive: true);
      final recFile = File(
        '${recDir.path}${Platform.pathSeparator}demo_capture.flv',
      )..writeAsBytesSync(List<int>.filled(2048, 7));
      addTearDown(() {
        if (tempDir.existsSync()) {
          tempDir.deleteSync(recursive: true);
        }
      });

      LiveCardItem? openedPlayback;
      await tester.pumpWidget(
        MaterialApp(
          theme: PrismTheme.build(PrismAesthetic.obsidianCinema),
          home: Scaffold(
            body: SettingsScreen(
              policy: const ContentFilterPolicy(),
              isTvMode: false,
              themeMode: ThemeMode.dark,
              onThemeModeChanged: (_) {},
              onPolicyChanged: (_) {},
              onTvModePreviewChanged: (_) {},
              client: dmClient,
              appFilesDir: tempDir.path,
              onOpenChannel: (item) => openedPlayback = item,
            ),
          ),
        ),
      );
      for (var i = 0; i < 6; i++) {
        await tester.runAsync(
          () => Future<void>.delayed(const Duration(milliseconds: 50)),
        );
        await tester.pump(const Duration(milliseconds: 50));
      }
      expect(find.text('demo_capture.flv'), findsOneWidget);

      await tester.tap(find.text('回放'));
      await _pumpFrames(tester, 120);
      expect(openedPlayback?.platformId, 'local_recording');
      expect(openedPlayback?.streamUrl, recFile.path);

      await tester.tap(find.text('删除'));
      for (var i = 0; i < 6; i++) {
        await tester.runAsync(
          () => Future<void>.delayed(const Duration(milliseconds: 50)),
        );
        await tester.pump(const Duration(milliseconds: 50));
      }
      expect(recFile.existsSync(), isFalse);
      expect(find.text('demo_capture.flv'), findsNothing);
    },
  );

  test('PrismUiPreferences persists aesthetic, proxy, and TV mode', () async {
    final tempDir = await Directory.systemTemp.createTemp('prism_prefs_test_');
    addTearDown(() async {
      if (await tempDir.exists()) {
        await tempDir.delete(recursive: true);
      }
    });

    const original = PrismUiPreferences(
      aesthetic: PrismAesthetic.titaniumLight,
      proxyPreset: 'system',
      customProxyUrl: 'http://127.0.0.1:7890',
      isTvMode: true,
    );
    await original.save(tempDir.path);
    final loaded = await PrismUiPreferences.load(tempDir.path);

    expect(loaded.aesthetic, PrismAesthetic.titaniumLight);
    expect(loaded.proxyPreset, 'system');
    expect(loaded.customProxyUrl, 'http://127.0.0.1:7890');
    expect(loaded.isTvMode, isTrue);
    expect(loaded.effectiveProxyUrl(), 'http://127.0.0.1:7890');
  });
}
