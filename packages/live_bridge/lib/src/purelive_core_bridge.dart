import 'dart:convert';
import 'dart:ffi';
import 'dart:typed_data';

import 'package:live_core/live_core.dart';
import 'package:live_bridge/src/bridge_bindings.dart';

/// Detected HLS media container format returned by native core.
enum NativeHlsContainer {
  /// Unrecognized or empty payload.
  unknown,

  /// MPEG-TS (188-byte sync `0x47`).
  mpegTs,

  /// Fragmented MP4 / CMAF (`ftyp`/`moov`/`moof`).
  fmp4,
}

/// PureLive Core Native Engine Bridge Singleton
final class PureLiveCoreBridge {
  PureLiveCoreBridge._(this._bindings);

  static PureLiveCoreBridge? _instance;

  final PureLiveCoreBindings _bindings;

  /// Whether the native engine is compiled and available on the current platform
  static bool get isAvailable => instance != null;

  /// Singleton instance, or null if native binary not loaded
  static PureLiveCoreBridge? get instance {
    if (_instance != null) return _instance;
    final bindings = PureLiveCoreBindings.load();
    if (bindings != null) {
      bindings.init();
      _instance = PureLiveCoreBridge._(bindings);
    }
    return _instance;
  }

  /// Version of the underlying Rust core engine
  String get version => _bindings.version;

  /// Spawns a Rust loopback relay server with the given proxy configuration
  RustRelayServer? createRelay({
    String? defaultProxy,
    Map<String, String>? siteProxies,
  }) {
    final proxyJson = jsonEncode({
      'default_proxy': defaultProxy,
      'site_proxies': siteProxies ?? const {},
    });

    final handle = _bindings.relayCreate(proxyJson);
    if (handle == nullptr) return null;

    final port = _bindings.relayGetPort(handle);
    return RustRelayServer._(_bindings, handle, port);
  }

  /// Creates a real-time danmaku deduplication filter
  DanmakuFilter createDanmakuFilter({int capacity = 256, int threshold = 3}) {
    final cap = capacity < 1 ? 1 : capacity;
    final thr = threshold < 0 ? 0 : threshold;
    final handle = _bindings.danmakuFilterCreate(cap, thr);
    if (handle == nullptr) {
      return DanmakuFilter._fallbackOnly(cap, thr);
    }
    return DanmakuFilter._native(_bindings, handle, cap, thr);
  }

  /// Derives a key with native RFC 9106 Argon2id.
  ///
  /// Matches `SyncCipher.registerArgon2idDeriver`'s callback contract.
  Uint8List? deriveArgon2id({
    required String passphrase,
    required Uint8List salt,
    int memoryKiB = 65536,
    int iterations = 3,
    int parallelism = 1,
    int keyLength = 32,
  }) {
    final passBytes = Uint8List.fromList(utf8.encode(passphrase));
    try {
      return _bindings.argon2idDerive(
        passphrase: passBytes,
        salt: salt,
        memoryKiB: memoryKiB,
        iterations: iterations,
        parallelism: parallelism,
        keyLength: keyLength,
      );
    } finally {
      passBytes.fillRange(0, passBytes.length, 0);
    }
  }

  /// Detects whether [segment] is MPEG-TS or fMP4/CMAF using native core.
  NativeHlsContainer detectHlsContainer(Uint8List segment) =>
      switch (_bindings.hlsDetectContainer(segment)) {
        1 => NativeHlsContainer.mpegTs,
        2 => NativeHlsContainer.fmp4,
        _ => NativeHlsContainer.unknown,
      };

  /// Creates a zero-copy native HLS (MPEG-TS / fMP4) slice recorder.
  RustHlsRecorder? createHlsRecorder({
    required String outputDir,
    required String filePrefix,
    int maxSliceDurationMs = 3600000,
    int maxSliceBytes = 0,
  }) {
    final handle = _bindings.hlsRecorderCreate(
      outputDir,
      filePrefix,
      maxSliceDurationMs: maxSliceDurationMs,
      maxSliceBytes: maxSliceBytes,
    );
    if (handle == nullptr) return null;
    return RustHlsRecorder._(_bindings, handle);
  }
}

/// Computes 64-bit SimHash of [text] using native Rust or Dart fallback.
int computeSimHash64(String text) {
  final bridge = PureLiveCoreBridge.instance;
  if (bridge != null) {
    return bridge._bindings.computeSimHash64(text);
  }
  return _dartSimHash64(text);
}

int _hammingDistanceDart(int h1, int h2) {
  var x = h1 ^ h2;
  var count = 0;
  while (x != 0) {
    count += x & 1;
    x = x >>> 1;
  }
  return count;
}

