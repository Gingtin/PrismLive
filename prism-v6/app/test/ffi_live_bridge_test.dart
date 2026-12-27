import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:prism_live_app/bridge/ffi_prism_core_client.dart';
import 'package:prism_live_app/bridge/prism_core_client.dart';
import 'package:prism_live_app/models/prism_models.dart';

void main() {
  final sep = Platform.pathSeparator;
  final libName = Platform.isWindows
      ? 'prism_ffi.dll'
      : (Platform.isMacOS ? 'libprism_ffi.dylib' : 'libprism_ffi.so');
  final dllCandidates = [
    Platform.environment['PRISM_FFI_LIB'],
    '${Directory.current.path}$sep..${sep}target${sep}release$sep$libName',
    '${Directory.current.path}$sep..${sep}target${sep}debug$sep$libName',
  ].whereType<String>().toList();

  final dllPath = dllCandidates.cast<String?>().firstWhere(
    (p) => p != null && File(p).existsSync(),
    orElse: () => null,
  );

  test(
    'FfiPrismCoreClient executes full end-to-end RPC suite over multi-isolate native pool',
    () async {
      final client = await FfiPrismCoreClient.open(libraryPath: dllPath);
      final tmpDb = File(
        '${Directory.systemTemp.path}${Platform.pathSeparator}prism_dart_ffi_${DateTime.now().microsecondsSinceEpoch}.sqlite',
      );
      try {
        final version = await client.initCore();
        expect(version, isNotEmpty);

        client.configureDatabasePath(tmpDb.path);
        final keyHex = List.filled(64, 'a').join();
        await client.configureAuthVault(tmpDb.path, keyHex);

        // 1. Concurrent multi-isolate dispatch (verifies zero head-of-line race)
        final concurrentResults = await Future.wait([
          client.listPlatforms(),
          client.resolveLiveInput('https://live.bilibili.com/21452505?from=t'),
          client.resolveLiveInput('https://www.douyu.com/9999'),
          client.searchAllPlatforms(''),
          client.listSpaces(),
        ]);
        final platforms = concurrentResults[0] as List<PlatformSummary>;
        expect(platforms.length, 34);
        final resolved =
            concurrentResults[1] as ({String platformId, String roomId})?;
        expect(resolved?.platformId, 'bilibili');
        expect(resolved?.roomId, '21452505');
        final emptySearch = concurrentResults[3] as LiveRoomPageDto;
        expect(emptySearch.rooms, isEmpty);
        expect(emptySearch.hasMore, isFalse);

        // 2. Policy + Spaces + Follows + atomic space-delete orphan cleanup + v2 Backup Bundle
        const policy = ContentFilterPolicy(allowNsfw: true, tvSafeLock: true);
        expect((await client.setContentFilterPolicy(policy)).ok, isTrue);
        final loadedPolicy = await client.getContentFilterPolicy();
        expect(loadedPolicy.allowNsfw, isTrue);
        expect(loadedPolicy.tvSafeLock, isTrue);

        expect(
          (await client.upsertSpace(
            const SpaceCollectionDto(id: 'sp_test', name: '测试空间', icon: 'star'),
          )).ok,
          isTrue,
        );
        expect(
          (await client.upsertFollow(
            FollowSummaryDto(
              platformId: 'bilibili',
              roomId: '21452505',
              creatorName: '民谣拾光',
              title: '夜演',
              coverUrl: '//i0.hdslb.com/bfs/live/cover_test.jpg',
              domain: ContentDomainKind.musicPerformance,
              aspect: AspectProfile.portrait9x16,
              followedAtMs: DateTime.now().millisecondsSinceEpoch,
            ),
          )).ok,
          isTrue,
        );
        final follows = await client.listFollowsSummaryPage(
          limit: 20,
          includePrivate: true,
        );
        final savedFollow = follows.items.firstWhere(
          (f) => f.roomId == '21452505',
        );
        expect(
          savedFollow.coverUrl,
          'https://i0.hdslb.com/bfs/live/cover_test.jpg',
        );
        expect(savedFollow.domain, ContentDomainKind.musicPerformance);
        expect(savedFollow.aspect, AspectProfile.portrait9x16);

        expect(
          (await client.moveFollowsToSpace(const [
            FollowRefDto(platformId: 'bilibili', roomId: '21452505'),
          ], 'sp_test')).ok,
          isTrue,
        );

        // Export & import lossless v6 backup bundle (including clientPreferences)
        final bundleJson = await client.exportBackupBundleJson(
          policy: policy,
          clientPreferences: const {
            'aesthetic': 'obsidianCinema',
            'favoriteIptvUrls': ['https://iptv.example.com/1.m3u8'],
          },
        );
        expect(bundleJson, contains('bundle_version'));
        expect(bundleJson, contains('sp_test'));

        // Deleting sp_test atomically clears customSpaceId on follows
        expect((await client.deleteSpace('sp_test')).ok, isTrue);
        final afterSpaceDel = await client.listFollowsSummaryPage(
          limit: 20,
          includePrivate: true,
        );
        expect(
          afterSpaceDel.items
              .firstWhere((f) => f.roomId == '21452505')
              .customSpaceId,
          isNull,
        );

        final restoredSummary = await client.importBackupBundleJson(
          bundleJson,
          policy: policy,
        );
        expect(restoredSummary.followsImported, greaterThanOrEqualTo(1));
        expect(restoredSummary.spacesImported, greaterThanOrEqualTo(1));
        expect(
          restoredSummary.clientPreferences?['aesthetic'],
          'obsidianCinema',
        );

        final exported = await client.exportFollowsJson(policy: policy);
        expect(exported, contains('21452505'));
        expect((await client.removeFollow('bilibili', '21452505')).ok, isTrue);

        // v5 streaming import emits TaskProgress into EventRing -> client.events()
        final importProgressFuture = client.events().firstWhere(
          (ev) =>
              ev.kind == 'task_progress' &&
              ev.progress?.taskId == 'ffi_v5_import_task' &&
              ev.progress?.done == true,
        );
        final importRep = await client.importV5FollowsChannel(
          jsonEncode([
            {
              'platform': 'huya',
              'room_id': '660000',
              'name': '阿远在路上',
              'title': '雪山慢直播',
            },
          ]),
          taskId: 'ffi_v5_import_task',
        );
        expect(importRep.imported, 1);
        final importDoneEv = await importProgressFuture.timeout(
          const Duration(seconds: 3),
        );
        expect(importDoneEv.progress?.done, isTrue);

        final histAck = await client.recordHistory(
          WatchHistoryEntryDto(
            id: 'hist_ffi_1',
            platformId: 'bilibili',
            roomId: '21452505',
            title: '夜演',
            creatorName: '民谣拾光',
            watchedAtMs: DateTime.now().millisecondsSinceEpoch,
            durationSecs: 42,
          ),
        );
        expect(histAck.ok, isTrue);
        final histPage = await client.listHistoryPage(limit: 10);
        expect(histPage.items.length, 1);
        expect(histPage.items.first.durationSecs, 42);
        expect((await client.deleteHistory('hist_ffi_1')).ok, isTrue);
        expect((await client.clearHistory()).ok, isTrue);

        // 3. IPTV CRUD + M3U header EPG extraction + StrictSsrf rejection
        expect(
          (await client.upsertIptvSubscription(
            IptvSubscriptionDto(
              id: 'iptv_1',
              name: 'Demo',
              m3uUrl: 'https://example.com/list.m3u',
              epgUrl: 'https://example.com/epg.xml.gz',
              updatedAtMs: DateTime.now().millisecondsSinceEpoch,
            ),
          )).ok,
          isTrue,
        );
        final savedSubs = await client.listIptvSubscriptions();
        expect(savedSubs.length, 1);
        expect(savedSubs.first.epgUrl, 'https://example.com/epg.xml.gz');
        expect((await client.deleteIptvSubscription('iptv_1')).ok, isTrue);

        final parsedPlaylist = await client.parseM3uPlaylistFiltered(
          '#EXTM3U x-tvg-url="https://epg1.example.com/a.xml.gz,https://epg2.example.com/b.xml"\n'
          '#EXTINF:-1 tvg-id="c1" group-title="News",CCTV-1\nhttps://example.com/1.m3u8\n',
        );
        expect(parsedPlaylist.channels.length, 1);
        expect(parsedPlaylist.epgUrls, [
          'https://epg1.example.com/a.xml.gz',
          'https://epg2.example.com/b.xml',
        ]);

        final epg = await client.parseXmltvNowNext(
          '<tv><programme start="20260408120000 +0000" stop="20260408130000 +0000" channel="c1"><title>NowShow</title></programme></tv>',
          'c1',
          20260408123000,
        );
        expect(epg.now?.title, 'NowShow');

        await expectLater(
          () => client.fetchIptvM3u('http://127.0.0.1:9/list.m3u'),
          throwsA(isA<AppErrorDto>()),
        );
        await expectLater(
          () => client.fetchIptvEpg('http://127.0.0.1:9/epg.xml.gz', const [
            'c1',
          ], 20260408123000),
          throwsA(isA<AppErrorDto>()),
        );

        // 4. Auth vault roundtrip (no secret leak in metadata)
        final spec = await client.getAuthLoginSpec('chzzk');
        expect(spec?.loginUrl, startsWith('https://nid.naver.com/'));
        await client.setAuthCookie('chzzk', 'NID_AUT=sec123; NID_SES=tok456');
        expect(await client.getAuthStatus('chzzk'), AuthSessionStatus.valid);
        final sessions = await client.listAuthSessions();
        expect(sessions.any((s) => s.platformId == 'chzzk'), isTrue);
        expect(await client.deleteAuthSession('chzzk'), isTrue);

        // 5. Loopback relay registration, hot route switch & fail-closed proxy validation
        final relayUrl = await client.registerRelaySession(
          sessionId: 'dart_ffi_test',
          upstreamUrl: 'https://cdn.example.com/live.flv',
          site: 'bilibili',
          isFlv: true,
          authToken: 'tok-test',
        );
        expect(relayUrl, contains('http://127.0.0.1:'));
        expect(relayUrl, contains('/stream/dart_ffi_test?token=tok-test'));
        expect(
          await client.switchRelayRoute(
            sessionId: 'dart_ffi_test',
            upstreamUrl: 'https://cdn2.example.com/live.flv',
            backupUrls: const ['https://cdn3.example.com/live.flv'],
          ),
          isTrue,
        );
        await expectLater(
          () => client.setNetworkProxy('ftp://bad-proxy-scheme:8888'),
          throwsA(isA<AppErrorDto>()),
        );
        expect(
          (await client.setNetworkProxy(
            'http://127.0.0.1:7890',
            routingMode: 'smart_split',
          )).ok,
          isTrue,
        );
        expect(
          (await client.setNetworkProxy(null, routingMode: 'direct')).ok,
          isTrue,
        );
        // Subscription parsing across Base64 URI, Clash YAML, and sing-box JSON
        final b64Nodes = await client.parseProxySubscription(
          base64Encode(
            utf8.encode(
              'trojan://pw@node1.example.com:443#JP-Edge\n'
              'socks5://node2.example.com:1080#US-Edge\n',
            ),
          ),
        );
        expect(b64Nodes.length, 2);
        expect(b64Nodes.first.protocol, 'trojan');
        expect(b64Nodes.first.host, 'node1.example.com');
        final yamlNodes = await client.parseProxySubscription(
          'proxies:\n'
          '  - name: "SG-Clash"\n'
          '    type: vless\n'
          '    server: sg.example.com\n'
          '    port: 443\n',
        );
        expect(yamlNodes.length, 1);
        expect(yamlNodes.first.name, 'SG-Clash');
        final jsonNodes = await client.parseProxySubscription(
          jsonEncode({
            'outbounds': [
              {
                'type': 'hysteria2',
                'tag': 'HK-SingBox',
                'server': 'hk.example.com',
                'server_port': 8443,
              },
            ],
          }),
        );
        expect(jsonNodes.length, 1);
        expect(jsonNodes.first.port, 8443);

        // SSRF-safe node probe rejects loopback, IPv6 ::1, metadata, and RFC1918
        final probed = await client.probeProxyNodes(const [
          ProxySubscriptionNodeDto(
            name: 'lo4',
            protocol: 'vless',
            host: '127.0.0.1',
            port: 443,
            rawUri: 'vless://127.0.0.1:443',
          ),
          ProxySubscriptionNodeDto(
            name: 'lo6',
            protocol: 'vless',
            host: '::1',
            port: 443,
            rawUri: 'vless://[::1]:443',
          ),
          ProxySubscriptionNodeDto(
            name: 'meta',
            protocol: 'vless',
            host: '169.254.169.254',
            port: 80,
            rawUri: 'vless://169.254.169.254:80',
          ),
          ProxySubscriptionNodeDto(
            name: 'lan',
            protocol: 'vless',
            host: '192.168.1.1',
            port: 443,
            rawUri: 'vless://192.168.1.1:443',
          ),
        ], timeoutMs: 400);
        for (final node in probed) {
          expect(node.rttMs, isNull);
        }

        // Remote subscription fetch enforces StrictSsrf
        await expectLater(
          () => client.fetchProxySubscription('http://127.0.0.1:9/sub'),
          throwsA(isA<AppErrorDto>()),
        );

        // Encrypted app_secret roundtrip via AuthVault (excluded from listAuthSessions)
        expect(
          (await client.setAppSecret(
            'translate_cloud_api_key',
            'tok_ffi_secret_1',
          )).ok,
          isTrue,
        );
        expect(
          await client.getAppSecret('translate_cloud_api_key'),
          'tok_ffi_secret_1',
        );
        final metaList = await client.listAuthSessions();
        expect(metaList.any((s) => s.platformId == 'app_secret'), isFalse);
        expect(await client.deleteAppSecret('translate_cloud_api_key'), isTrue);
        expect(await client.getAppSecret('translate_cloud_api_key'), isNull);

        expect(await client.relayUnregisterSession('dart_ffi_test'), isTrue);

        final dm = await client.decodeDanmakuPacket(
          'missevan',
          Uint8List.fromList(
            utf8.encode(
              '{"type":"message","event":"new","message":"你好棱镜","user":{"username":"声优迷"}}',
            ),
          ),
        );
        expect(dm.length, 1);
        expect(dm.first.text, '你好棱镜');
        expect(dm.first.sender, '声优迷');

        // 6. Event bus delivery on batch probe
        final eventFuture = client.events().firstWhere(
          (ev) =>
              ev.kind == 'task_progress' &&
              ev.progress?.taskId == 'dart_ffi_probe' &&
              ev.progress?.done == true,
        );
        await client.checkLiveBatch(const [], requestId: 'dart_ffi_probe');
        final ev = await eventFuture.timeout(const Duration(seconds: 3));
        expect(ev.progress?.taskId, 'dart_ffi_probe');
      } finally {
        // Exercises 2-phase graceful dispose() (on_app_shutdown + worker ACK drain) directly
        await client.dispose();
        if (tmpDb.existsSync()) {
          try {
            tmpDb.deleteSync();
          } on Object {
            // OS may release SQLite WAL file handle after pool drop.
          }
        }
      }
    },
    skip: dllPath == null ? '$libName not built yet' : false,
  );
}
