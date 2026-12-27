import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_live_app/bridge/prism_core_client.dart';
import 'package:prism_live_app/models/prism_models.dart';
import 'package:prism_live_app/models/prism_preferences.dart';
import 'package:prism_live_app/screens/player_screen.dart';
import 'package:prism_live_app/screens/settings_screen.dart';
import 'package:prism_live_app/services/live_translation_service.dart';
import 'package:prism_live_app/theme/prism_theme.dart';
import 'package:prism_live_app/widgets/danmaku_canvas_overlay.dart';

class _FakeOfflineBackend implements OfflineTranslateBackend {
  _FakeOfflineBackend({this.delayMs = 0});

  final int delayMs;
  final List<String> translatedCalls = [];
  int activeCalls = 0;
  int maxObservedConcurrency = 0;

  @override
  Future<bool> deleteModel(String lang) async => true;

  @override
  Future<bool> downloadModel(String lang, {bool requireWifi = false}) async =>
      true;

  @override
  Future<bool> isSupported() async => true;

  @override
  Future<List<String>> listInstalled() async => const ['en'];

  @override
  Future<({int latencyMs, String translated})> translate(
    String text, {
    required String from,
    required String to,
    bool autoDownload = false,
  }) async {
    activeCalls++;
    if (activeCalls > maxObservedConcurrency) {
      maxObservedConcurrency = activeCalls;
    }
    try {
      if (delayMs > 0) {
        await Future<void>.delayed(Duration(milliseconds: delayMs));
      }
      translatedCalls.add('$from->$to:$text');
      return (translated: '译:$text', latencyMs: 18);
    } finally {
      activeCalls--;
    }
  }

  @override
  Future<bool> warmUp(String from, String to) async => true;
}

class _FakeP0Client extends StubPrismCoreClient {
  _FakeP0Client({this.queuedDanmaku = const []});

  final List<DanmakuItem> queuedDanmaku;
  bool _drained = false;

  @override
  Future<List<LocalProxyCandidateDto>> probeLocalProxies() async => const [
    LocalProxyCandidateDto(
      name: 'Clash Verge',
      scheme: 'http',
      host: '127.0.0.1',
      port: 7897,
      proxyUrl: 'http://127.0.0.1:7897',
      rttMs: 2,
    ),
  ];

  @override
  Future<List<ProxySubscriptionNodeDto>> parseProxySubscription(
    String raw,
  ) async => const [
    ProxySubscriptionNodeDto(
      name: 'JP-Edge-01',
      protocol: 'vless',
      host: 'jp.example.com',
      port: 443,
      rawUri: 'vless://uuid@jp.example.com:443#JP-Edge-01',
    ),
  ];

  @override
  Future<List<ProxySubscriptionNodeDto>> probeProxyNodes(
    List<ProxySubscriptionNodeDto> nodes, {
    int timeoutMs = 1800,
  }) async => [
    for (final n in nodes)
      ProxySubscriptionNodeDto(
        name: n.name,
        protocol: n.protocol,
        host: n.host,
        port: n.port,
        rawUri: n.rawUri,
        rttMs: 88,
      ),
  ];

  @override
  Future<int> connectLiveDanmaku(
    String platformId,
    String roomId, {
    int chatCap = 512,
    int priorityCap = 128,
    int dedupWindow = 256,
  }) async => 77;

  @override
  List<DanmakuItem> drainDanmakuFrame(int sessionId, {int maxBatch = 40}) {
    if (_drained || sessionId != 77) return const [];
    _drained = true;
    return queuedDanmaku;
  }
}