/// Computes Hamming distance between two 64-bit fingerprints.
int hammingDistance(int h1, int h2) {
  final bridge = PureLiveCoreBridge.instance;
  if (bridge != null) {
    return bridge._bindings.hammingDistance(h1, h2);
  }
  return _hammingDistanceDart(h1, h2);
}

/// Real-time danmaku deduplication filter
final class DanmakuFilter {
  DanmakuFilter._native(
    this._bindings,
    Pointer<Void> handle,
    this._capacity,
    this._threshold,
  ) : _handle = handle {
    _finalizer.attach(this, (_bindings!, handle), detach: this);
  }

  /// Creates a real-time danmaku deduplication filter, automatically using
  /// the native Rust implementation if available, or falling back to pure Dart.
  factory DanmakuFilter({int capacity = 256, int threshold = 3}) {
    final cap = capacity < 1 ? 1 : capacity;
    final thr = threshold < 0 ? 0 : threshold;
    final bridge = PureLiveCoreBridge.instance;
    if (bridge != null) {
      return bridge.createDanmakuFilter(capacity: cap, threshold: thr);
    }
    return DanmakuFilter._fallbackOnly(cap, thr);
  }

  /// Creates a fallback pure Dart filter without touching native FFI.
  factory DanmakuFilter.fallback({int capacity = 256, int threshold = 3}) {
    final cap = capacity < 1 ? 1 : capacity;
    final thr = threshold < 0 ? 0 : threshold;
    return DanmakuFilter._fallbackOnly(cap, thr);
  }

  DanmakuFilter._fallbackOnly(this._capacity, this._threshold)
    : _bindings = null,
      _handle = null;

  static final Finalizer<(PureLiveCoreBindings, Pointer<Void>)> _finalizer =
      Finalizer((resource) {
        final (bindings, handle) = resource;
        if (handle != nullptr) {
          bindings.danmakuFilterFree(handle);
        }
      });

  final PureLiveCoreBindings? _bindings;
  Pointer<Void>? _handle;
  final int _capacity;
  final int _threshold;
  final List<int> _fallbackWindow = [];

  /// Resets the sliding window history.
  void reset() {
    _fallbackWindow.clear();
    final handle = _handle;
    final bindings = _bindings;
    if (handle != null && handle != nullptr && bindings != null) {
      _finalizer.detach(this);
      bindings.danmakuFilterFree(handle);
      final next = bindings.danmakuFilterCreate(_capacity, _threshold);
      if (next == nullptr) {
        _handle = null;
      } else {
        _handle = next;
        _finalizer.attach(this, (bindings, next), detach: this);
      }
    }
  }

  /// Checks if [text] is a near-duplicate within the recent sliding window.
  bool isDuplicate(String text) {
    final handle = _handle;
    final bindings = _bindings;
    if (handle != null && handle != nullptr && bindings != null) {
      return bindings.danmakuFilterIsDuplicate(handle, text);
    }
    final hash = _dartSimHash64(text);
    for (final existing in _fallbackWindow) {
      if (_hammingDistanceDart(hash, existing) <= _threshold) {
        return true;
      }
    }
    if (_fallbackWindow.length >= _capacity) {
      _fallbackWindow.removeAt(0);
    }
    _fallbackWindow.add(hash);
    return false;
  }

  /// Disposes resources allocated by the filter
  void dispose() {
    final handle = _handle;
    final bindings = _bindings;
    if (handle != null && handle != nullptr && bindings != null) {
      _finalizer.detach(this);
      bindings.danmakuFilterFree(handle);
      _handle = null;
    }
    _fallbackWindow.clear();
  }
}

int _dartSimHash64(String text) {
  final clean = text.trim();
  if (clean.isEmpty) return 0;
  final runes = clean.runes.toList();
  // Match Rust `simhash.rs`: single code point hashes its UTF-8 bytes with FNV-1a.
  if (runes.length == 1) return _fnv1a64(utf8.encode(clean));

  final v = List<int>.filled(64, 0);
  for (var i = 0; i < runes.length - 1; i++) {
    final pair = String.fromCharCodes([runes[i], runes[i + 1]]);
    final h = _fnv1a64(utf8.encode(pair));
    for (var bit = 0; bit < 64; bit++) {
      if (((h >>> bit) & 1) == 1) {
        v[bit]++;
      } else {
        v[bit]--;
      }
    }
  }

  var fingerprint = 0;
  for (var bit = 0; bit < 64; bit++) {
    if (v[bit] > 0) {
      fingerprint |= 1 << bit;
    }
  }
  return fingerprint;
}

