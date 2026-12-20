import 'dart:ffi';
import 'dart:io';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';
import 'package:path/path.dart' as p;

// C-ABI Function Signatures
typedef _CoreVersionC = Pointer<Utf8> Function();
typedef _CoreVersionDart = Pointer<Utf8> Function();

typedef _CoreInitC = Int32 Function();
typedef _CoreInitDart = int Function();

typedef _RelayCreateC = Pointer<Void> Function(Pointer<Utf8> proxyConfigJson);
typedef _RelayCreateDart = Pointer<Void> Function(
  Pointer<Utf8> proxyConfigJson,
);

typedef _RelayGetPortC = Uint16 Function(Pointer<Void> handle);
typedef _RelayGetPortDart = int Function(Pointer<Void> handle);

typedef _RelayRegisterSessionC = Pointer<Utf8> Function(
  Pointer<Void> handle,
  Pointer<Utf8> sessionConfigJson,
);
typedef _RelayRegisterSessionDart = Pointer<Utf8> Function(
  Pointer<Void> handle,
  Pointer<Utf8> sessionConfigJson,
);

typedef _RelayUnregisterSessionC = Void Function(
  Pointer<Void> handle,
  Pointer<Utf8> sessionId,
);
typedef _RelayUnregisterSessionDart = void Function(
  Pointer<Void> handle,
  Pointer<Utf8> sessionId,
);

typedef _RelayStartRecordC = Int32 Function(
  Pointer<Void> handle,
  Pointer<Utf8> sessionId,
  Pointer<Utf8> outputDir,
  Pointer<Utf8> filePrefix,
  Uint64 maxDurationSecs,
  Uint64 maxBytes,
);
typedef _RelayStartRecordDart = int Function(
  Pointer<Void> handle,
  Pointer<Utf8> sessionId,
  Pointer<Utf8> outputDir,
  Pointer<Utf8> filePrefix,
  int maxDurationSecs,
  int maxBytes,
);

typedef _RelayStopRecordC = Int32 Function(
  Pointer<Void> handle,
  Pointer<Utf8> sessionId,
);
typedef _RelayStopRecordDart = int Function(
  Pointer<Void> handle,
  Pointer<Utf8> sessionId,
);

typedef _RelayIsRecordingC = Int32 Function(
  Pointer<Void> handle,
  Pointer<Utf8> sessionId,
);
typedef _RelayIsRecordingDart = int Function(
  Pointer<Void> handle,
  Pointer<Utf8> sessionId,
);

typedef _RelayDestroyC = Void Function(Pointer<Void> handle);
typedef _RelayDestroyDart = void Function(Pointer<Void> handle);

typedef _FreeStringC = Void Function(Pointer<Utf8> ptr);
typedef _FreeStringDart = void Function(Pointer<Utf8> ptr);

typedef _SimHash64C = Uint64 Function(Pointer<Utf8> text);
typedef _SimHash64Dart = int Function(Pointer<Utf8> text);

typedef _HammingDistanceC = Uint32 Function(Uint64 h1, Uint64 h2);
typedef _HammingDistanceDart = int Function(int h1, int h2);

typedef _DanmakuFilterCreateC = Pointer<Void> Function(
  IntPtr capacity,
  Uint32 threshold,
);
typedef _DanmakuFilterCreateDart = Pointer<Void> Function(
  int capacity,
  int threshold,
);

typedef _DanmakuFilterIsDuplicateC = Bool Function(
  Pointer<Void> handle,
  Pointer<Utf8> text,
);
typedef _DanmakuFilterIsDuplicateDart = bool Function(
  Pointer<Void> handle,
  Pointer<Utf8> text,
);

typedef _DanmakuFilterFreeC = Void Function(Pointer<Void> handle);
typedef _DanmakuFilterFreeDart = void Function(Pointer<Void> handle);