void main() {
  test(
    'LiveTranslationService handles slang 0ms, LRU cache, skip rules, offline backend, and strips API key on export',
    () async {
      final backend = _FakeOfflineBackend();
      final service = LiveTranslationService(offlineBackend: backend);
      const prefs = TranslationPreferences(
        enabled: true,
        engine: 'auto',
        targetLang: 'zh',
        cloudApiKey: 'sk-secret-do-not-export',
      );

      // Export strips cloudApiKey strictly
      expect(prefs.toPortableJson().containsKey('cloudApiKey'), isFalse);
      const uiPrefs = PrismUiPreferences(translation: prefs);
      final portable = uiPrefs.toPortableBackupJson();
      final exportedTr = portable['translation']! as Map<String, Object?>;
      expect(exportedTr.containsKey('cloudApiKey'), isFalse);
      expect(uiPrefs.toJson()['translation'], isA<Map<String, Object?>>());
      expect(
        (uiPrefs.toJson()['translation']! as Map)['cloudApiKey'],
        'sk-secret-do-not-export',
      );

      // Skip rules
      expect(
        LiveTranslationService.shouldSkipTranslation('!help', 'zh'),
        isTrue,
      );
      expect(
        LiveTranslationService.shouldSkipTranslation(
          'https://example.com',
          'zh',
        ),
        isTrue,
      );
      expect(
        LiveTranslationService.shouldSkipTranslation('今天打得真不错', 'zh'),
        isTrue,
      );
      expect(
        LiveTranslationService.shouldSkipTranslation('8888', 'zh'),
        isFalse,
      );

      // Slang fast-path (0ms, bypasses backend, strips edge punctuation)
      expect(service.translateSyncIfCached('PogChamp', prefs), '太神了');
      expect(service.translateSyncIfCached('PogChamp!!!', prefs), '太神了');
      expect(service.translateSyncIfCached('GG!', prefs), '打得好');
      final slangRes = await service.translate('PogChamp!', prefs: prefs);
      expect(slangRes?.translated, '太神了');
      expect(slangRes?.latencyMs, 0);
      expect(backend.translatedCalls, isEmpty);

      // Disk JSON strips cloudApiKey while retaining lastSubscriptionUrl
      const diskPrefs = PrismUiPreferences(
        lastSubscriptionUrl: 'https://sub.example.com/list',
        translation: prefs,
      );
      final diskMap = diskPrefs.toDiskJson(stripSecrets: true);
      expect(diskMap['lastSubscriptionUrl'], 'https://sub.example.com/list');
      expect(
        (diskMap['translation']! as Map<String, Object?>).containsKey(
          'cloudApiKey',
        ),
        isFalse,
      );

      // Offline backend + LRU cache hit
      final first = await service.translate(
        'nice clutch bro',
        prefs: prefs,
        platformId: 'twitch',
      );
      expect(first?.translated, '译:nice clutch bro');
      expect(first?.latencyMs, 18);
      expect(backend.translatedCalls.length, 1);

      final second = await service.translate(
        'nice clutch bro',
        prefs: prefs,
        platformId: 'twitch',
      );
      expect(second?.fromCache, isTrue);
      expect(second?.latencyMs, 0);
      expect(backend.translatedCalls.length, 1);

      service.dispose();
    },
  );

  testWidgets(
    'SettingsScreen translation sheet runs test bench & flips bilingual order; proxy sheet probes local & parses subscription',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(1080, 2400));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final fakeClient = _FakeP0Client();
      final backend = _FakeOfflineBackend();
      final service = LiveTranslationService(offlineBackend: backend);
      addTearDown(service.dispose);

      PrismUiPreferences currentPrefs = const PrismUiPreferences(
        translation: TranslationPreferences(enabled: true, targetOnTop: true),
      );
      String? appliedRoutingMode;

      await tester.pumpWidget(
        MaterialApp(
          theme: PrismTheme.build(PrismAesthetic.obsidianCinema),
          home: StatefulBuilder(
            builder: (context, setState) => Scaffold(
              body: SettingsScreen(
                policy: const ContentFilterPolicy(),
                isTvMode: false,
                themeMode: ThemeMode.dark,
                onThemeModeChanged: (_) {},
                onPolicyChanged: (_) {},
                onTvModePreviewChanged: (_) {},
                client: fakeClient,
                translationService: service,
                uiPreferences: currentPrefs,
                onUiPreferencesChanged: (next) =>
                    setState(() => currentPrefs = next),
                onProxyPresetChanged: (preset, proxyUrl, {routingMode}) {
                  appliedRoutingMode = routingMode;
                },
              ),
            ),
          ),
        ),
      );
      await tester.pumpAndSettle();

      // Open Translation Settings sheet
      await tester.ensureVisible(find.text('实时字幕与弹幕翻译'));
      await tester.tap(find.text('实时字幕与弹幕翻译'));
      await tester.pumpAndSettle();

      // Flip targetOnTop toggle
      expect(find.text('译文在上'), findsOneWidget);
      await tester.tap(find.text('译文在上'));
      await tester.pumpAndSettle();
      expect(currentPrefs.translation.targetOnTop, isFalse);
      expect(find.text('原文在上'), findsOneWidget);

      // Run test bench
      await tester.ensureVisible(find.text('立即试译'));
      await tester.tap(find.text('立即试译'));
      await tester.pumpAndSettle();
      expect(find.textContaining('译:PogChamp nice clutch!'), findsOneWidget);

      // Close translation sheet
      Navigator.of(tester.element(find.text('真机试译台'))).pop();
      await tester.pumpAndSettle();

      // Open Network Proxy sheet
      await tester.ensureVisible(find.textContaining('网络防护'));
      await tester.tap(find.textContaining('网络防护'));
      await tester.pumpAndSettle();

      // Parse subscription & probe node latency
      await tester.ensureVisible(find.byType(TextField).last);
      await tester.enterText(
        find.byType(TextField).last,
        'vless://uuid@jp.example.com:443#JP-Edge-01',
      );
      await tester.ensureVisible(find.text('解析订阅'));
      await tester.tap(find.text('解析订阅'));
      await tester.pumpAndSettle();
      expect(find.text('VLESS · JP-Edge-01'), findsOneWidget);

      await tester.ensureVisible(find.text('一键测速'));
      await tester.tap(find.text('一键测速'));
      await tester.pumpAndSettle();
      expect(find.text('88 ms'), findsOneWidget);

      // Local proxy probe chip applies routing mode cleanly
      await tester.ensureVisible(find.text('一键探测本机代理'));
      await tester.tap(find.text('一键探测本机代理'));
      await tester.pumpAndSettle();
      await tester.ensureVisible(find.text('Clash Verge · 2 ms'));
      expect(find.text('Clash Verge · 2 ms'), findsOneWidget);
      await tester.tap(find.text('Clash Verge · 2 ms'));
      await tester.pumpAndSettle();
      expect(appliedRoutingMode, 'smart_split');
      expect(currentPrefs.customProxyUrl, 'http://127.0.0.1:7897');
    },
  );

  testWidgets(
    'PlayerScreen renders overseas proxy pill and bilingual chat & SuperChat respecting targetOnTop',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(430, 932));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final fakeClient = _FakeP0Client(
        queuedDanmaku: const [
          DanmakuItem(
            id: 1,
            sender: 'Alice',
            text: 'amazing clutch',
            kind: 'chat',
          ),
          DanmakuItem(
            id: 2,
            sender: 'Bob',
            text: 'PogChamp',
            kind: 'superchat',
            isPriority: true,
          ),
        ],
      );
      final backend = _FakeOfflineBackend();
      final service = LiveTranslationService(offlineBackend: backend);
      addTearDown(service.dispose);

      PrismUiPreferences prefs = const PrismUiPreferences(
        proxyPreset: 'system',
        proxyRoutingMode: 'smart_split',
        customProxyUrl: 'http://127.0.0.1:7897',
        translation: TranslationPreferences(
          enabled: true,
          displayMode: 'bilingual',
          targetOnTop: true,
        ),
      );

      const item = LiveCardItem(
        platformId: 'twitch',
        roomId: 'shroud',
        title: 'Ranked Finals',
        creatorName: 'Shroud',
        domain: ContentDomainKind.gamingEsports,
        aspect: AspectProfile.landscape16x9,
        specBadge: '1080P60',
        viewerLabel: '12K',
        accentColorValue: 0xFF9146FF,
      );

      await tester.pumpWidget(
        MaterialApp(
          theme: PrismTheme.build(PrismAesthetic.obsidianCinema),
          home: StatefulBuilder(
            builder: (context, setState) => PlayerScreen(
              item: item,
              client: fakeClient,
              translationService: service,
              uiPreferences: prefs,
              onUiPreferencesChanged: (next) => setState(() => prefs = next),
            ),
          ),
        ),
      );

      // Pump frames for danmaku connection + canvas frame drain + async translation
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 100));
      await tester.pump(const Duration(milliseconds: 100));
      await tester.pump(const Duration(milliseconds: 100));

      // P0-A route pill
      expect(find.text('海外代理'), findsOneWidget);

      // P0-C SuperChat slang fast-path + chat offline backend translation
      expect(find.text('★ Bob: 太神了'), findsOneWidget);
      // Appears in both pinned SuperChat capsule and live chat feed
      expect(find.text('PogChamp'), findsNWidgets(2));
      expect(find.text('amazing clutch'), findsOneWidget);
      expect(
        find.textContaining('译:amazing clutch', findRichText: true),
        findsOneWidget,
      );

      // Long-press quick toggle pill flips targetOnTop
      await tester.longPress(find.text('译 · 18ms'));
      await tester.pump(const Duration(milliseconds: 100));
      expect(prefs.translation.targetOnTop, isFalse);
      expect(find.text('★ Bob: PogChamp'), findsOneWidget);
    },
  );

  test(
    'LiveTranslationService coalesces duplicate burst messages and enforces concurrency cap',
    () async {
      final backend = _FakeOfflineBackend(delayMs: 30);
      final service = LiveTranslationService(
        offlineBackend: backend,
        maxConcurrent: 4,
      );
      const prefs = TranslationPreferences(
        enabled: true,
        engine: 'auto',
        targetLang: 'zh',
      );

      // 10 identical concurrent calls coalesce into 1 backend request
      final burst = await Future.wait([
        for (var i = 0; i < 10; i++)
          service.translate(
            'same burst message',
            prefs: prefs,
            platformId: 'twitch',
          ),
      ]);
      expect(
        burst.every((r) => r?.translated == '译:same burst message'),
        isTrue,
      );
      expect(backend.translatedCalls.length, 1);

      // 10 distinct concurrent calls stay bounded at <= 4 in-flight
      backend.maxObservedConcurrency = 0;
      await Future.wait([
        for (var i = 0; i < 10; i++)
          service.translate(
            'distinct line number $i',
            prefs: prefs,
            platformId: 'twitch',
          ),
      ]);
      expect(backend.maxObservedConcurrency, lessThanOrEqualTo(4));
      service.dispose();
    },
  );

  testWidgets(
    'PlayerScreen vertical stage renders proxy route pill and translate toggle',
    (tester) async {
      await tester.binding.setSurfaceSize(const Size(430, 932));
      addTearDown(() => tester.binding.setSurfaceSize(null));

      final fakeClient = _FakeP0Client();
      final backend = _FakeOfflineBackend();
      final service = LiveTranslationService(offlineBackend: backend);
      addTearDown(service.dispose);

      PrismUiPreferences prefs = const PrismUiPreferences(
        proxyPreset: 'system',
        proxyRoutingMode: 'smart_split',
        customProxyUrl: 'http://127.0.0.1:7897',
        translation: TranslationPreferences(enabled: false),
      );
      const item = LiveCardItem(
        platformId: 'twitch',
        roomId: 'v_room',
        title: 'Vertical Stage Stream',
        creatorName: 'VStreamer',
        domain: ContentDomainKind.gamingEsports,
        aspect: AspectProfile.portrait9x16,
        specBadge: '1080P60',
        viewerLabel: '8K',
      );

      await tester.pumpWidget(
        MaterialApp(
          theme: PrismTheme.build(PrismAesthetic.obsidianCinema),
          home: StatefulBuilder(
            builder: (context, setState) => PlayerScreen(
              item: item,
              initialMode: StageLayoutMode.vertical,
              client: fakeClient,
              translationService: service,
              uiPreferences: prefs,
              onUiPreferencesChanged: (next) => setState(() => prefs = next),
            ),
          ),
        ),
      );
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 100));

      expect(find.text('海外代理'), findsOneWidget);
      expect(find.byIcon(Icons.translate_rounded), findsOneWidget);
      await tester.tap(find.byIcon(Icons.translate_rounded));
      await tester.pump(const Duration(milliseconds: 100));
      expect(prefs.translation.enabled, isTrue);
    },
  );
}