// Native 64-bit two's-complement FNV-1a (identical wrap-around to Rust `wrapping_mul` on Dart VM).
int _fnv1a64(List<int> bytes) {
  var hash = -0x340d631b7bdddcdb; // 0xcbf29ce484222325 as signed 64-bit int
  const prime = 0x100000001b3;
  for (final b in bytes) {
    hash ^= b;
    hash *= prime;
  }
  return hash;
}

/// Active Rust Native Zero-Copy HLS (MPEG-TS / fMP4) Slice Recorder Instance.
final class RustHlsRecorder {
  RustHlsRecorder._(this._bindings, Pointer<Void> handle) : _handle = handle {
    _finalizer.attach(this, (_bindings, handle), detach: this);
  }

  static final Finalizer<(PureLiveCoreBindings, Pointer<Void>)> _finalizer =
      Finalizer((resource) {
        final (bindings, handle) = resource;
        if (handle != nullptr) {
          bindings.hlsRecorderFree(handle);
        }
      });

  final PureLiveCoreBindings _bindings;
  Pointer<Void> _handle;
  bool _isClosed = false;

  /// Whether this recorder handle has been released.
  bool get isClosed => _isClosed;

  /// Caches an explicit fMP4 `#EXT-X-MAP` initialization segment (`ftyp` + `moov`).
  bool setInitSegment(Uint8List initBytes) {
    if (_isClosed) return false;
    return _bindings.hlsRecorderSetInit(_handle, initBytes);
  }

  /// Pushes one MPEG-TS or fMP4 segment into the monotonic zero-copy slicer.
  bool pushSegment(
    Uint8List segment, {
    required int durationMs,
    bool discontinuity = false,
  }) {
    if (_isClosed) return false;
    return _bindings.hlsRecorderPush(
      _handle,
      segment,
      durationMs: durationMs,
      discontinuity: discontinuity,
    );
  }

  /// Flushes and finalizes the active recording slice.
  bool finish() {
    if (_isClosed) return false;
    return _bindings.hlsRecorderFinish(_handle);
  }

  /// Flushes and frees the native recorder handle.
  void dispose() {
    if (_isClosed) return;
    _isClosed = true;
    _finalizer.detach(this);
    _bindings.hlsRecorderFinish(_handle);
    _bindings.hlsRecorderFree(_handle);
    _handle = nullptr;
  }
}

/// Active Rust Native Loopback Relay Server Instance
final class RustRelayServer {
  RustRelayServer._(this._bindings, Pointer<Void> handle, this.port)
    : _handle = handle {
    _finalizer.attach(this, (_bindings, handle), detach: this);
  }

  static final Finalizer<(PureLiveCoreBindings, Pointer<Void>)> _finalizer =
      Finalizer((resource) {
        final (bindings, handle) = resource;
        if (handle != nullptr) {
          bindings.relayDestroy(handle);
        }
      });

  final PureLiveCoreBindings _bindings;
  Pointer<Void> _handle;
  final int port;
  bool _isClosed = false;

  bool get isClosed => _isClosed;

  /// Registers an upstream live stream and returns a local loopback playback URL
  String? registerSession({
    required String sessionId,
    required String upstreamUrl,
    required String site,
    required NetworkMode networkMode,
    Map<String, String>? headers,
    bool isFlv = true,
  }) {
    if (_isClosed) return null;

    final configJson = jsonEncode({
      'session_id': sessionId,
      'upstream_url': upstreamUrl,
      'site': site,
      'network_mode': networkMode.name,
      'headers': headers ?? const {},
      'is_flv': isFlv,
    });

    return _bindings.relayRegisterSession(_handle, configJson);
  }

  /// Unregisters an upstream live session
  void unregisterSession(String sessionId) {
    if (_isClosed) return;
    _bindings.relayUnregisterSession(_handle, sessionId);
  }

  /// Starts concurrent zero-copy Stream Tee recording for an active session
  bool startRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
    int maxDurationSecs = 0,
    int maxBytes = 0,
  }) {
    if (_isClosed) return false;
    return _bindings.relayStartRecord(
      _handle,
      sessionId,
      outputDir,
      filePrefix,
      maxDurationSecs: maxDurationSecs,
      maxBytes: maxBytes,
    );
  }

  /// Stops recording for an active session
  bool stopRecord(String sessionId) {
    if (_isClosed) return false;
    return _bindings.relayStopRecord(_handle, sessionId);
  }

  /// Checks if a session is currently being recorded via Stream Tee
  bool isRecording(String sessionId) {
    if (_isClosed) return false;
    return _bindings.relayIsRecording(_handle, sessionId);
  }

  /// Shuts down the relay server
  void dispose() {
    if (_isClosed) return;
    _isClosed = true;
    _finalizer.detach(this);
    _bindings.relayDestroy(_handle);
    _handle = nullptr;
  }
}
