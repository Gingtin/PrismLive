import 'dart:io';

import 'package:live_bridge/live_bridge.dart';
import 'package:live_core/live_core.dart';
import 'package:test/test.dart';

void main() {
  group('PureLiveCoreBridge Rust Native Tests', () {
    test('native bridge loads and reports valid engine version', () {
      final bridge = PureLiveCoreBridge.instance;
      expect(
        bridge,
        isNotNull,
        reason: 'purelive_core_rs native binary should be built',
      );
      expect(bridge!.version, equals('0.1.0'));
    });

    test(
      'relay engine starts on ephemeral loopback port and handles sessions',
      () {
        final bridge = PureLiveCoreBridge.instance!;
        final relay = bridge.createRelay();
        expect(relay, isNotNull);
        expect(relay!.port, greaterThan(0));

        final loopbackUrl = relay.registerSession(
          sessionId: 'test_session_1',
          upstreamUrl: 'https://example.com/live/stream.flv',
          site: 'bilibili',
          networkMode: NetworkMode.direct,
        );

        expect(loopbackUrl, isNotNull);
        expect(
          loopbackUrl,
          contains('http://127.0.0.1:${relay.port}/stream/test_session_1'),
        );

        // Stream Tee recording state
        expect(relay.isRecording('test_session_1'), isFalse);

        final tempDir = Directory.systemTemp.createTempSync(
          'live_bridge_record_',
        );
        try {
          final startSuccess = relay.startRecord(
            sessionId: 'test_session_1',
            outputDir: tempDir.path,
            filePrefix: 'test_rec',
            maxDurationSecs: 3600,
            maxBytes: 1024 * 1024 * 100,
          );
          expect(startSuccess, isTrue);

          // Stopping record
          final stopSuccess = relay.stopRecord('test_session_1');
          expect(stopSuccess, isTrue);
        } finally {
          try {
            tempDir.deleteSync(recursive: true);
          } on Object catch (_) {}
        }

        relay.unregisterSession('test_session_1');
        relay.dispose();
        expect(relay.isClosed, isTrue);
      },
    );

    test('DanmakuFilter detects and deduplicates near-duplicate spam', () {
      final filter = DanmakuFilter.fallback(capacity: 100, threshold: 3);

      expect(filter.isDuplicate('主播太强了666666'), isFalse);
      // Near duplicate (flooding spam) should be detected as duplicate
      expect(filter.isDuplicate('主播太强了66666'), isTrue);
      // Completely different danmaku should pass
      expect(filter.isDuplicate('今天这波操作拉满了'), isFalse);

      filter.dispose();
    });

    test('P0-10: DanmakuFilter preserves capacity/threshold on reset and hammingDistance handles bit 63', () {
      expect(hammingDistance(0, -1), 64);
      expect(hammingDistance(1 << 63, 0), 1);

      final custom = DanmakuFilter(capacity: 2, threshold: 0);
      expect(custom.isDuplicate('唯一弹幕alpha'), isFalse);
      expect(custom.isDuplicate('唯一弹幕beta'), isFalse);
      expect(custom.isDuplicate('唯一弹幕gamma'), isFalse);
      // Capacity=2 evicted alpha, so after reset or eviction alpha is accepted again.
      expect(custom.isDuplicate('唯一弹幕alpha'), isFalse);

      custom.reset();
      expect(custom.isDuplicate('唯一弹幕alpha'), isFalse);
      expect(custom.isDuplicate('唯一弹幕alpha'), isTrue);
      custom.dispose();
    });
  });
}
