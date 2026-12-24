import 'dart:typed_data';

import 'package:flutter_test/flutter_test.dart';
import 'package:prism_live_app/bridge/prism_core_client.dart';

void main() {
  test(
    'StubPrismCoreClient tracks auth sessions, stream leases, and relay stats',
    () async {
      final client = StubPrismCoreClient();
      expect(await client.listPlatforms(), isNotEmpty);

      // Lease lifecycle
      final lease = await client.openStreamSession('niconico', 'lv123456');
      expect(lease.keepaliveActive, isTrue);
      expect(await client.isStreamSessionAlive(lease.handleId!), isTrue);
      final relayUrl = await client.registerRelayForLease(
        sessionId: 's1',
        leaseHandleId: lease.handleId!,
        upstreamUrl: 'https://example.com/live.m3u8',
        site: 'niconico',
        isFlv: false,
        authToken: 'tok1',
      );
      expect(relayUrl, contains('/stream/s1?token=tok1'));
      expect((await client.getRelayStats('s1'))?.activeLineId, 'primary');
      expect(await client.closeStreamSession(lease.handleId!), isTrue);
      expect(await client.isStreamSessionAlive(lease.handleId!), isFalse);

      // Auth session lifecycle (no plaintext cookie exposed in metadata)
      expect(
        (await client.getAuthChallenge('chzzk', 'login needed')).status,
        AuthSessionStatus.missing,
      );
      await client.setAuthCookie('chzzk', 'session=secret');
      final sessions = await client.listAuthSessions();
      expect(sessions.length, 1);
      expect(sessions.first.status, AuthSessionStatus.valid);
      expect(await client.deleteAuthSession('chzzk'), isTrue);
      expect(await client.listAuthSessions(), isEmpty);

      // Plugin verify stub respects unsigned opt-in
      expect(
        await client.verifyPluginBundle('{}', Uint8List.fromList([1, 2, 3])),
        isFalse,
      );
      expect(
        await client.verifyPluginBundle(
          '{}',
          Uint8List.fromList([1, 2, 3]),
          allowUnsignedLocalDev: true,
        ),
        isTrue,
      );

      // Optimistic store CRUD, cursor pagination, event stream, and relay config
      final events = <AppEventDto>[];
      final sub = client.events().listen(events.add);
      await client.upsertFollow(
        const FollowSummaryDto(
          platformId: 'bilibili',
          roomId: '101',
          creatorName: 'HostA',
          title: 'Acoustic',
          customSpaceId: 'music',
          followedAtMs: 200,
        ),
      );
      final page = await client.listFollowsSummaryPage(customSpaceId: 'music');
      expect(page.items.length, 1);
      expect(
        (await client.moveFollowsToSpace(const [
          FollowRefDto(platformId: 'bilibili', roomId: '101'),
        ], 'travel')).ok,
        isTrue,
      );
      expect(
        (await client.listFollowsSummaryPage(
          customSpaceId: 'travel',
        )).items.length,
        1,
      );
      expect((await client.removeFollow('bilibili', '101')).ok, isTrue);

      final batch = await client.checkLiveBatch(const [
        FollowRefDto(platformId: 'bilibili', roomId: '101'),
      ], requestId: 'req_b1');
      expect(batch.length, 1);
      await Future<void>.delayed(Duration.zero);
      expect(
        events.any(
          (e) => e.kind == 'task_progress' && (e.progress?.done ?? false),
        ),
        isTrue,
      );
      await sub.cancel();

      final cfgUrl = await client.registerRelayWithConfig(
        const RelayRegisterRequestDto(
          sessionId: 's_cfg',
          upstreamUrl: 'https://example.com/live.flv',
          site: 'bilibili',
          isFlv: true,
          minBitrateBps: 128000,
          authToken: 't2',
        ),
      );
      expect(cfgUrl, contains('/stream/s_cfg?token=t2'));
      expect((await client.onAppShutdown()).ok, isTrue);

      const err = AppErrorDto(code: 'cancelled', detail: 'user aborted');
      expect(err.isCancelled, isTrue);
      expect(err.isRetryable, isFalse);
    },
  );
}