typedef _Argon2idDeriveC = Int32 Function(
  Pointer<Uint8> passPtr,
  IntPtr passLen,
  Pointer<Uint8> saltPtr,
  IntPtr saltLen,
  Uint32 memoryKib,
  Uint32 iterations,
  Uint32 parallelism,
  Pointer<Uint8> outPtr,
  IntPtr outLen,
);
typedef _Argon2idDeriveDart = int Function(
  Pointer<Uint8> passPtr,
  int passLen,
  Pointer<Uint8> saltPtr,
  int saltLen,
  int memoryKib,
  int iterations,
  int parallelism,
  Pointer<Uint8> outPtr,
  int outLen,
);

typedef _HlsDetectContainerC = Int32 Function(
  Pointer<Uint8> dataPtr,
  IntPtr dataLen,
);
typedef _HlsDetectContainerDart = int Function(
  Pointer<Uint8> dataPtr,
  int dataLen,
);

typedef _HlsRecorderCreateC = Pointer<Void> Function(
  Pointer<Utf8> outputDir,
  Pointer<Utf8> filePrefix,
  Uint64 maxSliceDurationMs,
  Uint64 maxSliceBytes,
);
typedef _HlsRecorderCreateDart = Pointer<Void> Function(
  Pointer<Utf8> outputDir,
  Pointer<Utf8> filePrefix,
  int maxSliceDurationMs,
  int maxSliceBytes,
);

typedef _HlsRecorderSetInitC = Int32 Function(
  Pointer<Void> handle,
  Pointer<Uint8> dataPtr,
  IntPtr dataLen,
);
typedef _HlsRecorderSetInitDart = int Function(
  Pointer<Void> handle,
  Pointer<Uint8> dataPtr,
  int dataLen,
);

typedef _HlsRecorderPushC = Int32 Function(
  Pointer<Void> handle,
  Pointer<Uint8> dataPtr,
  IntPtr dataLen,
  Uint64 durationMs,
  Bool discontinuity,
);
typedef _HlsRecorderPushDart = int Function(
  Pointer<Void> handle,
  Pointer<Uint8> dataPtr,
  int dataLen,
  int durationMs,
  bool discontinuity,
);

typedef _HlsRecorderFinishC = Int32 Function(Pointer<Void> handle);
typedef _HlsRecorderFinishDart = int Function(Pointer<Void> handle);

typedef _HlsRecorderFreeC = Void Function(Pointer<Void> handle);
typedef _HlsRecorderFreeDart = void Function(Pointer<Void> handle);

