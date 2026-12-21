import '../models/prism_models.dart';
import '../widgets/danmaku_canvas_overlay.dart';

/// 1:1 Dart interface matching `crates/prism-ffi/src/lib.rs`.
/// After running `flutter_rust_bridge_codegen generate`, implement this interface
/// by delegating directly to the generated FRB bindings in `lib/bridge/generated/`.
abstract class PrismCoreClient {
  Future<String> initCore();
  Future<void> onAppPause();
  Future<void> onAppResume();

  /// Registers an upstream live stream on the Rust loopback relay and returns
  /// the authenticated `http://127.0.0.1:<port>/stream/<id>?token=...` URL.
  Future<String> registerRelaySession({
    required String sessionId,
    required String upstreamUrl,
    required String site,
    required bool isFlv,
    String? authToken,
  });

  Future<bool> startZeroCopyRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
  });

  Future<bool> stopZeroCopyRecord(String sessionId);

  /// Pulls a single prioritized frame batch from Rust `DanmakuPipeline`.
  List<DanmakuItem> drainDanmakuFrame(int sessionId, {int maxBatch = 6});

  Future<({String platformId, String roomId})?> resolveLiveInput(String raw);

  Future<({int imported, int skipped})> importV5FollowsJson(
    String jsonPayload, {
    String? dbPath,
  });
}

/// Zero-dependency in-memory implementation used for UI previews & widget tests
/// prior to linking the compiled `libprism_ffi` native binary.
class StubPrismCoreClient implements PrismCoreClient {
  final Set<String> _recordingSessions = <String>{};

  @override
  Future<String> initCore() async => '6.0.0-alpha.1 (stub)';

  @override
  Future<void> onAppPause() async {}

  @override
  Future<void> onAppResume() async {}

  @override
  Future<String> registerRelaySession({
    required String sessionId,
    required String upstreamUrl,
    required String site,
    required bool isFlv,
    String? authToken,
  }) async {
    final suffix = (authToken != null && authToken.isNotEmpty)
        ? '?token=$authToken'
        : '';
    return 'http://127.0.0.1:0/stream/$sessionId$suffix';
  }

  @override
  Future<bool> startZeroCopyRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
  }) async {
    _recordingSessions.add(sessionId);
    return true;
  }

  @override
  Future<bool> stopZeroCopyRecord(String sessionId) async {
    return _recordingSessions.remove(sessionId);
  }

  @override
  List<DanmakuItem> drainDanmakuFrame(int sessionId, {int maxBatch = 6}) {
    return const <DanmakuItem>[];
  }

  @override
  Future<({String platformId, String roomId})?> resolveLiveInput(
    String raw,
  ) async {
    final trimmed = raw.trim();
    if (trimmed.contains(':') && !trimmed.contains('://')) {
      final parts = trimmed.split(':');
      if (parts.length == 2 && parts[0].isNotEmpty && parts[1].isNotEmpty) {
        return (platformId: parts[0].toLowerCase(), roomId: parts[1]);
      }
    }
    return null;
  }

  @override
  Future<({int imported, int skipped})> importV5FollowsJson(
    String jsonPayload, {
    String? dbPath,
  }) async {
    return (imported: 0, skipped: 0);
  }
}
