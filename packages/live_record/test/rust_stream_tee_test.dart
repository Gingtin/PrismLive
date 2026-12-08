import 'package:live_core/live_core.dart';
import 'package:live_record/live_record.dart';
import 'package:test/test.dart';

final class _FakeStreamTeeBackend implements StreamTeeBackend {
  _FakeStreamTeeBackend({this.available = true});

  final bool available;
  final Set<String> registered = {};
  final Set<String> recording = {};
  bool disposed = false;

  @override
  bool get isAvailable => available && !disposed;

  @override
  String? registerSession({
    required String sessionId,
    required String upstreamUrl,
    required String site,
    required NetworkMode networkMode,
    Map<String, String>? headers,
    bool isFlv = true,
  }) {
    if (!isAvailable) return null;
    registered.add(sessionId);
    return 'http://127.0.0.1:45678/stream/$sessionId';
  }

  @override
  void unregisterSession(String sessionId) {
    registered.remove(sessionId);
    recording.remove(sessionId);
  }

  @override
  bool startRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
    int maxDurationSecs = 0,
    int maxBytes = 0,
  }) {
    if (!isAvailable || !registered.contains(sessionId)) return false;
    recording.add(sessionId);
    return true;
  }

  @override
  bool stopRecord(String sessionId) => recording.remove(sessionId);

  @override
  bool isRecording(String sessionId) => recording.contains(sessionId);

  @override
  void dispose() {
    disposed = true;
    registered.clear();
    recording.clear();
  }
}

void main() {
  group('StreamTeeCoordinator', () {
    test('falls back gracefully when native Rust backend is unavailable', () {
      final coordinator = StreamTeeCoordinator(backend: _FakeStreamTeeBackend(available: false));
      expect(coordinator.isAvailable, isFalse);

      final session = coordinator.openPlaybackRelay(
        sessionId: 'bili-1',
        upstreamUrl: 'https://cdn.example.com/live.flv',
        site: SiteIds.bilibili,
      );
      expect(session, isNull);
      expect(
        coordinator.startZeroCopyRecording(
          sessionId: 'bili-1',
          outputDir: '/tmp',
          filePrefix: 'bili',
        ),
        isFalse,
      );
      expect(coordinator.isZeroCopyRecording('bili-1'), isFalse);
      coordinator.dispose();
    });

    test('manages zero-copy FLV playback relay and concurrent Stream Tee recording', () {
      final backend = _FakeStreamTeeBackend();
      final coordinator = StreamTeeCoordinator(backend: backend);

      final session = coordinator.openPlaybackRelay(
        sessionId: 'douyu-42',
        upstreamUrl: 'https://cdn.example.com/42.flv',
        site: SiteIds.douyu,
      );
      expect(session, isNotNull);
      expect(session!.loopbackUrl, 'http://127.0.0.1:45678/stream/douyu-42');
      expect(coordinator.activeSessions.containsKey('douyu-42'), isTrue);

      expect(
        coordinator.startZeroCopyRecording(
          sessionId: 'douyu-42',
          outputDir: '/tmp/records',
          filePrefix: 'douyu_42',
          maxDurationSecs: 3600,
        ),
        isTrue,
      );
      expect(coordinator.isZeroCopyRecording('douyu-42'), isTrue);

      expect(coordinator.stopZeroCopyRecording('douyu-42'), isTrue);
      expect(coordinator.isZeroCopyRecording('douyu-42'), isFalse);

      coordinator.closeSession('douyu-42');
      expect(backend.registered, isEmpty);
      expect(coordinator.activeSessions, isEmpty);
      coordinator.dispose();
      expect(backend.disposed, isTrue);
    });

    test('declines zero-copy recording for non-FLV streams so caller falls back to FFmpeg', () {
      final backend = _FakeStreamTeeBackend();
      final coordinator = StreamTeeCoordinator(backend: backend);

      final session = coordinator.openPlaybackRelay(
        sessionId: 'twitch-hls',
        upstreamUrl: 'https://cdn.example.com/master.m3u8',
        site: SiteIds.twitch,
        isFlv: false,
      );
      expect(session, isNotNull);
      expect(
        coordinator.startZeroCopyRecording(
          sessionId: 'twitch-hls',
          outputDir: '/tmp/records',
          filePrefix: 'twitch',
        ),
        isFalse,
      );
      coordinator.dispose();
    });
  });
}
