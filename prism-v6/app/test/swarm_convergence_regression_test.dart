import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_live_app/bridge/prism_core_client.dart';
import 'package:prism_live_app/models/prism_models.dart';
import 'package:prism_live_app/models/prism_preferences.dart';
import 'package:prism_live_app/player/prism_video_engine.dart';
import 'package:prism_live_app/screens/channels_screen.dart';
import 'package:prism_live_app/screens/multiview_screen.dart';
import 'package:prism_live_app/screens/player_screen.dart';
import 'package:prism_live_app/screens/prism_shell.dart';
import 'package:prism_live_app/screens/settings_screen.dart';
import 'package:prism_live_app/state/multiview_controller.dart';
import 'package:prism_live_app/theme/prism_theme.dart';
import 'package:prism_live_app/widgets/danmaku_canvas_overlay.dart';

class SwarmTestCoreClient extends StubPrismCoreClient {
  final List<DanmakuItem> injectedDanmaku = [];
  final List<String> startedRecords = [];
  final List<String> stoppedRecords = [];
  final List<({String sessionId, String upstreamUrl})> hotSwitchedRoutes = [];
  final List<List<String>> epgBatchRequests = [];
  final Map<String, IptvFetchResultDto> iptvResponses = {};
  final Map<String, RoomSummary> searchByKeyword = {};
  String? simulatedRecordingError;
  bool simulatedRecordingActive = false;

  @override
  Future<int> connectLiveDanmaku(
    String platformId,
    String roomId, {
    int chatCap = 512,
    int priorityCap = 128,
    int dedupWindow = 256,
  }) async {
    return 9101;
  }

  @override
  List<DanmakuItem> drainDanmakuFrame(int sessionId, {int maxBatch = 18}) {
    if (injectedDanmaku.isEmpty) return const [];
    final take = injectedDanmaku.length < maxBatch
        ? injectedDanmaku.length
        : maxBatch;
    final batch = injectedDanmaku.sublist(0, take);
    injectedDanmaku.removeRange(0, take);
    return batch;
  }

  @override
  Future<bool> startZeroCopyRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
    int maxSliceDurationSecs = 0,
    int maxSliceBytes = 0,
  }) async {
    startedRecords.add(sessionId);
    simulatedRecordingActive = true;
    return super.startZeroCopyRecord(
      sessionId: sessionId,
      outputDir: outputDir,
      filePrefix: filePrefix,
      maxSliceDurationSecs: maxSliceDurationSecs,
      maxSliceBytes: maxSliceBytes,
    );
  }

  @override
  Future<bool> stopZeroCopyRecord(String sessionId) async {
    stoppedRecords.add(sessionId);
    simulatedRecordingActive = false;
    return super.stopZeroCopyRecord(sessionId);
  }

  @override
  Future<RelayStatsDto?> getRelayStats(String sessionId) async {
    final base = await super.getRelayStats(sessionId);
    return RelayStatsDto(
      bytesTransferred: base?.bytesTransferred ?? 4096,
      activeLineId: base?.activeLineId ?? 'primary',
      failoverCount: base?.failoverCount ?? 0,
      recordingActive: simulatedRecordingActive,
      lastError: null,
      recordingError: simulatedRecordingError,
    );
  }

  @override
  Future<bool> switchRelayRoute({
    required String sessionId,
    required String upstreamUrl,
    List<String> backupUrls = const [],
    Map<String, String> headers = const {},
    int? expiresAtMs,
  }) async {
    hotSwitchedRoutes.add((sessionId: sessionId, upstreamUrl: upstreamUrl));
    return super.switchRelayRoute(
      sessionId: sessionId,
      upstreamUrl: upstreamUrl,
      backupUrls: backupUrls,
      headers: headers,
      expiresAtMs: expiresAtMs,
    );
  }

  @override
  Future<IptvFetchResultDto> fetchIptvM3u(
    String url, {
    String? etag,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    String? requestId,
  }) async {
    return iptvResponses[url] ??
        const IptvFetchResultDto(notModified: false, channels: []);
  }

  @override
  Future<List<EpgNowNextEntryDto>> fetchIptvEpg(
    String url,
    List<String> channelIds,
    int nowKey, {
    String? requestId,
  }) async {
    epgBatchRequests.add(List<String>.from(channelIds));
    return [
      for (final cid in channelIds)
        EpgNowNextEntryDto(
          channelId: cid,
          now: EpgProgrammeDto(
            channelId: cid,
            title: '正在播出:$cid',
            startKey: 20261225000000,
            stopKey: 20261225235959,
          ),
        ),
    ];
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
    final hit = searchByKeyword[keyword.trim()];
    if (hit != null) {
      return LiveRoomPageDto(rooms: [hit], hasMore: false);
    }
    return const LiveRoomPageDto(rooms: [], hasMore: false);
  }
}

