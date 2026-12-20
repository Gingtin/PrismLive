import 'package:live_bridge/live_bridge.dart';
import 'package:live_core/live_core.dart';
import 'package:meta/meta.dart';

/// Active loopback relay session registered in the native Rust engine.
@immutable
final class StreamTeeSession {
  /// Creates an active relay session handle.
  const new({required this.sessionId, required this.loopbackUrl, required this.site, required this.isFlv});

  /// Unique session identifier used by the Rust relay and Stream Tee recorder.
  final String sessionId;

  /// Local `http://127.0.0.1:<port>/...` playback URL fed to the video player.
  final String loopbackUrl;

  /// Platform identifier associated with this stream.
  final String site;

  /// Whether the upstream media stream is FLV (supported by the Rust Stream Tee remuxer).
  final bool isFlv;
}

/// Low-level backend contract for native Rust loopback relay and zero-copy Stream Tee recording.
///
/// Abstracted so `live_record` and `apps/pure_live` can be unit-tested offline
/// without compiling `libpurelive_core_rs`.
abstract interface class StreamTeeBackend {
  /// Whether the native backend is ready on this host.
  bool get isAvailable;

  /// Registers an upstream live stream and returns its local loopback URL, or null on fallback.
  String? registerSession({
    required String sessionId,
    required String upstreamUrl,
    required String site,
    required NetworkMode networkMode,
    Map<String, String>? headers,
    bool isFlv = true,
  });

  /// Unregisters [sessionId] and releases its relay slot.
  void unregisterSession(String sessionId);

  /// Attaches zero-copy Stream Tee disk recording to an active [sessionId].
  bool startRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
    int maxDurationSecs = 0,
    int maxBytes = 0,
  });

  /// Detaches and flushes zero-copy Stream Tee recording for [sessionId].
  bool stopRecord(String sessionId);

  /// Whether [sessionId] is currently recording via Stream Tee.
  bool isRecording(String sessionId);

  /// Shuts down the relay server and releases native resources.
  void dispose();
}

/// Production [StreamTeeBackend] backed by `live_bridge` (`PureLiveCoreBridge` / `RustRelayServer`).
///
/// Lazily starts the Rust loopback relay on first use and degrades gracefully
/// to a no-op when the native dynamic library is absent.
final class RustStreamTeeBackend implements StreamTeeBackend {
  /// Creates the Rust backend with optional proxy routing settings.
  new({this.defaultProxy, this.siteProxies});

  /// Optional default proxy URL (`http://...` or `socks5://...`).
  String? defaultProxy;

  /// Optional per-site proxy overrides.
  Map<String, String>? siteProxies;

  RustRelayServer? _relay;
  bool _disposed = false;

  /// Applies updated proxy settings; restarts the relay lazily on next session registration.
  void updateProxyConfig({String? defaultProxy, Map<String, String>? siteProxies}) {
    if (this.defaultProxy == defaultProxy && _mapsEqual(this.siteProxies, siteProxies)) {
      return;
    }
    this.defaultProxy = defaultProxy;
    this.siteProxies = siteProxies == null ? null : Map<String, String>.from(siteProxies);
    _relay?.dispose();
    _relay = null;
  }

  static bool _mapsEqual(Map<String, String>? a, Map<String, String>? b) {
    if (identical(a, b)) return true;
    if (a == null || b == null || a.length != b.length) return false;
    for (final entry in a.entries) {
      if (b[entry.key] != entry.value) return false;
    }
    return true;
  }

  RustRelayServer? _ensureRelay() {
    if (_disposed) return null;
    if (_relay != null && !_relay!.isClosed) return _relay;

    final bridge = PureLiveCoreBridge.instance;
    if (bridge == null) return null;
    return _relay = bridge.createRelay(defaultProxy: defaultProxy, siteProxies: siteProxies);
  }

  @override
  bool get isAvailable => !_disposed && PureLiveCoreBridge.isAvailable;

  @override
  String? registerSession({
    required String sessionId,
    required String upstreamUrl,
    required String site,
    required NetworkMode networkMode,
    Map<String, String>? headers,
    bool isFlv = true,
  }) {
    final relay = _ensureRelay();
    if (relay == null) return null;
    return relay.registerSession(
      sessionId: sessionId,
      upstreamUrl: upstreamUrl,
      site: site,
      networkMode: networkMode,
      headers: headers,
      isFlv: isFlv,
    );
  }

  @override
  void unregisterSession(String sessionId) {
    final relay = _relay;
    if (relay == null || relay.isClosed) return;
    relay.unregisterSession(sessionId);
  }

  @override
  bool startRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
    int maxDurationSecs = 0,
    int maxBytes = 0,
  }) {
    final relay = _relay;
    if (relay == null || relay.isClosed) return false;
    return relay.startRecord(
      sessionId: sessionId,
      outputDir: outputDir,
      filePrefix: filePrefix,
      maxDurationSecs: maxDurationSecs,
      maxBytes: maxBytes,
    );
  }

  @override
  bool stopRecord(String sessionId) {
    final relay = _relay;
    if (relay == null || relay.isClosed) return false;
    return relay.stopRecord(sessionId);
  }

  @override
  bool isRecording(String sessionId) {
    final relay = _relay;
    if (relay == null || relay.isClosed) return false;
    return relay.isRecording(sessionId);
  }

  @override
  void dispose() {
    if (_disposed) return;
    _disposed = true;
    _relay?.dispose();
    _relay = null;
  }
}