/// Native FFI bindings to `purelive_core_rs`
final class PureLiveCoreBindings {
  PureLiveCoreBindings._(DynamicLibrary lib)
    : _version = lib.lookupFunction<_CoreVersionC, _CoreVersionDart>(
        'purelive_core_version',
      ),
      _init = lib.lookupFunction<_CoreInitC, _CoreInitDart>(
        'purelive_core_init',
      ),
      _relayCreate = lib.lookupFunction<_RelayCreateC, _RelayCreateDart>(
        'purelive_relay_create',
      ),
      _relayGetPort = lib.lookupFunction<_RelayGetPortC, _RelayGetPortDart>(
        'purelive_relay_get_port',
      ),
      _relayRegisterSession = lib
          .lookupFunction<_RelayRegisterSessionC, _RelayRegisterSessionDart>(
            'purelive_relay_register_session',
          ),
      _relayUnregisterSession = lib
          .lookupFunction<
            _RelayUnregisterSessionC,
            _RelayUnregisterSessionDart
          >('purelive_relay_unregister_session'),
      _relayStartRecord = lib
          .lookupFunction<_RelayStartRecordC, _RelayStartRecordDart>(
            'purelive_relay_start_record',
          ),
      _relayStopRecord = lib
          .lookupFunction<_RelayStopRecordC, _RelayStopRecordDart>(
            'purelive_relay_stop_record',
          ),
      _relayIsRecording = lib
          .lookupFunction<_RelayIsRecordingC, _RelayIsRecordingDart>(
            'purelive_relay_is_recording',
          ),
      _relayDestroy = lib.lookupFunction<_RelayDestroyC, _RelayDestroyDart>(
        'purelive_relay_destroy',
      ),
      _freeString = lib.lookupFunction<_FreeStringC, _FreeStringDart>(
        'purelive_free_string',
      ),
      _simhash64 = lib.lookupFunction<_SimHash64C, _SimHash64Dart>(
        'purelive_simhash64',
      ),
      _hammingDistance = lib
          .lookupFunction<_HammingDistanceC, _HammingDistanceDart>(
            'purelive_hamming_distance',
          ),
      _danmakuFilterCreate = lib
          .lookupFunction<_DanmakuFilterCreateC, _DanmakuFilterCreateDart>(
            'purelive_danmaku_filter_create',
          ),
      _danmakuFilterIsDuplicate = lib
          .lookupFunction<
            _DanmakuFilterIsDuplicateC,
            _DanmakuFilterIsDuplicateDart
          >('purelive_danmaku_filter_is_duplicate'),
      _danmakuFilterFree = lib
          .lookupFunction<_DanmakuFilterFreeC, _DanmakuFilterFreeDart>(
            'purelive_danmaku_filter_free',
          ),
      _argon2idDerive = lib
          .lookupFunction<_Argon2idDeriveC, _Argon2idDeriveDart>(
            'purelive_argon2id_derive',
          ),
      _hlsDetectContainer = lib
          .lookupFunction<_HlsDetectContainerC, _HlsDetectContainerDart>(
            'purelive_hls_detect_container',
          ),
      _hlsRecorderCreate = lib
          .lookupFunction<_HlsRecorderCreateC, _HlsRecorderCreateDart>(
            'purelive_hls_recorder_create',
          ),
      _hlsRecorderSetInit = lib
          .lookupFunction<_HlsRecorderSetInitC, _HlsRecorderSetInitDart>(
            'purelive_hls_recorder_set_init',
          ),
      _hlsRecorderPush = lib
          .lookupFunction<_HlsRecorderPushC, _HlsRecorderPushDart>(
            'purelive_hls_recorder_push',
          ),
      _hlsRecorderFinish = lib
          .lookupFunction<_HlsRecorderFinishC, _HlsRecorderFinishDart>(
            'purelive_hls_recorder_finish',
          ),
      _hlsRecorderFree = lib
          .lookupFunction<_HlsRecorderFreeC, _HlsRecorderFreeDart>(
            'purelive_hls_recorder_free',
          );

  final _CoreVersionDart _version;
  final _CoreInitDart _init;
  final _RelayCreateDart _relayCreate;
  final _RelayGetPortDart _relayGetPort;
  final _RelayRegisterSessionDart _relayRegisterSession;
  final _RelayUnregisterSessionDart _relayUnregisterSession;
  final _RelayStartRecordDart _relayStartRecord;
  final _RelayStopRecordDart _relayStopRecord;
  final _RelayIsRecordingDart _relayIsRecording;
  final _RelayDestroyDart _relayDestroy;
  final _FreeStringDart _freeString;
  final _SimHash64Dart _simhash64;
  final _HammingDistanceDart _hammingDistance;
  final _DanmakuFilterCreateDart _danmakuFilterCreate;
  final _DanmakuFilterIsDuplicateDart _danmakuFilterIsDuplicate;
  final _DanmakuFilterFreeDart _danmakuFilterFree;
  final _Argon2idDeriveDart _argon2idDerive;
  final _HlsDetectContainerDart _hlsDetectContainer;
  final _HlsRecorderCreateDart _hlsRecorderCreate;
  final _HlsRecorderSetInitDart _hlsRecorderSetInit;
  final _HlsRecorderPushDart _hlsRecorderPush;
  final _HlsRecorderFinishDart _hlsRecorderFinish;
  final _HlsRecorderFreeDart _hlsRecorderFree;

  static PureLiveCoreBindings? _cached;
  static bool _loadAttempted = false;