class SpyVideoEngine extends StubPrismVideoEngine {
  final List<String> openedUrls = [];
  bool lastPlaying = true;
  bool lastMuted = false;

  @override
  Future<void> open(String loopbackStreamUrl) async {
    openedUrls.add(loopbackStreamUrl);
  }

  @override
  Future<void> setPlaying(bool playing) async {
    lastPlaying = playing;
  }

  @override
  Future<void> setMuted(bool muted) async {
    lastMuted = muted;
  }
}

ThemeData _obsidianTheme() => PrismTheme.build(PrismAesthetic.obsidianCinema);

const _sampleRoomA = LiveCardItem(
  platformId: 'bilibili',
  roomId: '21452505',
  platformLabel: 'BILIBILI',
  title: '总决赛主舞台',
  creatorName: '赛事官方',
  isLive: true,
  domain: ContentDomainKind.gamingEsports,
  aspect: AspectProfile.landscape16x9,
  isFollowed: true,
);

const _sampleRoomB = LiveCardItem(
  platformId: 'douyu',
  roomId: '9999',
  platformLabel: 'DOUYU',
  title: '二路解说视角',
  creatorName: '老兵解说',
  isLive: true,
  domain: ContentDomainKind.gamingEsports,
  aspect: AspectProfile.landscape16x9,
  isFollowed: true,
);