/// High-level coordinator wiring Rust loopback relay and zero-copy Stream Tee
/// recording with automatic graceful fallback to Dart/FFmpeg paths.
final class StreamTeeCoordinator {
  /// Creates a coordinator backed by [backend] (defaults to [RustStreamTeeBackend]).
  new({StreamTeeBackend? backend}) : _backend = backend ?? RustStreamTeeBackend();

  final StreamTeeBackend _backend;
  final Map<String, StreamTeeSession> _sessions = {};
  bool _disposed = false;

  /// Whether the underlying native Rust Stream Tee engine is available.
  bool get isAvailable => !_disposed && _backend.isAvailable;

  /// Currently registered active playback relay sessions.
  Map<String, StreamTeeSession> get activeSessions => Map.unmodifiable(_sessions);

  /// Registers an upstream live stream on the Rust loopback relay.
  ///
  /// Closes any pre-existing session with the same [sessionId] first to avoid
  /// leaking recording workers or stale registrations.
  /// Returns a [StreamTeeSession] with the local loopback URL when available,
  /// or `null` when the native engine is absent or rejects registration so the
  /// caller can fall back transparently to Dart `LoopbackRelay` or direct playback.
  StreamTeeSession? openPlaybackRelay({
    required String sessionId,
    required String upstreamUrl,
    required String site,
    NetworkMode? networkMode,
    Map<String, String>? headers,
    bool isFlv = true,
  }) {
    if (_disposed || !_backend.isAvailable) return null;
    if (_sessions.containsKey(sessionId)) {
      closeSession(sessionId);
    }
    final resolvedMode = networkMode ?? SiteIds.descriptorOf(site).networkMode;
    final loopbackUrl = _backend.registerSession(
      sessionId: sessionId,
      upstreamUrl: upstreamUrl,
      site: site,
      networkMode: resolvedMode,
      headers: headers,
      isFlv: isFlv,
    );
    if (loopbackUrl == null || loopbackUrl.isEmpty) return null;

    final session = StreamTeeSession(sessionId: sessionId, loopbackUrl: loopbackUrl, site: site, isFlv: isFlv);
    _sessions[sessionId] = session;
    return session;
  }

  /// Starts zero-copy Stream Tee recording for an active FLV playback session.
  ///
  /// Returns `false` when the native engine is unavailable, [sessionId] is not
  /// registered, or the stream is non-FLV (allowing graceful fallback to FFmpeg).
  bool startZeroCopyRecording({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
    int maxDurationSecs = 3600,
    int maxBytes = 0,
  }) {
    if (_disposed || !_backend.isAvailable) return false;
    final session = _sessions[sessionId];
    if (session == null || !session.isFlv) return false;
    return _backend.startRecord(
      sessionId: sessionId,
      outputDir: outputDir,
      filePrefix: filePrefix,
      maxDurationSecs: maxDurationSecs,
      maxBytes: maxBytes,
    );
  }

  /// Stops zero-copy Stream Tee recording for [sessionId].
  bool stopZeroCopyRecording(String sessionId) {
    if (_disposed || !_sessions.containsKey(sessionId)) return false;
    return _backend.stopRecord(sessionId);
  }

  /// Whether [sessionId] is actively recording via Stream Tee.
  bool isZeroCopyRecording(String sessionId) {
    if (_disposed || !_sessions.containsKey(sessionId)) return false;
    return _backend.isRecording(sessionId);
  }

  /// Stops any active recording and unregisters [sessionId] from the Rust relay.
  void closeSession(String sessionId) {
    if (_disposed) return;
    if (_sessions.remove(sessionId) != null) {
      if (_backend.isRecording(sessionId)) {
        _backend.stopRecord(sessionId);
      }
      _backend.unregisterSession(sessionId);
    }
  }

  /// Applies updated proxy routing to the underlying Rust backend when supported.
  void updateProxyConfig({String? defaultProxy, Map<String, String>? siteProxies}) {
    if (_disposed) return;
    final backend = _backend;
    if (backend is RustStreamTeeBackend) {
      backend.updateProxyConfig(defaultProxy: defaultProxy, siteProxies: siteProxies);
    }
  }

  /// Creates a native zero-copy HLS (MPEG-TS / fMP4) slice recorder, or null if unavailable.
  RustHlsRecorder? openHlsRecorder({
    required String outputDir,
    required String filePrefix,
    int maxSliceDurationMs = 3600000,
    int maxSliceBytes = 0,
  }) {
    if (_disposed) return null;
    final bridge = PureLiveCoreBridge.instance;
    if (bridge == null) return null;
    return bridge.createHlsRecorder(
      outputDir: outputDir,
      filePrefix: filePrefix,
      maxSliceDurationMs: maxSliceDurationMs,
      maxSliceBytes: maxSliceBytes,
    );
  }

  /// Releases all sessions and shuts down the native Rust relay server.
  void dispose() {
    if (_disposed) return;
    _disposed = true;
    for (final sessionId in _sessions.keys.toList()) {
      if (_backend.isRecording(sessionId)) {
        _backend.stopRecord(sessionId);
      }
      _backend.unregisterSession(sessionId);
    }
    _sessions.clear();
    _backend.dispose();
  }
}