  /// Loads the dynamic library safely. Returns null if not found.
  static PureLiveCoreBindings? load() {
    if (_loadAttempted) return _cached;
    _loadAttempted = true;

    final libName = Platform.isWindows
        ? 'purelive_core_rs.dll'
        : Platform.isMacOS || Platform.isIOS
        ? 'libpurelive_core_rs.dylib'
        : 'libpurelive_core_rs.so';

    // Search paths in order:
    // 1. Explicit environment or current working directory build targets
    // 2. Relative cargo target paths
    // 3. System library default
    final candidatePaths = [
      p.join(
        Directory.current.path,
        'rust',
        'purelive_core_rs',
        'target',
        'release',
        libName,
      ),
      p.join(
        Directory.current.path,
        'rust',
        'purelive_core_rs',
        'target',
        'debug',
        libName,
      ),
      p.join(
        Directory.current.path,
        '..',
        '..',
        'rust',
        'purelive_core_rs',
        'target',
        'release',
        libName,
      ),
      p.join(
        Directory.current.path,
        '..',
        '..',
        'rust',
        'purelive_core_rs',
        'target',
        'debug',
        libName,
      ),
      libName,
    ];

    for (final candidate in candidatePaths) {
      if (candidate == libName || File(candidate).existsSync()) {
        try {
          final dylib = DynamicLibrary.open(candidate);
          return _cached = PureLiveCoreBindings._(dylib);
        } catch (_) {
          continue;
        }
      }
    }

    return null;
  }

  String get version {
    final ptr = _version();
    return ptr.toDartString();
  }

  int init() => _init();

  Pointer<Void> relayCreate(String proxyConfigJson) {
    final cStr = proxyConfigJson.toNativeUtf8();
    try {
      return _relayCreate(cStr);
    } finally {
      malloc.free(cStr);
    }
  }

  int relayGetPort(Pointer<Void> handle) => _relayGetPort(handle);

  String? relayRegisterSession(Pointer<Void> handle, String sessionConfigJson) {
    final cStr = sessionConfigJson.toNativeUtf8();
    try {
      final resPtr = _relayRegisterSession(handle, cStr);
      if (resPtr == nullptr) return null;
      try {
        return resPtr.toDartString();
      } finally {
        _freeString(resPtr);
      }
    } finally {
      malloc.free(cStr);
    }
  }

  void relayUnregisterSession(Pointer<Void> handle, String sessionId) {
    final cStr = sessionId.toNativeUtf8();
    try {
      _relayUnregisterSession(handle, cStr);
    } finally {
      malloc.free(cStr);
    }
  }

  bool relayStartRecord(
    Pointer<Void> handle,
    String sessionId,
    String outputDir,
    String filePrefix, {
    int maxDurationSecs = 0,
    int maxBytes = 0,
  }) {
    final cSid = sessionId.toNativeUtf8();
    final cDir = outputDir.toNativeUtf8();
    final cPrefix = filePrefix.toNativeUtf8();
    try {
      final code = _relayStartRecord(
        handle,
        cSid,
        cDir,
        cPrefix,
        maxDurationSecs,
        maxBytes,
      );
      return code == 0;
    } finally {
      malloc.free(cSid);
      malloc.free(cDir);
      malloc.free(cPrefix);
    }
  }

  bool relayStopRecord(Pointer<Void> handle, String sessionId) {
    final cSid = sessionId.toNativeUtf8();
    try {
      return _relayStopRecord(handle, cSid) == 0;
    } finally {
      malloc.free(cSid);
    }
  }

  bool relayIsRecording(Pointer<Void> handle, String sessionId) {
    final cSid = sessionId.toNativeUtf8();
    try {
      return _relayIsRecording(handle, cSid) == 1;
    } finally {
      malloc.free(cSid);
    }
  }

  void relayDestroy(Pointer<Void> handle) => _relayDestroy(handle);

  int computeSimHash64(String text) {
    final cText = text.toNativeUtf8();
    try {
      return _simhash64(cText);
    } finally {
      malloc.free(cText);
    }
  }

  int hammingDistance(int h1, int h2) => _hammingDistance(h1, h2);