void main() {
  test(
    'PrismUiPreferences roundtrips DanmakuPreferences, favoriteIptvUrls, and MultiViewPresets losslessly',
    () async {
      final tmpDir = Directory.systemTemp.createTempSync('prism_prefs_v6_');
      try {
        const prefs = PrismUiPreferences(
          aesthetic: PrismAesthetic.monetExpressive,
          proxyPreset: 'transparent',
          customProxyUrl: 'http://127.0.0.1:7890',
          isTvMode: true,
          preferHardwareDecode: false,
          defaultBufferProfile: 'lowLatency',
          favoriteIptvUrls: ['https://iptv.example.com/cctv5.m3u8'],
          danmaku: DanmakuPreferences(
            fontSize: 20.0,
            opacity: 0.65,
            areaFraction: 0.75,
            scrollDurationSeconds: 9.0,
            blockedKeywords: ['剧透', '广告'],
            showSuperChatBar: true,
          ),
          multiViewPresets: [
            MultiViewPreset(
              name: '决赛双机位',
              slots: [
                MultiViewSlotPreset(
                  platformId: 'bilibili',
                  roomId: '21452505',
                  title: '主舞台',
                  creatorName: '官方台',
                ),
              ],
            ),
          ],
        );

        await prefs.save(tmpDir.path);
        final loaded = await PrismUiPreferences.load(tmpDir.path);
        expect(loaded.aesthetic, PrismAesthetic.monetExpressive);
        expect(loaded.isTvMode, isTrue);
        expect(loaded.preferHardwareDecode, isFalse);
        expect(loaded.defaultBufferProfile, 'lowLatency');
        expect(loaded.favoriteIptvUrls, [
          'https://iptv.example.com/cctv5.m3u8',
        ]);
        expect(loaded.danmaku.fontSize, 20.0);
        expect(loaded.danmaku.opacity, 0.65);
        expect(loaded.danmaku.areaFraction, 0.75);
        expect(loaded.danmaku.matchesBlockedKeyword('小心剧透警告'), isTrue);
        expect(loaded.danmaku.matchesBlockedKeyword('正常互动弹幕'), isFalse);
        expect(loaded.multiViewPresets.length, 1);
        expect(loaded.multiViewPresets.first.name, '决赛双机位');
      } finally {
        tmpDir.deleteSync(recursive: true);
      }
    },
  );

  testWidgets(
    'Fullscreen cinema stage renders complete HUD controls and responds to Space/M/D/Escape keyboard shortcuts',
    (tester) async {
      final client = SwarmTestCoreClient();
      final engine = SpyVideoEngine();

      await tester.pumpWidget(
        MaterialApp(
          theme: _obsidianTheme(),
          home: PlayerScreen(
            item: _sampleRoomA,
            queue: const [_sampleRoomA, _sampleRoomB],
            client: client,
            videoEngine: engine,
            enablePreviewSeed: false,
            animateArtwork: false,
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 120));

      // Press F immediately (autofocused!) to enter fullscreen cinema mode
      await tester.sendKeyEvent(LogicalKeyboardKey.keyF);
      await tester.pump(const Duration(milliseconds: 120));

      // Verify full fullscreen HUD controls exist (previously missing!)
      expect(find.byIcon(Icons.fullscreen_exit_rounded), findsOneWidget);
      expect(find.text('弹幕调优'), findsOneWidget);
      expect(find.text('画质/线路'), findsOneWidget);
      expect(find.text('直录'), findsOneWidget);
      expect(find.text('上一台'), findsOneWidget);
      expect(find.text('下一台'), findsOneWidget);

      // Space toggles play/pause on engine
      expect(engine.lastPlaying, isTrue);
      await tester.sendKeyEvent(LogicalKeyboardKey.space);
      await tester.pump(const Duration(milliseconds: 50));
      expect(engine.lastPlaying, isFalse);

      // M toggles mute on engine
      expect(engine.lastMuted, isFalse);
      await tester.sendKeyEvent(LogicalKeyboardKey.keyM);
      await tester.pump(const Duration(milliseconds: 50));
      expect(engine.lastMuted, isTrue);

      // Escape exits fullscreen back to normal cinema view
      await tester.sendKeyEvent(LogicalKeyboardKey.escape);
      await tester.pump(const Duration(milliseconds: 120));
      expect(find.byIcon(Icons.fullscreen_exit_rounded), findsNothing);
    },
  );

  testWidgets(
    'Danmaku tuning sheet blocks keywords and pins priority SuperChat capsule without full-page rebuild',
    (tester) async {
      final client = SwarmTestCoreClient();
      final engine = SpyVideoEngine();
      PrismUiPreferences currentPrefs = const PrismUiPreferences(
        danmaku: DanmakuPreferences(blockedKeywords: ['刷屏违禁词']),
      );

      await tester.pumpWidget(
        StatefulBuilder(
          builder: (ctx, setHost) => MaterialApp(
            theme: _obsidianTheme(),
            home: PlayerScreen(
              item: _sampleRoomA,
              client: client,
              videoEngine: engine,
              enablePreviewSeed: false,
              uiPreferences: currentPrefs,
              onUiPreferencesChanged: (next) =>
                  setHost(() => currentPrefs = next),
              animateArtwork: false,
            ),
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 150));

      // Inject 1 blocked chat, 1 clean chat, and 1 priority SuperChat
      client.injectedDanmaku.addAll(const [
        DanmakuItem(id: 1, sender: '黑粉', text: '包含刷屏违禁词的内容'),
        DanmakuItem(id: 2, sender: '老观众', text: '这波导播切镜真丝滑'),
        DanmakuItem(
          id: 3,
          sender: '舰长A',
          text: '恭喜夺冠醒目留言',
          kind: 'superchat',
          isPriority: true,
        ),
      ]);

      // Advance frames so DanmakuCanvasOverlay drains batch
      await tester.pump(const Duration(milliseconds: 80));
      await tester.pump(const Duration(milliseconds: 80));

      // Pinned SuperChat capsule renders directly over the video stage
      expect(find.textContaining('★ 舰长A: 恭喜夺冠醒目留言'), findsOneWidget);

      // Scroll editorial chat ListView into view to verify clean chat RichText rendered & blocked keyword dropped
      await tester.drag(find.byType(ListView).first, const Offset(0, -260));
      await tester.pump(const Duration(milliseconds: 80));
      expect(find.textContaining('刷屏违禁词', findRichText: true), findsNothing);
      expect(
        find.textContaining('这波导播切镜真丝滑', findRichText: true),
        findsWidgets,
      );

      // Open danmaku tuning sheet and add a new keyword
      await tester.tap(find.text('弹幕调优').first);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 450));
      expect(find.text('弹幕渲染与关键词屏蔽'), findsOneWidget);
      await tester.ensureVisible(find.text('屏蔽'));
      await tester.pump(const Duration(milliseconds: 60));
      await tester.enterText(find.byType(TextField).last, '剧透狗');
      await tester.tap(find.text('屏蔽'));
      await tester.pump(const Duration(milliseconds: 120));
      expect(currentPrefs.danmaku.blockedKeywords, contains('剧透狗'));
    },
  );

  testWidgets(
    'Room switch and PlayerScreen dispose automatically stop active zero-copy StreamTee recording',
    (tester) async {
      final client = SwarmTestCoreClient();
      final engine = SpyVideoEngine();
      final tmpRec = Directory.systemTemp.createTempSync('prism_rec_stop_');

      try {
        await tester.pumpWidget(
          MaterialApp(
            theme: _obsidianTheme(),
            home: PlayerScreen(
              item: _sampleRoomA,
              queue: const [_sampleRoomA, _sampleRoomB],
              client: client,
              appFilesDir: tmpRec.path,
              videoEngine: engine,
              enablePreviewSeed: false,
              autoStartRecording: true,
              animateArtwork: false,
            ),
          ),
        );
        await tester.pump(const Duration(milliseconds: 250));
        expect(client.startedRecords, isNotEmpty);

        // Step to next channel via ArrowDown -> must stop active recording on room A!
        await tester.sendKeyEvent(LogicalKeyboardKey.arrowDown);
        await tester.pump(const Duration(milliseconds: 250));
        expect(client.stoppedRecords, isNotEmpty);

        // Start recording on room B via 'R' shortcut, then unmount PlayerScreen -> must stop on dispose!
        final stoppedBeforeDispose = client.stoppedRecords.length;
        await tester.sendKeyEvent(LogicalKeyboardKey.keyR);
        await tester.pump(const Duration(milliseconds: 200));
        await tester.pumpWidget(const MaterialApp(home: SizedBox.shrink()));
        await tester.pump(const Duration(milliseconds: 100));
        expect(client.stoppedRecords.length, greaterThan(stoppedBeforeDispose));
      } finally {
        tmpRec.deleteSync(recursive: true);
      }
    },
  );

  testWidgets(
    'Relay recording I/O error watchdog automatically stops fake recording timer and notifies user',
    (tester) async {
      final client = SwarmTestCoreClient();
      final engine = SpyVideoEngine();
      final tmpRec = Directory.systemTemp.createTempSync('prism_rec_err_');
      final notices = <String>[];

      try {
        await tester.pumpWidget(
          MaterialApp(
            theme: _obsidianTheme(),
            home: PlayerScreen(
              item: _sampleRoomA,
              client: client,
              appFilesDir: tmpRec.path,
              videoEngine: engine,
              enablePreviewSeed: false,
              autoStartRecording: true,
              onNotify: notices.add,
              animateArtwork: false,
            ),
          ),
        );
        await tester.pump(const Duration(milliseconds: 250));
        expect(client.startedRecords.length, 1);

        // Simulate disk-full I/O abort surfaced in RelayStatsDto
        client.simulatedRecordingActive = false;
        client.simulatedRecordingError = 'No space left on device';

        // Advance past the 2s _statsTimer poll
        await tester.pump(const Duration(seconds: 3));
        expect(
          notices.any((n) => n.contains('录制写入中断') && n.contains('No space')),
          isTrue,
        );
      } finally {
        tmpRec.deleteSync(recursive: true);
      }
    },
  );

  testWidgets(
    'ChannelsScreen auto-binds M3U x-tvg-url EPG, batches >500 channel EPG queries without 400 truncation, and toggles ★ 收藏',
    (tester) async {
      final client = SwarmTestCoreClient();
      const m3uUrl = 'https://iptv.example.com/mega.m3u';
      await client.upsertIptvSubscription(
        const IptvSubscriptionDto(
          id: 'sub_mega',
          name: '宽带大包',
          m3uUrl: m3uUrl,
          epgUrl: '',
          updatedAtMs: 1700000000000,
        ),
      );
      client.iptvResponses[m3uUrl] = IptvFetchResultDto(
        notModified: false,
        epgUrls: const ['https://iptv.example.com/auto_guide.xml.gz'],
        channels: [
          for (var i = 1; i <= 540; i++)
            IptvChannelDto(
              id: 'ch_$i',
              name: '频道 $i',
              group: '央视',
              streamUrl: 'https://iptv.example.com/live_$i.m3u8',
              tvgId: 'tvg_$i',
            ),
        ],
      );

      final favUrls = <String>[];
      await tester.pumpWidget(
        StatefulBuilder(
          builder: (ctx, setHost) => MaterialApp(
            theme: _obsidianTheme(),
            home: ChannelsScreen(
              client: client,
              policy: const ContentFilterPolicy(),
              isTvMode: false,
              favoriteUrls: favUrls,
              onToggleFavoriteUrl: (u) => setHost(() {
                if (!favUrls.remove(u)) favUrls.add(u);
              }),
              onOpenChannel: (_) {},
              onOpenSettings: () {},
            ),
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 300));
      await tester.pump(const Duration(milliseconds: 300));

      // 1. Auto-discovered EPG URL persisted into subscription
      final subs = await client.listIptvSubscriptions();
      expect(subs.first.epgUrl, 'https://iptv.example.com/auto_guide.xml.gz');

      // 2. All 540 channels (540 * 3 = 1,620 candidate XMLTV keys) queried in 500-key batches without 400 truncation!
      final allQueriedIds = client.epgBatchRequests.expand((b) => b).toSet();
      expect(allQueriedIds.contains('tvg_540'), isTrue);
      expect(allQueriedIds.length, 1620);
      expect(client.epgBatchRequests.length, 4);

      // 3. Star favorite button adds ★ 收藏 group
      await tester.tap(find.byIcon(Icons.star_border_rounded).first);
      await tester.pump(const Duration(milliseconds: 100));
      expect(favUrls, contains('https://iptv.example.com/live_1.m3u8'));
      expect(find.text('★ 收藏'), findsOneWidget);
    },
  );

  testWidgets(
    'MultiViewDirectorBody searches rooms by keyword and saves/loads presets',
    (tester) async {
      final client = SwarmTestCoreClient();
      client.searchByKeyword['Faker'] = const RoomSummary(
        platformId: 'chzzk',
        roomId: 't1_faker',
        title: 'T1 第一视角',
        creatorName: 'Faker',
        isLive: true,
        metadata: {'viewer_count': '88000'},
      );
      final mvController = MultiViewController(
        initialSlots: const [_sampleRoomA],
      );
      PrismUiPreferences prefs = const PrismUiPreferences();

      await tester.pumpWidget(
        StatefulBuilder(
          builder: (ctx, setHost) => MaterialApp(
            theme: _obsidianTheme(),
            home: Scaffold(
              body: MultiViewDirectorBody(
                controller: mvController,
                client: client,
                isSuspended: true,
                uiPreferences: prefs,
                onUiPreferencesChanged: (next) => setHost(() => prefs = next),
                animateArtwork: false,
              ),
            ),
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 100));

      // Search room by keyword via "+ 机位" -> "直达/搜台"
      await tester.tap(find.text('机位'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), 'Faker');
      await tester.tap(find.text('直达/搜台'));
      await tester.pumpAndSettle();
      expect(find.text('T1 第一视角'), findsOneWidget);
      await tester.tap(find.text('T1 第一视角'));
      await tester.pumpAndSettle();
      expect(mvController.slots.length, 2);

      // Save current 2-slot setup as a preset
      await tester.tap(find.text('预设'));
      await tester.pumpAndSettle();
      await tester.enterText(find.byType(TextField), '中韩双视角');
      await tester.tap(find.text('保存当前'));
      await tester.pumpAndSettle();
      expect(prefs.multiViewPresets.length, 1);
      expect(prefs.multiViewPresets.first.name, '中韩双视角');
      expect(prefs.multiViewPresets.first.slots.length, 2);

      mvController.dispose();
    },
  );

  testWidgets(
    'SettingsScreen keeps TV Safe Lock visible even when allowNsfw is false',
    (tester) async {
      final client = SwarmTestCoreClient();
      bool tvMode = true;

      await tester.pumpWidget(
        StatefulBuilder(
          builder: (ctx, setHost) => MaterialApp(
            theme: _obsidianTheme(),
            home: Scaffold(
              body: SettingsScreen(
                client: client,
                policy: const ContentFilterPolicy(allowNsfw: false),
                isTvMode: tvMode,
                themeMode: ThemeMode.dark,
                onThemeModeChanged: (_) {},
                onPolicyChanged: (_) {},
                onTvModePreviewChanged: (v) => setHost(() => tvMode = v),
              ),
            ),
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 150));

      final tvSwitchFinder = find.widgetWithText(
        SwitchListTile,
        '客厅大屏与电视安全锁 (TV 模式)',
      );
      await tester.scrollUntilVisible(
        tvSwitchFinder,
        250,
        scrollable: find.byType(Scrollable).first,
      );
      await tester.ensureVisible(tvSwitchFinder);
      await tester.pump(const Duration(milliseconds: 100));
      expect(tvSwitchFinder, findsOneWidget);
      await tester.tap(tvSwitchFinder);
      await tester.pump(const Duration(milliseconds: 100));
      expect(tvMode, isFalse);
    },
  );

  testWidgets(
    'PrismShell responds to top-level 1/2/3 keyboard tab shortcuts and renders quick cold-start actions',
    (tester) async {
      final client = SwarmTestCoreClient();

      await tester.pumpWidget(
        MaterialApp(
          theme: _obsidianTheme(),
          home: PrismShell(
            client: client,
            themeMode: ThemeMode.dark,
            onThemeModeChanged: (_) {},
            enablePreviewSeed: false,
            animateArtwork: false,
          ),
        ),
      );
      await tester.pump(const Duration(milliseconds: 250));

      // Verify quick actions on cold-start empty state
      expect(find.text('前往漫游探索'), findsOneWidget);
      expect(find.text('搜索 / 粘贴链接'), findsOneWidget);
      expect(find.text('剪贴板直达'), findsOneWidget);
      expect(find.text('电视 M3U'), findsOneWidget);
      expect(find.text('恢复备份'), findsOneWidget);

      // Press '3' to jump to Vault/Settings tab, then '1' back to Home
      await tester.sendKeyEvent(LogicalKeyboardKey.digit3);
      await tester.pump(const Duration(milliseconds: 150));
      await tester.sendKeyEvent(LogicalKeyboardKey.digit1);
      await tester.pump(const Duration(milliseconds: 150));
      expect(find.text('前往漫游探索'), findsOneWidget);
    },
  );
}
