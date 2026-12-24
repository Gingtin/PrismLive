import 'dart:convert';
import 'dart:io';
import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:prism_live_app/bridge/ffi_prism_core_client.dart';
import 'package:prism_live_app/bridge/prism_core_client.dart';
import 'package:prism_live_app/models/prism_models.dart';

void main() {
  final dllCandidates = [
    Platform.environment['PRISM_FFI_LIB'],
    '${Directory.current.path}\\..\\target\\release\\prism_ffi.dll',
    '${Directory.current.path}\\..\\target\\debug\\prism_ffi.dll',
  ].whereType<String>().toList();

  final dllPath = dllCandidates.cast<String?>().firstWhere(
    (p) => p != null && File(p).existsSync(),
    orElse: () => null,
  );

  test(
    'FfiPrismCoreClient executes full end-to-end RPC suite over native library',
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

        // 1. Platforms & URL resolution
        final platforms = await client.listPlatforms();
        expect(platforms.length, 34);
        final resolved = await client.resolveLiveInput(
          'https://live.bilibili.com/21452505?from=test',
        );
        expect(resolved?.platformId, 'bilibili');
        expect(resolved?.roomId, '21452505');

        // 2. Policy + Spaces + Follows + Export + History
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
              followedAtMs: DateTime.now().millisecondsSinceEpoch,
            ),
          )).ok,
          isTrue,
        );
        final follows = await client.listFollowsSummaryPage(limit: 20);
        expect(follows.items.any((f) => f.roomId == '21452505'), isTrue);
        expect(
          (await client.moveFollowsToSpace(const [
            FollowRefDto(platformId: 'bilibili', roomId: '21452505'),
          ], 'sp_test')).ok,
          isTrue,
        );
        final exported = await client.exportFollowsJson(policy: policy);
        expect(exported, contains('21452505'));
        expect((await client.removeFollow('bilibili', '21452505')).ok, isTrue);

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
        expect((await client.listHistoryPage(limit: 10)).items.length, 1);
        expect((await client.deleteHistory('hist_ffi_1')).ok, isTrue);
        expect((await client.clearHistory()).ok, isTrue);

        // 3. IPTV CRUD + M3U/XMLTV parsing + StrictSsrf rejection
        expect(
          (await client.upsertIptvSubscription(
            IptvSubscriptionDto(
              id: 'iptv_1',
              name: 'Demo',
              m3uUrl: 'https://example.com/list.m3u',
              updatedAtMs: DateTime.now().millisecondsSinceEpoch,
            ),
          )).ok,
          isTrue,
        );
        expect((await client.listIptvSubscriptions()).length, 1);
        expect((await client.deleteIptvSubscription('iptv_1')).ok, isTrue);

        final parsedChannels = await client.parseM3uFiltered(
          '#EXTM3U\n#EXTINF:-1 tvg-id="c1" group-title="News",CCTV-1\nhttps://example.com/1.m3u8\n',
        );
        expect(parsedChannels.length, 1);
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

        // 4. Auth vault roundtrip (no secret leak in metadata)
        final spec = await client.getAuthLoginSpec('chzzk');
        expect(spec?.loginUrl, startsWith('https://nid.naver.com/'));
        await client.setAuthCookie('chzzk', 'NID_AUT=sec123; NID_SES=tok456');
        expect(await client.getAuthStatus('chzzk'), AuthSessionStatus.valid);
        final sessions = await client.listAuthSessions();
        expect(sessions.any((s) => s.platformId == 'chzzk'), isTrue);
        expect(await client.deleteAuthSession('chzzk'), isTrue);

        // 5. Loopback relay registration & teardown + danmaku codec
        final relayUrl = await client.registerRelaySession(
          sessionId: 'dart_ffi_test',
          upstreamUrl: 'https://cdn.example.com/live.flv',
          site: 'bilibili',
          isFlv: true,
          authToken: 'tok-test',
        );
        expect(relayUrl, contains('http://127.0.0.1:'));
        expect(relayUrl, contains('/stream/dart_ffi_test?token=tok-test'));
        expect(await client.relayUnregisterSession('dart_ffi_test'), isTrue);

        final dm = await client.decodeDanmakuPacket(
          'missevan',
          Uint8List.fromList(
            utf8.encode(
              '{"type":"message","event":"new","message":"你好棱镜","user":{"username":"u1"}}',
            ),
          ),
        );
        expect(dm.length, 1);
        expect(dm.first.text, '你好棱镜');

        // 6. Event bus delivery on batch probe
        final eventFuture = client.events().firstWhere(
          (ev) => ev.kind == 'task_progress' && ev.progress?.done == true,
        );
        await client.checkLiveBatch(const [], requestId: 'dart_ffi_probe');
        final ev = await eventFuture.timeout(const Duration(seconds: 3));
        expect(ev.progress?.taskId, 'dart_ffi_probe');
      } finally {
        await client.onAppShutdown();
        await client.dispose();
        if (tmpDb.existsSync()) {
          try {
            tmpDb.deleteSync();
          } on Object {
            // Windows may release SQLite WAL file handle after pool drop.
          }
        }
      }
    },
    skip: dllPath == null ? 'prism_ffi.dll not built yet' : false,
  );
}