  Pointer<Void> danmakuFilterCreate(int capacity, int threshold) =>
      _danmakuFilterCreate(capacity, threshold);

  bool danmakuFilterIsDuplicate(Pointer<Void> handle, String text) {
    final cText = text.toNativeUtf8();
    try {
      return _danmakuFilterIsDuplicate(handle, cText);
    } finally {
      malloc.free(cText);
    }
  }

  void danmakuFilterFree(Pointer<Void> handle) => _danmakuFilterFree(handle);

  Uint8List? argon2idDerive({
    required Uint8List passphrase,
    required Uint8List salt,
    required int memoryKiB,
    required int iterations,
    required int parallelism,
    required int keyLength,
  }) {
    final passPtr = passphrase.isEmpty
        ? nullptr.cast<Uint8>()
        : malloc<Uint8>(passphrase.length);
    final saltPtr = malloc<Uint8>(salt.length);
    final outPtr = malloc<Uint8>(keyLength);
    try {
      if (passphrase.isNotEmpty) {
        passPtr.asTypedList(passphrase.length).setAll(0, passphrase);
      }
      saltPtr.asTypedList(salt.length).setAll(0, salt);
      final rc = _argon2idDerive(
        passPtr,
        passphrase.length,
        saltPtr,
        salt.length,
        memoryKiB,
        iterations,
        parallelism,
        outPtr,
        keyLength,
      );
      if (rc != 0) return null;
      return Uint8List.fromList(outPtr.asTypedList(keyLength));
    } finally {
      if (passphrase.isNotEmpty) {
        passPtr
            .asTypedList(passphrase.length)
            .fillRange(0, passphrase.length, 0);
        malloc.free(passPtr);
      }
      malloc.free(saltPtr);
      outPtr.asTypedList(keyLength).fillRange(0, keyLength, 0);
      malloc.free(outPtr);
    }
  }

  int hlsDetectContainer(Uint8List data) {
    if (data.isEmpty) return 0;
    final ptr = malloc<Uint8>(data.length);
    try {
      ptr.asTypedList(data.length).setAll(0, data);
      return _hlsDetectContainer(ptr, data.length);
    } finally {
      malloc.free(ptr);
    }
  }

  Pointer<Void> hlsRecorderCreate(
    String outputDir,
    String filePrefix, {
    int maxSliceDurationMs = 3600000,
    int maxSliceBytes = 0,
  }) {
    final cDir = outputDir.toNativeUtf8();
    final cPrefix = filePrefix.toNativeUtf8();
    try {
      return _hlsRecorderCreate(
        cDir,
        cPrefix,
        maxSliceDurationMs,
        maxSliceBytes,
      );
    } finally {
      malloc.free(cDir);
      malloc.free(cPrefix);
    }
  }

  bool hlsRecorderSetInit(Pointer<Void> handle, Uint8List initBytes) {
    if (initBytes.isEmpty) return false;
    final ptr = malloc<Uint8>(initBytes.length);
    try {
      ptr.asTypedList(initBytes.length).setAll(0, initBytes);
      return _hlsRecorderSetInit(handle, ptr, initBytes.length) == 0;
    } finally {
      malloc.free(ptr);
    }
  }

  bool hlsRecorderPush(
    Pointer<Void> handle,
    Uint8List segment, {
    required int durationMs,
    bool discontinuity = false,
  }) {
    if (segment.isEmpty) return false;
    final ptr = malloc<Uint8>(segment.length);
    try {
      ptr.asTypedList(segment.length).setAll(0, segment);
      return _hlsRecorderPush(
            handle,
            ptr,
            segment.length,
            durationMs,
            discontinuity,
          ) ==
          0;
    } finally {
      malloc.free(ptr);
    }
  }

  bool hlsRecorderFinish(Pointer<Void> handle) =>
      _hlsRecorderFinish(handle) == 0;

  void hlsRecorderFree(Pointer<Void> handle) => _hlsRecorderFree(handle);
}
