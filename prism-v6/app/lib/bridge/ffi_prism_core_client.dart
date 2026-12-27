import 'dart:async';
import 'dart:convert';
import 'dart:ffi';
import 'dart:io';
import 'dart:isolate';
import 'dart:typed_data';

import 'package:ffi/ffi.dart';
import 'package:flutter/material.dart';

import '../models/prism_models.dart';
import '../widgets/danmaku_canvas_overlay.dart';
import 'prism_core_client.dart';

typedef _RpcCallNative =
    Pointer<Utf8> Function(Pointer<Utf8> method, Pointer<Utf8> paramsJson);
typedef _RpcCallDart =
    Pointer<Utf8> Function(Pointer<Utf8> method, Pointer<Utf8> paramsJson);
typedef _RpcPollNative =
    Pointer<Utf8> Function(Uint64 sinceSeq, Uint32 maxEvents);
typedef _RpcPollDart = Pointer<Utf8> Function(int sinceSeq, int maxEvents);
typedef _RpcFreeNative = Void Function(Pointer<Utf8> ptr);
typedef _RpcFreeDart = void Function(Pointer<Utf8> ptr);

class _WorkerInit {
  const _WorkerInit({
    required this.replyPort,
    required this.enableEventPolling,
    this.libraryPath,
  });

  final SendPort replyPort;
  final bool enableEventPolling;
  final String? libraryPath;
}

class _WorkerRequest {
  const _WorkerRequest({
    required this.id,
    required this.method,
    required this.paramsJson,
  });

  final int id;
  final String method;
  final String paramsJson;
}

class _WorkerReply {
  const _WorkerReply({
    required this.id,
    required this.workerIndex,
    required this.rawJson,
  });

  final int id;
  final int workerIndex;
  final String rawJson;
}

class _WorkerEventBatch {
  const _WorkerEventBatch(this.rawJson);
  final String rawJson;
}

class _WorkerFlushEvents {
  const _WorkerFlushEvents();
}

class _WorkerShutdown {
  const _WorkerShutdown([this.ackPort]);
  final SendPort? ackPort;
}

class _WorkerSlot {
  _WorkerSlot({
    required this.index,
    required this.isolate,
    required this.sendPort,
  });

  final int index;
  final Isolate isolate;
  final SendPort sendPort;
  int inFlight = 0;
}

class _TaggedWorkerInit {
  const _TaggedWorkerInit({required this.workerIndex, required this.init});

  final int workerIndex;
  final _WorkerInit init;
}

DynamicLibrary _openPrismLibrary(String? explicitPath) {
  if (explicitPath != null && explicitPath.isNotEmpty) {
    return DynamicLibrary.open(explicitPath);
  }
  final envOverride = Platform.environment['PRISM_FFI_LIB'];
  if (envOverride != null && envOverride.isNotEmpty) {
    return DynamicLibrary.open(envOverride);
  }
  if (Platform.isAndroid) {
    return DynamicLibrary.open('libprism_ffi.so');
  }

  final sep = Platform.pathSeparator;
  final exeDir = File(Platform.resolvedExecutable).parent.path;
  final cwd = Directory.current.path;
  final String libFileName;
  if (Platform.isWindows) {
    libFileName = 'prism_ffi.dll';
  } else if (Platform.isMacOS) {
    libFileName = 'libprism_ffi.dylib';
  } else {
    libFileName = 'libprism_ffi.so';
  }

  final candidates = <String>[
    '$exeDir$sep$libFileName',
    '$exeDir${sep}lib$sep$libFileName',
    '$cwd$sep..${sep}target${sep}release$sep$libFileName',
    '$cwd$sep..${sep}target${sep}debug$sep$libFileName',
    '$cwd${sep}target${sep}release$sep$libFileName',
    '$cwd${sep}target${sep}debug$sep$libFileName',
  ];
  for (final candidate in candidates) {
    if (File(candidate).existsSync()) {
      return DynamicLibrary.open(candidate);
    }
  }

  if (Platform.isWindows || Platform.isLinux || Platform.isMacOS) {
    return DynamicLibrary.open(libFileName);
  }
  return DynamicLibrary.process();
}

void _ffiWorkerEntry(_TaggedWorkerInit tagged) {
  final init = tagged.init;
  final workerIndex = tagged.workerIndex;
  final inbox = ReceivePort();
  try {
    final lib = _openPrismLibrary(init.libraryPath);
    final rpcCall = lib.lookupFunction<_RpcCallNative, _RpcCallDart>(
      'prism_rpc_call',
    );
    final rpcPoll = lib.lookupFunction<_RpcPollNative, _RpcPollDart>(
      'prism_rpc_poll_events',
    );
    final rpcFree = lib.lookupFunction<_RpcFreeNative, _RpcFreeDart>(
      'prism_rpc_free_string',
    );

    init.replyPort.send((workerIndex, inbox.sendPort));

    var eventSeq = 0;
    Timer? pollTimer;
    var closed = false;

    void pollEvents() {
      if (closed || !init.enableEventPolling) return;
      final ptr = rpcPoll(eventSeq, 64);
      if (ptr == nullptr) return;
      try {
        final raw = ptr.toDartString();
        final decoded = jsonDecode(raw);
        if (decoded is Map<String, Object?> && decoded['ok'] == true) {
          final data = decoded['data'];
          if (data is Map<String, Object?>) {
            final nextSeq = (data['next_seq'] as num?)?.toInt() ?? eventSeq;
            final events = data['events'];
            eventSeq = nextSeq;
            if (events is List && events.isNotEmpty) {
              init.replyPort.send(_WorkerEventBatch(raw));
            }
          }
        }
      } on Object {
        // Ignore transient decode issue during background poll.
      } finally {
        rpcFree(ptr);
      }
    }

    if (init.enableEventPolling) {
      pollTimer = Timer.periodic(
        const Duration(milliseconds: 140),
        (_) => pollEvents(),
      );
    }

    inbox.listen((msg) {
      if (msg is _WorkerShutdown) {
        closed = true;
        pollTimer?.cancel();
        msg.ackPort?.send(workerIndex);
        inbox.close();
        return;
      }
      if (msg is _WorkerFlushEvents) {
        pollEvents();
        return;
      }
      if (msg is _WorkerRequest) {
        final mPtr = msg.method.toNativeUtf8();
        final pPtr = msg.paramsJson.toNativeUtf8();
        Pointer<Utf8> outPtr = nullptr;
        String raw;
        try {
          outPtr = rpcCall(mPtr, pPtr);
          raw = outPtr == nullptr
              ? '{"ok":false,"error":{"code":"io","detail":"null native response"}}'
              : outPtr.toDartString();
        } on Object catch (e) {
          raw = jsonEncode({
            'ok': false,
            'error': {'code': 'io', 'detail': e.toString()},
          });
        } finally {
          malloc.free(mPtr);
          malloc.free(pPtr);
          if (outPtr != nullptr) rpcFree(outPtr);
        }
        init.replyPort.send(
          _WorkerReply(id: msg.id, workerIndex: workerIndex, rawJson: raw),
        );
        if (init.enableEventPolling) {
          pollEvents();
        }
      }
    });
  } on Object catch (e) {
    init.replyPort.send('ERR:$e');
    inbox.close();
  }
}

/// Non-blocking, multi-isolate `dart:ffi` implementation of [PrismCoreClient].
///
/// Uses a dedicated **Fast Control Isolate** (handling real-time 50ms danmaku frame
/// drains, instant request cancellation, relay telemetry, and monotonic event-ring
/// polling) paired with a **4-Isolate Concurrent I/O Pool** (least-in-flight load
/// balanced across network requests and SQLite queries) to eliminate head-of-line
/// blocking while keeping the 120Hz Flutter UI thread completely non-blocking.
class FfiPrismCoreClient implements PrismCoreClient {
  FfiPrismCoreClient._({
    required _WorkerSlot controlWorker,
    required List<_WorkerSlot> ioWorkers,
    required ReceivePort mainPort,
    required StreamSubscription<Object?> mainSub,
  }) : _controlWorker = controlWorker,
       _ioWorkers = ioWorkers,
       _mainPort = mainPort,
       _mainSub = mainSub {
    _mainSub.onData(_onWorkerMessage);
  }

  static const int _defaultIoWorkerCount = 4;

  static const Set<String> _fastControlMethods = <String>{
    'init_core',
    'core_version',
    'on_app_pause',
    'on_app_resume',
    'on_app_shutdown',
    'cancel_request',
    'cancel_all_requests',
    'poll_events',
    'resolve_live_input',
    'resolve_scene_preset',
    'danmaku_session_drain_frame',
    'danmaku_session_stats',
    'danmaku_session_last_error',
    'danmaku_session_close',
    'relay_switch_route',
    'relay_session_stats',
    'relay_is_recording',
    'relay_active_recordings',
    'is_stream_session_alive',
    'stream_session_last_error',
  };

  /// Spawns the FFI control + I/O worker pool and opens `libprism_ffi`.
  static Future<FfiPrismCoreClient> open({
    String? libraryPath,
    int ioWorkers = _defaultIoWorkerCount,
  }) async {
    final totalWorkers = 1 + ioWorkers.clamp(1, 8);
    final mainPort = ReceivePort();
    final readyPorts = <int, SendPort>{};
    final ready = Completer<void>();

    final sub = mainPort.listen((msg) {
      if (msg is (int, SendPort)) {
        readyPorts[msg.$1] = msg.$2;
        if (readyPorts.length == totalWorkers && !ready.isCompleted) {
          ready.complete();
        }
      } else if (msg is String && msg.startsWith('ERR:')) {
        if (!ready.isCompleted) {
          ready.completeError(
            AppErrorDto(code: 'io', detail: msg.substring(4)),
          );
        }
      }
    });

    final spawned = <Isolate>[];
    try {
      for (var idx = 0; idx < totalWorkers; idx++) {
        final isControl = idx == 0;
        final isolate = await Isolate.spawn(
          _ffiWorkerEntry,
          _TaggedWorkerInit(
            workerIndex: idx,
            init: _WorkerInit(
              replyPort: mainPort.sendPort,
              enableEventPolling: isControl,
              libraryPath: libraryPath,
            ),
          ),
          debugName: isControl ? 'prism-ffi-control' : 'prism-ffi-io-$idx',
        );
        spawned.add(isolate);
      }

      await ready.future.timeout(const Duration(seconds: 8));
      final controlSlot = _WorkerSlot(
        index: 0,
        isolate: spawned[0],
        sendPort: readyPorts[0]!,
      );
      final ioSlots = <_WorkerSlot>[
        for (var idx = 1; idx < totalWorkers; idx++)
          _WorkerSlot(
            index: idx,
            isolate: spawned[idx],
            sendPort: readyPorts[idx]!,
          ),
      ];

      return FfiPrismCoreClient._(
        controlWorker: controlSlot,
        ioWorkers: ioSlots,
        mainPort: mainPort,
        mainSub: sub,
      );
    } on Object {
      await sub.cancel();
      mainPort.close();
      for (final iso in spawned) {
        iso.kill(priority: Isolate.immediate);
      }
      rethrow;
    }
  }

  final _WorkerSlot _controlWorker;
  final List<_WorkerSlot> _ioWorkers;
  final ReceivePort _mainPort;
  final StreamSubscription<Object?> _mainSub;
  final StreamController<AppEventDto> _eventController =
      StreamController<AppEventDto>.broadcast();
  final Map<int, Completer<Object?>> _pending = {};
  final Map<int, List<DanmakuItem>> _danmakuBuffers = {};
  final Map<int, List<DanmakuItem>> _danmakuPriorityBuffers = {};
  final Map<int, int> _danmakuConsecutiveErrors = {};
  final Map<int, Timer> _danmakuTimers = {};
  final Map<int, bool> _danmakuDraining = {};

  int _nextId = 1;
  int _rrCursor = 0;
  bool _disposed = false;
  String? _dbPath;

  /// Persists all subsequent store RPC calls to the given SQLite WAL database path.
  void configureDatabasePath(String dbPath) {
    _dbPath = dbPath;
  }

  _WorkerSlot _selectWorker(String method) {
    if (_fastControlMethods.contains(method)) {
      return _controlWorker;
    }
    var best = _ioWorkers[_rrCursor % _ioWorkers.length];
    _rrCursor = (_rrCursor + 1) % _ioWorkers.length;
    for (final slot in _ioWorkers) {
      if (slot.inFlight < best.inFlight) {
        best = slot;
      }
    }
    return best;
  }

  void _decrementInFlight(int workerIndex) {
    if (workerIndex == 0) {
      if (_controlWorker.inFlight > 0) _controlWorker.inFlight--;
      return;
    }
    final ioIdx = workerIndex - 1;
    if (ioIdx >= 0 && ioIdx < _ioWorkers.length) {
      if (_ioWorkers[ioIdx].inFlight > 0) {
        _ioWorkers[ioIdx].inFlight--;
      }
    }
  }

  void _onWorkerMessage(Object? msg) {
    if (msg is _WorkerReply) {
      _decrementInFlight(msg.workerIndex);
      if (msg.workerIndex != 0 && !_disposed) {
        // Nudge control isolate so any events pushed into Rust EventRing by
        // this I/O RPC are delivered immediately without waiting for next tick.
        _controlWorker.sendPort.send(const _WorkerFlushEvents());
      }
      final completer = _pending.remove(msg.id);
      if (completer == null || completer.isCompleted) return;
      try {
        final decoded = jsonDecode(msg.rawJson) as Map<String, Object?>;
        if (decoded['ok'] == true) {
          completer.complete(decoded['data']);
        } else {
          final err = decoded['error'];
          if (err is Map<String, Object?>) {
            final code = err['code']?.toString() ?? 'io';
            final rawDetail = err['detail'];
            final detail = rawDetail is Map
                ? '${rawDetail['platform'] ?? ''}: ${rawDetail['message'] ?? rawDetail}'
                : (rawDetail?.toString() ?? 'unknown error');
            completer.completeError(AppErrorDto(code: code, detail: detail));
          } else {
            completer.completeError(
              const AppErrorDto(code: 'io', detail: 'unknown native error'),
            );
          }
        }
      } on Object catch (e) {
        completer.completeError(AppErrorDto(code: 'parse', detail: '$e'));
      }
      return;
    }

    if (msg is _WorkerEventBatch) {
      try {
        final decoded = jsonDecode(msg.rawJson) as Map<String, Object?>;
        final data = decoded['data'] as Map<String, Object?>?;
        final events = data?['events'] as List<Object?>? ?? const [];
        for (final entry in events) {
          if (entry is! Map<String, Object?>) continue;
          final ev = entry['event'];
          if (ev is! Map<String, Object?>) continue;
          _eventController.add(_parseAppEvent(ev));
        }
      } on Object {
        // Ignore malformed event batch.
      }
    }
  }

  Future<Object?> _call(
    String method, [
    Map<String, Object?> params = const {},
  ]) {
    if (_disposed) {
      return Future.error(
        const AppErrorDto(code: 'cancelled', detail: 'client disposed'),
      );
    }
    final id = _nextId++;
    final completer = Completer<Object?>();
    _pending[id] = completer;
    final slot = _selectWorker(method);
    slot.inFlight++;
    slot.sendPort.send(
      _WorkerRequest(id: id, method: method, paramsJson: jsonEncode(params)),
    );
    return completer.future;
  }

  Map<String, Object?> _policyJson(ContentFilterPolicy? policy) {
    final p = policy ?? const ContentFilterPolicy();
    return {
      'allow_mature': p.allowMature,
      'allow_nsfw': p.allowNsfw,
      'blur_nsfw_thumbnails': p.blurNsfwThumbnails,
      'tv_safe_lock': p.tvSafeLock,
    };
  }

  ContentFilterPolicy _parsePolicy(Map<String, Object?>? map) {
    if (map == null) return const ContentFilterPolicy();
    return ContentFilterPolicy(
      allowMature: map['allow_mature'] as bool? ?? true,
      allowNsfw: map['allow_nsfw'] as bool? ?? false,
      blurNsfwThumbnails: map['blur_nsfw_thumbnails'] as bool? ?? true,
      tvSafeLock: map['tv_safe_lock'] as bool? ?? true,
    );
  }

  ContentDomainKind _parseDomain(Object? raw) {
    if (raw is Map<String, Object?>) {
      return switch (raw['kind']?.toString()) {
        'travel_outdoor' => ContentDomainKind.travelOutdoor,
        'music_performance' => ContentDomainKind.musicPerformance,
        'dance_stage' => ContentDomainKind.danceStage,
        'gaming_esports' => ContentDomainKind.gamingEsports,
        'talk_podcast' => ContentDomainKind.talkPodcast,
        'live_tv' => ContentDomainKind.liveTv,
        'slow_live' => ContentDomainKind.slowLive,
        _ => ContentDomainKind.custom,
      };
    }
    return ContentDomainKind.custom;
  }

  Map<String, Object?> _domainJson(ContentDomainKind domain) =>
      switch (domain) {
        ContentDomainKind.travelOutdoor => {'kind': 'travel_outdoor'},
        ContentDomainKind.musicPerformance => {'kind': 'music_performance'},
        ContentDomainKind.danceStage => {'kind': 'dance_stage'},
        ContentDomainKind.gamingEsports => {'kind': 'gaming_esports'},
        ContentDomainKind.talkPodcast => {'kind': 'talk_podcast'},
        ContentDomainKind.liveTv => {'kind': 'live_tv'},
        ContentDomainKind.slowLive => {'kind': 'slow_live'},
        ContentDomainKind.custom => {'kind': 'custom', 'value': 'general'},
      };

  AspectProfile _parseAspect(Object? raw) => switch (raw?.toString()) {
    'landscape16x9' || 'ultrawide' => AspectProfile.landscape16x9,
    'portrait9x16' => AspectProfile.portrait9x16,
    'audio_only' => AspectProfile.audioOnly,
    _ => AspectProfile.auto,
  };

  String _aspectJson(AspectProfile aspect) => switch (aspect) {
    AspectProfile.landscape16x9 => 'landscape16x9',
    AspectProfile.portrait9x16 => 'portrait9x16',
    AspectProfile.audioOnly => 'audio_only',
    AspectProfile.auto => 'auto',
  };

  ContentRating _parseRating(Object? raw) => switch (raw?.toString()) {
    'mature' => ContentRating.mature,
    'nsfw' => ContentRating.nsfw,
    _ => ContentRating.general,
  };

  String _ratingJson(ContentRating r) => switch (r) {
    ContentRating.general => 'general',
    ContentRating.mature => 'mature',
    ContentRating.nsfw => 'nsfw',
  };

  AuthSessionStatus _parseAuthStatus(Object? raw) => switch (raw?.toString()) {
    'valid' => AuthSessionStatus.valid,
    'expiring_soon' => AuthSessionStatus.expiringSoon,
    'expired' => AuthSessionStatus.expired,
    _ => AuthSessionStatus.missing,
  };

  AppEventDto _parseAppEvent(Map<String, Object?> ev) {
    final kind = ev['kind']?.toString() ?? 'unknown';
    final rawPayload = ev['payload'];
    final payload = rawPayload is Map<String, Object?>
        ? rawPayload
        : const <String, Object?>{};
    ProgressEventDto? progress;
    if (kind == 'task_progress') {
      progress = ProgressEventDto(
        taskId: payload['task_id']?.toString() ?? '',
        stage: payload['stage']?.toString() ?? '',
        current: (payload['current'] as num?)?.toInt() ?? 0,
        total: (payload['total'] as num?)?.toInt() ?? 0,
        message: payload['message']?.toString() ?? '',
        done: payload['done'] as bool? ?? false,
      );
    }
    return AppEventDto(kind: kind, payload: payload, progress: progress);
  }

  MutationAckDto _parseAck(Object? raw) {
    final m = raw as Map<String, Object?>;
    return MutationAckDto(
      id: m['id']?.toString() ?? '',
      ok: m['ok'] as bool? ?? false,
      updatedAtMs: (m['updated_at_ms'] as num?)?.toInt() ?? 0,
    );
  }

  RoomSummary _parseRoom(Map<String, Object?> m) {
    final rawTags = m['tags'] as List<Object?>? ?? const [];
    final rawMeta = m['metadata'] as Map<String, Object?>? ?? const {};
    return RoomSummary(
      platformId: m['platform_id']?.toString() ?? '',
      roomId: m['room_id']?.toString() ?? '',
      title: m['title']?.toString() ?? '',
      creatorName: m['creator_name']?.toString() ?? '',
      isLive: m['is_live'] as bool? ?? false,
      coverUrl: normalizeCoverUrl(m['cover_url']?.toString()),
      domain: _parseDomain(m['domain']),
      aspect: _parseAspect(m['aspect']),
      contentRating: _parseRating(m['content_rating']),
      language: m['language']?.toString(),
      tags: rawTags.map((e) => e.toString()).toList(),
      metadata: rawMeta.map((k, v) => MapEntry(k, v?.toString() ?? '')),
    );
  }

  LiveRoomPageDto _parseRoomPage(Object? raw) {
    final m = raw as Map<String, Object?>;
    final rooms = (m['rooms'] as List<Object?>? ?? const [])
        .whereType<Map<String, Object?>>()
        .map(_parseRoom)
        .toList();
    return LiveRoomPageDto(
      rooms: rooms,
      hasMore: m['has_more'] as bool? ?? false,
    );
  }

  PlayResolutionDto _parseResolution(Map<String, Object?> m) {
    final quals = (m['qualities'] as List<Object?>? ?? const [])
        .whereType<Map<String, Object?>>()
        .map(
          (q) => PlayQualityDto(
            id: q['id']?.toString() ?? '',
            label: q['label']?.toString() ?? '',
            sortOrder: (q['sort_order'] as num?)?.toInt() ?? 0,
            codec: q['codec']?.toString(),
          ),
        )
        .toList();
    final lines = (m['lines'] as List<Object?>? ?? const [])
        .whereType<Map<String, Object?>>()
        .map((l) {
          final rawHdrs = l['headers'] as Map<String, Object?>? ?? const {};
          return PlayLineDto(
            lineId: l['line_id']?.toString() ?? '',
            url: l['url']?.toString() ?? '',
            format: l['format']?.toString() ?? 'hls',
            codec: l['codec']?.toString(),
            headers: rawHdrs.map((k, v) => MapEntry(k, v?.toString() ?? '')),
            expiresAtMs: (l['expires_at_ms'] as num?)?.toInt(),
          );
        })
        .toList();
    return PlayResolutionDto(
      platformId: m['platform_id']?.toString() ?? '',
      roomId: m['room_id']?.toString() ?? '',
      appliedQualityId: m['applied_quality_id']?.toString() ?? '',
      qualities: quals,
      lines: lines,
    );
  }

  AuthLoginSpecDto? _parseLoginSpec(Object? raw) {
    if (raw is! Map<String, Object?>) return null;
    return AuthLoginSpecDto(
      platformId: raw['platform_id']?.toString() ?? '',
      loginUrl: raw['login_url']?.toString() ?? '',
      cookieDomains: (raw['cookie_domains'] as List<Object?>? ?? const [])
          .map((e) => e.toString())
          .toList(),
      requiredCookieNames:
          (raw['required_cookie_names'] as List<Object?>? ?? const [])
              .map((e) => e.toString())
              .toList(),
      successUrlHints: (raw['success_url_hints'] as List<Object?>? ?? const [])
          .map((e) => e.toString())
          .toList(),
      userAgent: raw['user_agent']?.toString() ?? '',
      privateModeRequired: raw['private_mode_required'] as bool? ?? false,
    );
  }

  List<DanmakuItem> _parseDanmakuList(Object? raw) {
    if (raw is! List<Object?>) return const [];
    return raw.whereType<Map<String, Object?>>().map((e) {
      final rgb = (e['color_rgb'] as num?)?.toInt() ?? 0xFFFFFF;
      final kind = e['kind']?.toString() ?? 'chat';
      return DanmakuItem(
        id: (e['id'] as num?)?.toInt() ?? 0,
        text: e['text']?.toString() ?? '',
        sender: e['sender']?.toString() ?? '',
        kind: kind,
        repeatCount: (e['repeat_count'] as num?)?.toInt() ?? 1,
        timestampMs: (e['timestamp_ms'] as num?)?.toInt() ?? 0,
        color: Color(0xFF000000 | (rgb & 0xFFFFFF)),
        isPriority:
            kind == 'super_chat' || kind == 'highlight' || kind == 'gift',
      );
    }).toList();
  }

  void _startDanmakuPump(int sessionId) {
    _danmakuBuffers.putIfAbsent(sessionId, () => <DanmakuItem>[]);
    _danmakuPriorityBuffers.putIfAbsent(sessionId, () => <DanmakuItem>[]);
    _danmakuConsecutiveErrors[sessionId] = 0;
    _danmakuTimers[sessionId]?.cancel();
    _danmakuTimers[sessionId] = Timer.periodic(
      const Duration(milliseconds: 50),
      (_) async {
        if (_disposed || _danmakuDraining[sessionId] == true) return;
        final buf = _danmakuBuffers[sessionId];
        final prioBuf = _danmakuPriorityBuffers[sessionId];
        if (buf == null || prioBuf == null) return;
        _danmakuDraining[sessionId] = true;
        try {
          final raw = await _call('danmaku_session_drain_frame', {
            'session_id': sessionId,
            'max_batch': 24,
          });
          _danmakuConsecutiveErrors[sessionId] = 0;
          final items = _parseDanmakuList(raw);
          if (items.isNotEmpty) {
            for (final item in items) {
              if (item.isPriority) {
                prioBuf.add(item);
              } else {
                buf.add(item);
              }
            }
            if (prioBuf.length > 64) {
              prioBuf.removeRange(0, prioBuf.length - 64);
            }
            if (buf.length > 220) {
              buf.removeRange(0, buf.length - 220);
            }
          }
        } on Object {
          final errs = (_danmakuConsecutiveErrors[sessionId] ?? 0) + 1;
          _danmakuConsecutiveErrors[sessionId] = errs;
          if (errs >= 4) {
            _danmakuTimers.remove(sessionId)?.cancel();
          }
        } finally {
          _danmakuDraining[sessionId] = false;
        }
      },
    );
  }

  PageCursorDto? _parseCursor(Object? raw) {
    if (raw is! Map<String, Object?>) return null;
    return PageCursorDto(
      sortTsMs: (raw['sort_ts_ms'] as num?)?.toInt() ?? 0,
      tieId: raw['tie_id']?.toString() ?? '',
    );
  }

  Map<String, Object?>? _cursorJson(PageCursorDto? c) =>
      c == null ? null : {'sort_ts_ms': c.sortTsMs, 'tie_id': c.tieId};

  EpgProgrammeDto? _parseEpgProgramme(Object? raw) {
    if (raw is! Map<String, Object?>) return null;
    return EpgProgrammeDto(
      channelId: raw['channel_id']?.toString() ?? '',
      title: raw['title']?.toString() ?? '',
      description: raw['description']?.toString(),
      startKey: (raw['start_key'] as num?)?.toInt() ?? 0,
      stopKey: (raw['stop_key'] as num?)?.toInt() ?? 0,
    );
  }

  // --- Lifecycle & Event Bus ---

  @override
  Future<String> initCore() async => (await _call('init_core')).toString();

  @override
  Future<void> onAppPause() async => _call('on_app_pause');

  @override
  Future<void> onAppResume() async => _call('on_app_resume');

  @override
  Future<MutationAckDto> onAppShutdown() async =>
      _parseAck(await _call('on_app_shutdown'));

  @override
  Stream<AppEventDto> events() => _eventController.stream;

  @override
  Future<bool> cancelRequest(String requestId) async =>
      (await _call('cancel_request', {'request_id': requestId})) as bool? ??
      false;

  @override
  Future<int> cancelAllRequests() async =>
      ((await _call('cancel_all_requests')) as num?)?.toInt() ?? 0;

  @override
  Future<MutationAckDto> setNetworkProxy(
    String? defaultProxy, {
    String routingMode = 'smart_split',
  }) async => _parseAck(
    await _call('set_network_proxy', {
      'default_proxy': defaultProxy,
      'routing_mode': routingMode,
    }),
  );

  @override
  Future<List<LocalProxyCandidateDto>> probeLocalProxies() async {
    final raw =
        await _call('probe_local_proxies') as List<Object?>? ?? const [];
    return raw
        .whereType<Map<String, Object?>>()
        .map(
          (m) => LocalProxyCandidateDto(
            name: m['name']?.toString() ?? '',
            scheme: m['scheme']?.toString() ?? 'http',
            host: m['host']?.toString() ?? '127.0.0.1',
            port: (m['port'] as num?)?.toInt() ?? 0,
            proxyUrl: m['proxy_url']?.toString() ?? '',
            rttMs: (m['rtt_ms'] as num?)?.toInt() ?? 0,
            clashApiUrl: m['clash_api_url']?.toString(),
          ),
        )
        .toList();
  }

  @override
  Future<List<ProxySubscriptionNodeDto>> parseProxySubscription(
    String raw,
  ) async {
    final res =
        await _call('parse_proxy_subscription', {'raw': raw})
            as List<Object?>? ??
        const [];
    return _parseProxyNodes(res);
  }

  @override
  Future<List<ProxySubscriptionNodeDto>> fetchProxySubscription(
    String url, {
    String? requestId,
  }) async {
    final res =
        await _call('fetch_proxy_subscription', {
              'url': url,
              if (requestId != null) 'request_id': requestId,
            })
            as List<Object?>? ??
        const [];
    return _parseProxyNodes(res);
  }

  @override
  Future<List<ProxySubscriptionNodeDto>> probeProxyNodes(
    List<ProxySubscriptionNodeDto> nodes, {
    int timeoutMs = 1800,
  }) async {
    final res =
        await _call('probe_proxy_nodes', {
              'nodes': nodes.map((n) => n.toJson()).toList(),
              'timeout_ms': timeoutMs,
            })
            as List<Object?>? ??
        const [];
    return _parseProxyNodes(res);
  }

  List<ProxySubscriptionNodeDto> _parseProxyNodes(List<Object?> raw) {
    return raw
        .whereType<Map<String, Object?>>()
        .map(
          (m) => ProxySubscriptionNodeDto(
            name: m['name']?.toString() ?? '',
            protocol: m['protocol']?.toString() ?? 'proxy',
            host: m['host']?.toString() ?? '',
            port: (m['port'] as num?)?.toInt() ?? 0,
            rawUri: m['raw_uri']?.toString() ?? '',
            rttMs: (m['rtt_ms'] as num?)?.toInt(),
          ),
        )
        .toList();
  }

  // --- Discovery, Batch Probe & Scene Presets ---

  @override
  Future<List<PlatformSummary>> listPlatforms() async {
    final raw = await _call('list_platforms') as List<Object?>? ?? const [];
    return raw
        .whereType<Map<String, Object?>>()
        .map(
          (m) => PlatformSummary(
            id: m['id']?.toString() ?? '',
            name: m['name']?.toString() ?? '',
          ),
        )
        .toList();
  }

  @override
  Future<LiveRoomPageDto> fetchPopular(
    String platformId, {
    int page = 1,
    int pageSize = 20,
    bool includePrivate = false,
    String? requestId,
  }) async {
    final raw = await _call('fetch_popular', {
      'request_id': requestId,
      'platform_id': platformId,
      'page': page,
      'page_size': pageSize,
      'include_private': includePrivate,
    });
    return _parseRoomPage(raw);
  }

  @override
  Future<LiveRoomPageDto> searchRooms(
    String platformId,
    String keyword, {
    int page = 1,
    bool includePrivate = false,
    String? requestId,
  }) async {
    final raw = await _call('search_rooms', {
      'request_id': requestId,
      'platform_id': platformId,
      'keyword': keyword,
      'page': page,
      'include_private': includePrivate,
    });
    return _parseRoomPage(raw);
  }

  @override
  Future<LiveRoomPageDto> searchAllPlatforms(
    String keyword, {
    List<String> platforms = const [],
    int page = 1,
    bool includePrivate = false,
    int maxConcurrency = 4,
    String? requestId,
  }) async {
    final raw = await _call('search_all_platforms', {
      'request_id': requestId,
      'keyword': keyword,
      'platforms': platforms,
      'page': page,
      'include_private': includePrivate,
      'max_concurrency': maxConcurrency,
    });
    return _parseRoomPage(raw);
  }

  @override
  Future<RoomSummary> fetchRoomDetail(
    String platformId,
    String roomId, {
    bool includePrivate = false,
    bool isTvMode = false,
    String? requestId,
  }) async {
    final raw = await _call('fetch_room_detail', {
      'request_id': requestId,
      'platform_id': platformId,
      'room_id': roomId,
      'include_private': includePrivate,
      'is_tv_mode': isTvMode,
    });
    return _parseRoom(raw as Map<String, Object?>);
  }

  @override
  Future<List<LiveStatusSnapshotDto>> checkLiveBatch(
    List<FollowRefDto> targets, {
    int maxConcurrency = 4,
    String? requestId,
  }) async {
    final raw =
        await _call('check_live_batch', {
              'request_id': requestId,
              'max_concurrency': maxConcurrency,
              'targets': targets
                  .map(
                    (t) => {'platform_id': t.platformId, 'room_id': t.roomId},
                  )
                  .toList(),
            })
            as List<Object?>? ??
        const [];
    return raw.whereType<Map<String, Object?>>().map((m) {
      final errMap = m['error'] as Map<String, Object?>?;
      return LiveStatusSnapshotDto(
        platformId: m['platform_id']?.toString() ?? '',
        roomId: m['room_id']?.toString() ?? '',
        isLive: m['is_live'] as bool? ?? false,
        title: m['title']?.toString() ?? '',
        creatorName: m['creator_name']?.toString() ?? '',
        viewerCount: (m['viewer_count'] as num?)?.toInt() ?? 0,
        coverUrl: normalizeCoverUrl(m['cover_url']?.toString()),
        checkedAtMs: (m['checked_at_ms'] as num?)?.toInt() ?? 0,
        error: errMap == null
            ? null
            : AppErrorDto(
                code: errMap['code']?.toString() ?? 'io',
                detail: errMap['detail']?.toString() ?? '',
              ),
      );
    }).toList();
  }

  @override
  Future<Map<String, Object?>> resolveScenePreset(
    String category, {
    List<String> tags = const [],
    AspectProfile aspect = AspectProfile.auto,
  }) async {
    final raw = await _call('resolve_scene_preset', {
      'category': category,
      'tags': tags,
      'aspect': _aspectJson(aspect),
    });
    return (raw as Map<String, Object?>?) ?? const {};
  }

  // --- Spaces & Content Filter Policy ---

  @override
  Future<List<SpaceCollectionDto>> listSpaces({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final raw =
        await _call('list_spaces', {
              'db_path': _dbPath,
              'policy': _policyJson(policy),
              'is_tv_mode': isTvMode,
            })
            as List<Object?>? ??
        const [];
    return raw.whereType<Map<String, Object?>>().map((m) {
      final doms = (m['domains'] as List<Object?>? ?? const [])
          .map(_parseDomain)
          .toList();
      final pins = (m['pinned_room_keys'] as List<Object?>? ?? const [])
          .map((e) => e.toString())
          .toList();
      return SpaceCollectionDto(
        id: m['id']?.toString() ?? '',
        name: m['name']?.toString() ?? '',
        icon: m['icon']?.toString() ?? 'sparkles',
        domains: doms,
        pinnedRoomKeys: pins,
        requiresNsfwOptIn: m['requires_nsfw_opt_in'] as bool? ?? false,
      );
    }).toList();
  }

  @override
  Future<MutationAckDto> upsertSpace(
    SpaceCollectionDto space, {
    int sortOrder = 0,
  }) async => _parseAck(
    await _call('upsert_space', {
      'db_path': _dbPath,
      'sort_order': sortOrder,
      'space': {
        'id': space.id,
        'name': space.name,
        'icon': space.icon,
        'domains': space.domains.map(_domainJson).toList(),
        'pinned_room_keys': space.pinnedRoomKeys,
        'requires_nsfw_opt_in': space.requiresNsfwOptIn,
      },
    }),
  );

  @override
  Future<MutationAckDto> deleteSpace(String id) async =>
      _parseAck(await _call('delete_space', {'db_path': _dbPath, 'id': id}));

  @override
  Future<ContentFilterPolicy> getContentFilterPolicy() async {
    final raw = await _call('get_content_filter_policy', {'db_path': _dbPath});
    return _parsePolicy(raw as Map<String, Object?>?);
  }

  @override
  Future<MutationAckDto> setContentFilterPolicy(
    ContentFilterPolicy policy,
  ) async => _parseAck(
    await _call('set_content_filter_policy', {
      'db_path': _dbPath,
      'policy': _policyJson(policy),
    }),
  );

  // --- Follows & History ---

  @override
  Future<CursorPageDto<FollowSummaryDto>> listFollowsSummaryPage({
    String? customSpaceId,
    PageCursorDto? cursor,
    int limit = 30,
    bool includePrivate = false,
    bool isTvMode = false,
  }) async {
    final raw =
        await _call('list_follows_summary_page', {
              'db_path': _dbPath,
              'policy': _policyJson(
                ContentFilterPolicy(allowNsfw: includePrivate),
              ),
              'is_tv_mode': isTvMode,
              'custom_space_id': customSpaceId,
              'cursor': _cursorJson(cursor),
              'limit': limit,
            })
            as Map<String, Object?>;
    final items = (raw['items'] as List<Object?>? ?? const [])
        .whereType<Map<String, Object?>>()
        .map(
          (m) => FollowSummaryDto(
            platformId: m['platform_id']?.toString() ?? '',
            roomId: m['room_id']?.toString() ?? '',
            creatorName: m['creator_name']?.toString() ?? '',
            title: m['title']?.toString() ?? '',
            coverUrl: normalizeCoverUrl(m['cover_url']?.toString()),
            domain: _parseDomain(m['domain']),
            aspect: _parseAspect(m['aspect']),
            contentRating: _parseRating(m['content_rating']),
            customSpaceId: m['custom_space_id']?.toString(),
            followedAtMs: (m['followed_at_ms'] as num?)?.toInt() ?? 0,
          ),
        )
        .toList();
    return CursorPageDto(
      items: items,
      nextCursor: _parseCursor(raw['next_cursor']),
      hasMore: raw['has_more'] as bool? ?? false,
    );
  }

  @override
  Future<MutationAckDto> upsertFollow(
    FollowSummaryDto follow, {
    ContentDomainKind? domain,
    AspectProfile? aspect,
    ContentRating? contentRating,
  }) async {
    final effDomain = domain ?? follow.domain;
    final effAspect = aspect ?? follow.aspect;
    final effRating = contentRating ?? follow.contentRating;
    final normCover = normalizeCoverUrl(follow.coverUrl);
    return _parseAck(
      await _call('upsert_follow', {
        'db_path': _dbPath,
        'record': {
          'platform_id': follow.platformId,
          'room_id': follow.roomId,
          'creator_name': follow.creatorName,
          'title': follow.title,
          'domain': _domainJson(effDomain),
          'aspect': _aspectJson(effAspect),
          'language': null,
          'content_rating': _ratingJson(effRating),
          'custom_space_id': follow.customSpaceId,
          'metadata': normCover != null
              ? <String, String>{'cover_url': normCover}
              : const <String, String>{},
          'followed_at_ms': follow.followedAtMs,
        },
      }),
    );
  }

  @override
  Future<MutationAckDto> removeFollow(String platformId, String roomId) async =>
      _parseAck(
        await _call('remove_follow', {
          'db_path': _dbPath,
          'platform_id': platformId,
          'room_id': roomId,
        }),
      );

  @override
  Future<MutationAckDto> moveFollowsToSpace(
    List<FollowRefDto> targets,
    String? customSpaceId,
  ) async => _parseAck(
    await _call('move_follows_to_space', {
      'db_path': _dbPath,
      'targets': targets
          .map((t) => {'platform_id': t.platformId, 'room_id': t.roomId})
          .toList(),
      'custom_space_id': customSpaceId,
    }),
  );

  @override
  Future<MutationAckDto> recordHistory(WatchHistoryEntryDto entry) async =>
      _parseAck(
        await _call('record_history', {
          'db_path': _dbPath,
          'entry': {
            'id': entry.id,
            'platform_id': entry.platformId,
            'room_id': entry.roomId,
            'title': entry.title,
            'creator_name': entry.creatorName,
            'watched_at_ms': entry.watchedAtMs,
            'duration_secs': entry.durationSecs,
          },
        }),
      );

  @override
  Future<CursorPageDto<WatchHistoryEntryDto>> listHistoryPage({
    PageCursorDto? cursor,
    int limit = 30,
  }) async {
    final raw =
        await _call('list_history_page', {
              'db_path': _dbPath,
              'cursor': _cursorJson(cursor),
              'limit': limit,
            })
            as Map<String, Object?>;
    final items = (raw['items'] as List<Object?>? ?? const [])
        .whereType<Map<String, Object?>>()
        .map(
          (m) => WatchHistoryEntryDto(
            id: m['id']?.toString() ?? '',
            platformId: m['platform_id']?.toString() ?? '',
            roomId: m['room_id']?.toString() ?? '',
            title: m['title']?.toString() ?? '',
            creatorName: m['creator_name']?.toString() ?? '',
            watchedAtMs: (m['watched_at_ms'] as num?)?.toInt() ?? 0,
            durationSecs: (m['duration_secs'] as num?)?.toInt() ?? 0,
          ),
        )
        .toList();
    return CursorPageDto(
      items: items,
      nextCursor: _parseCursor(raw['next_cursor']),
      hasMore: raw['has_more'] as bool? ?? false,
    );
  }

  @override
  Future<MutationAckDto> deleteHistory(String id) async =>
      _parseAck(await _call('delete_history', {'db_path': _dbPath, 'id': id}));

  @override
  Future<MutationAckDto> clearHistory() async =>
      _parseAck(await _call('clear_history', {'db_path': _dbPath}));

  @override
  Future<String> exportFollowsJson({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async => (await _call('export_follows_json', {
    'db_path': _dbPath,
    'policy': _policyJson(policy),
    'is_tv_mode': isTvMode,
  })).toString();

  @override
  Future<String> exportBackupBundleJson({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    Map<String, Object?>? clientPreferences,
  }) async {
    final raw =
        await _call('export_backup_bundle', {
              'db_path': _dbPath,
              'policy': _policyJson(policy),
              'is_tv_mode': isTvMode,
              if (clientPreferences != null)
                'client_preferences': clientPreferences,
            })
            as Map<String, Object?>;
    return raw['json']?.toString() ?? '{}';
  }

  @override
  Future<BackupImportSummaryDto> importBackupBundleJson(
    String rawJson, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final raw =
        await _call('import_backup_bundle', {
              'db_path': _dbPath,
              'raw_json': rawJson,
              'policy': _policyJson(policy),
              'is_tv_mode': isTvMode,
            })
            as Map<String, Object?>;
    final rawPrefs = raw['client_preferences'];
    return BackupImportSummaryDto(
      spacesImported: (raw['spaces_imported'] as num?)?.toInt() ?? 0,
      followsImported: (raw['follows_imported'] as num?)?.toInt() ?? 0,
      iptvImported: (raw['iptv_imported'] as num?)?.toInt() ?? 0,
      settingsImported: (raw['settings_imported'] as num?)?.toInt() ?? 0,
      clientPreferences: rawPrefs is Map
          ? rawPrefs.map((k, v) => MapEntry(k.toString(), v))
          : null,
    );
  }

  @override
  Future<({int imported, int skipped})> importV5FollowsJson(
    String jsonPayload, {
    String? dbPath,
  }) async {
    final raw =
        await _call('import_v5_follows_json', {
              'db_path': dbPath ?? _dbPath,
              'json_payload': jsonPayload,
            })
            as Map<String, Object?>;
    return (
      imported: (raw['imported'] as num?)?.toInt() ?? 0,
      skipped: (raw['skipped'] as num?)?.toInt() ?? 0,
    );
  }

  @override
  Future<({int imported, int skipped})> importV5FollowsChannel(
    String jsonPayload, {
    String taskId = 'import_v5',
    String? requestId,
  }) async {
    final raw =
        await _call('import_v5_follows_channel', {
              'request_id': requestId,
              'db_path': _dbPath,
              'json_payload': jsonPayload,
              'task_id': taskId,
            })
            as Map<String, Object?>;
    return (
      imported: (raw['imported'] as num?)?.toInt() ?? 0,
      skipped: (raw['skipped'] as num?)?.toInt() ?? 0,
    );
  }

  // --- IPTV & EPG ---

  @override
  Future<List<IptvSubscriptionDto>> listIptvSubscriptions({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final raw =
        await _call('list_iptv_subscriptions', {
              'db_path': _dbPath,
              'policy': _policyJson(policy),
              'is_tv_mode': isTvMode,
            })
            as List<Object?>? ??
        const [];
    return raw
        .whereType<Map<String, Object?>>()
        .map(
          (m) => IptvSubscriptionDto(
            id: m['id']?.toString() ?? '',
            name: m['name']?.toString() ?? '',
            m3uUrl: m['m3u_url']?.toString() ?? '',
            epgUrl: m['epg_url']?.toString() ?? '',
            contentRating: _parseRating(m['content_rating']),
            updatedAtMs: (m['updated_at_ms'] as num?)?.toInt() ?? 0,
          ),
        )
        .toList();
  }

  @override
  Future<MutationAckDto> upsertIptvSubscription(
    IptvSubscriptionDto subscription,
  ) async => _parseAck(
    await _call('upsert_iptv_subscription', {
      'db_path': _dbPath,
      'subscription': {
        'id': subscription.id,
        'name': subscription.name,
        'm3u_url': subscription.m3uUrl,
        'epg_url': subscription.epgUrl,
        'content_rating': _ratingJson(subscription.contentRating),
        'updated_at_ms': subscription.updatedAtMs,
      },
    }),
  );

  @override
  Future<MutationAckDto> deleteIptvSubscription(String id) async => _parseAck(
    await _call('delete_iptv_subscription', {'db_path': _dbPath, 'id': id}),
  );

  IptvChannelDto _parseIptvChannel(Map<String, Object?> m) => IptvChannelDto(
    id: m['id']?.toString() ?? '',
    name: m['name']?.toString() ?? '',
    group: m['group']?.toString() ?? '',
    streamUrl: m['stream_url']?.toString() ?? '',
    tvgId: m['tvg_id']?.toString(),
    logoUrl: normalizeCoverUrl(m['logo_url']?.toString()),
    contentRating: _parseRating(m['content_rating']),
  );

  @override
  Future<IptvFetchResultDto> fetchIptvM3u(
    String url, {
    String? etag,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    String? requestId,
  }) async {
    final raw =
        await _call('fetch_iptv_m3u', {
              'request_id': requestId,
              'url': url,
              'etag': etag,
              'policy': _policyJson(policy),
              'is_tv_mode': isTvMode,
            })
            as Map<String, Object?>;
    final channels = (raw['channels'] as List<Object?>? ?? const [])
        .whereType<Map<String, Object?>>()
        .map(_parseIptvChannel)
        .toList();
    final epgUrls = (raw['epg_urls'] as List<Object?>? ?? const [])
        .map((e) => e?.toString().trim() ?? '')
        .where((s) => s.isNotEmpty)
        .toList();
    return IptvFetchResultDto(
      notModified: raw['not_modified'] as bool? ?? false,
      etag: raw['etag']?.toString(),
      channels: channels,
      epgUrls: epgUrls,
    );
  }

  @override
  Future<List<EpgNowNextEntryDto>> fetchIptvEpg(
    String url,
    List<String> channelIds,
    int nowKey, {
    String? requestId,
  }) async {
    final raw =
        await _call('fetch_iptv_epg', {
              'request_id': requestId,
              'url': url,
              'channel_ids': channelIds,
              'now_key': nowKey,
            })
            as List<Object?>? ??
        const [];
    return raw
        .whereType<Map<String, Object?>>()
        .map(
          (m) => EpgNowNextEntryDto(
            channelId: m['channel_id']?.toString() ?? '',
            now: _parseEpgProgramme(m['now']),
            next: _parseEpgProgramme(m['next']),
          ),
        )
        .toList();
  }

  @override
  Future<List<IptvChannelDto>> parseM3uFiltered(
    String content, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final raw =
        await _call('parse_m3u_filtered', {
              'content': content,
              'policy': _policyJson(policy),
              'is_tv_mode': isTvMode,
            })
            as List<Object?>? ??
        const [];
    return raw
        .whereType<Map<String, Object?>>()
        .map(_parseIptvChannel)
        .toList();
  }

  @override
  Future<({List<IptvChannelDto> channels, List<String> epgUrls})>
  parseM3uPlaylistFiltered(
    String content, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final raw =
        await _call('parse_m3u_playlist_filtered', {
              'content': content,
              'policy': _policyJson(policy),
              'is_tv_mode': isTvMode,
            })
            as Map<String, Object?>;
    final channels = (raw['channels'] as List<Object?>? ?? const [])
        .whereType<Map<String, Object?>>()
        .map(_parseIptvChannel)
        .toList();
    final epgUrls = (raw['epg_urls'] as List<Object?>? ?? const [])
        .map((e) => e?.toString().trim() ?? '')
        .where((s) => s.isNotEmpty)
        .toList();
    return (channels: channels, epgUrls: epgUrls);
  }

  @override
  Future<({EpgProgrammeDto? now, EpgProgrammeDto? next})> parseXmltvNowNext(
    String xml,
    String channelId,
    int nowKey,
  ) async {
    final raw =
        await _call('parse_xmltv_now_next', {
              'xml': xml,
              'channel_id': channelId,
              'now_key': nowKey,
            })
            as Map<String, Object?>;
    return (
      now: _parseEpgProgramme(raw['now']),
      next: _parseEpgProgramme(raw['next']),
    );
  }

  // --- Plugins ---

  PluginRecordDto _parsePluginRecord(Map<String, Object?> m) {
    final manifestJson = m['manifest_json']?.toString() ?? '';
    AuthLoginSpecDto? authSpec;
    if (manifestJson.isNotEmpty) {
      try {
        final decoded = jsonDecode(manifestJson);
        if (decoded is Map<String, Object?>) {
          authSpec = _parseLoginSpec(decoded['auth_spec']);
        }
      } on Object {
        // Ignore malformed optional manifest preview.
      }
    }
    return PluginRecordDto(
      id: m['id']?.toString() ?? '',
      name: m['name']?.toString() ?? '',
      version: m['version']?.toString() ?? '',
      sha256Hex: m['sha256_hex']?.toString() ?? '',
      enabled: m['enabled'] as bool? ?? false,
      sourceUrl: m['source_url']?.toString(),
      contentRating: _parseRating(m['content_rating']?.toString()),
      manifestJson: manifestJson,
      scriptSource: m['script_source']?.toString() ?? '',
      authSpec: authSpec,
      updatedAtMs: (m['updated_at_ms'] as num?)?.toInt() ?? 0,
    );
  }

  @override
  Future<List<PluginRecordDto>> listPlugins({
    bool includePrivate = false,
    bool isTvMode = false,
  }) async {
    final raw =
        await _call('list_plugins', {
              'db_path': _dbPath,
              'policy': _policyJson(
                ContentFilterPolicy(allowNsfw: includePrivate),
              ),
              'is_tv_mode': isTvMode,
            })
            as List<Object?>? ??
        const [];
    return raw
        .whereType<Map<String, Object?>>()
        .map(_parsePluginRecord)
        .toList();
  }

  @override
  Future<List<PluginRecordDto>> loadPluginsFromStore({
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final raw =
        await _call('load_plugins_from_store', {
              'db_path': _dbPath,
              'policy': _policyJson(policy ?? const ContentFilterPolicy()),
              'is_tv_mode': isTvMode,
            })
            as List<Object?>? ??
        const [];
    return raw
        .whereType<Map<String, Object?>>()
        .map(_parsePluginRecord)
        .toList();
  }

  @override
  Future<PluginRecordDto> installPluginBundle(
    String manifestJson,
    Uint8List scriptBytes, {
    List<String> trustedPubkeysHex = const [],
    bool allowUnsignedLocalDev = false,
    String? sourceUrl,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async {
    final raw =
        await _call('install_plugin_bundle', {
              'db_path': _dbPath,
              'manifest_json': manifestJson,
              'script_base64': base64Encode(scriptBytes),
              'trusted_pubkeys_hex': trustedPubkeysHex,
              'allow_unsigned_local_dev': allowUnsignedLocalDev,
              'source_url': sourceUrl,
              'policy': _policyJson(policy ?? const ContentFilterPolicy()),
              'is_tv_mode': isTvMode,
            })
            as Map<String, Object?>;
    return _parsePluginRecord(raw);
  }

  @override
  Future<MutationAckDto> upsertPlugin(
    PluginRecordDto plugin, {
    ContentRating contentRating = ContentRating.general,
  }) async => _parseAck(
    await _call('upsert_plugin', {
      'db_path': _dbPath,
      'plugin': {
        'id': plugin.id,
        'name': plugin.name,
        'version': plugin.version,
        'sha256_hex': plugin.sha256Hex,
        'enabled': plugin.enabled,
        'source_url': plugin.sourceUrl,
        'content_rating': _ratingJson(contentRating),
        'manifest_json': plugin.manifestJson,
        'script_source': plugin.scriptSource,
        'updated_at_ms': plugin.updatedAtMs,
      },
    }),
  );

  @override
  Future<MutationAckDto> setPluginEnabled(
    String id,
    bool enabled, {
    ContentFilterPolicy? policy,
    bool isTvMode = false,
  }) async => _parseAck(
    await _call('set_plugin_enabled', {
      'db_path': _dbPath,
      'id': id,
      'enabled': enabled,
      'policy': _policyJson(policy ?? const ContentFilterPolicy()),
      'is_tv_mode': isTvMode,
    }),
  );

  @override
  Future<MutationAckDto> deletePlugin(String id) async =>
      _parseAck(await _call('delete_plugin', {'db_path': _dbPath, 'id': id}));

  @override
  Future<bool> verifyPluginBundle(
    String manifestJson,
    Uint8List scriptBytes, {
    List<String> trustedPubkeysHex = const [],
    bool allowUnsignedLocalDev = false,
    bool allowPrivate = false,
    bool isTvMode = false,
  }) async {
    try {
      await _call('verify_plugin_bundle', {
        'manifest_json': manifestJson,
        'script_base64': base64Encode(scriptBytes),
        'trusted_pubkeys_hex': trustedPubkeysHex,
        'allow_unsigned_local_dev': allowUnsignedLocalDev,
        'policy': _policyJson(ContentFilterPolicy(allowNsfw: allowPrivate)),
        'is_tv_mode': isTvMode,
      });
      return true;
    } on AppErrorDto {
      return false;
    }
  }

  @override
  Future<String> probePlugin(
    String manifestJson,
    Uint8List scriptBytes,
    String roomId, {
    List<String> trustedPubkeysHex = const [],
    bool allowUnsignedLocalDev = false,
    ContentFilterPolicy? policy,
    bool isTvMode = false,
    String? requestId,
  }) async {
    final raw = await _call('plugin_probe', {
      'request_id': requestId,
      'manifest_json': manifestJson,
      'script_base64': base64Encode(scriptBytes),
      'room_id': roomId,
      'trusted_pubkeys_hex': trustedPubkeysHex,
      'allow_unsigned_local_dev': allowUnsignedLocalDev,
      'policy': _policyJson(policy),
      'is_tv_mode': isTvMode,
    });
    return jsonEncode(raw);
  }

  // --- Playback Leases & Loopback Relay ---

  @override
  Future<PlayResolutionDto> fetchPlayResolution(
    String platformId,
    String roomId, {
    String? qualityId,
    bool includePrivate = false,
    bool isTvMode = false,
    String? requestId,
  }) async {
    final raw =
        await _call('fetch_play_resolution', {
              'request_id': requestId,
              'platform_id': platformId,
              'room_id': roomId,
              'quality_id': qualityId,
              'include_private': includePrivate,
              'is_tv_mode': isTvMode,
            })
            as Map<String, Object?>;
    return _parseResolution(raw);
  }

  @override
  Future<StreamSessionLeaseDto> openStreamSession(
    String platformId,
    String roomId, {
    String? qualityId,
    bool includePrivate = false,
    bool isTvMode = false,
  }) async {
    final raw =
        await _call('open_stream_session', {
              'platform_id': platformId,
              'room_id': roomId,
              'quality_id': qualityId,
              'include_private': includePrivate,
              'is_tv_mode': isTvMode,
            })
            as Map<String, Object?>;
    return StreamSessionLeaseDto(
      handleId: (raw['handle_id'] as num?)?.toInt(),
      keepaliveActive: raw['keepalive_active'] as bool? ?? false,
      messageServerUri: raw['message_server_uri']?.toString(),
      resolution: _parseResolution(raw['resolution'] as Map<String, Object?>),
    );
  }

  @override
  Future<bool> isStreamSessionAlive(int handleId) async =>
      (await _call('is_stream_session_alive', {'handle_id': handleId}))
          as bool? ??
      false;

  @override
  Future<String?> streamSessionLastError(int handleId) async => (await _call(
    'stream_session_last_error',
    {'handle_id': handleId},
  ))?.toString();

  @override
  Future<bool> closeStreamSession(int handleId) async =>
      (await _call('close_stream_session', {'handle_id': handleId})) as bool? ??
      false;

  @override
  Future<int> connectDanmakuFromLease(
    int handleId, {
    int chatCap = 512,
    int priorityCap = 128,
    int dedupWindow = 256,
  }) async {
    final sid =
        ((await _call('connect_danmaku_from_lease', {
                  'handle_id': handleId,
                  'chat_cap': chatCap,
                  'priority_cap': priorityCap,
                  'dedup_window': dedupWindow,
                }))
                as num)
            .toInt();
    _startDanmakuPump(sid);
    return sid;
  }

  @override
  Future<String> registerRelaySession({
    required String sessionId,
    required String upstreamUrl,
    required String site,
    required bool isFlv,
    String? authToken,
    Map<String, String> headers = const {},
  }) async => (await _call('relay_register_session', {
    'session_id': sessionId,
    'upstream_url': upstreamUrl,
    'site': site,
    'is_flv': isFlv,
    'auth_token': authToken,
    'headers': headers,
  })).toString();

  @override
  Future<String> registerRelayForLease({
    required String sessionId,
    required int leaseHandleId,
    required String upstreamUrl,
    required String site,
    required bool isFlv,
    List<String> backupUrls = const [],
    Map<String, String> headers = const {},
    String? authToken,
    int? stallTimeoutMs,
  }) async => (await _call('relay_register_for_lease', {
    'session_id': sessionId,
    'lease_handle_id': leaseHandleId,
    'upstream_url': upstreamUrl,
    'backup_urls': backupUrls,
    'site': site,
    'headers': headers,
    'is_flv': isFlv,
    'auth_token': authToken,
    'stall_timeout_ms': stallTimeoutMs,
  })).toString();

  @override
  Future<String> registerRelayWithConfig(
    RelayRegisterRequestDto request,
  ) async => (await _call('relay_register_with_config', {
    'request': {
      'session_id': request.sessionId,
      'lease_handle_id': request.leaseHandleId,
      'upstream_url': request.upstreamUrl,
      'backup_urls': request.backupUrls,
      'site': request.site,
      'network_mode': request.networkMode,
      'headers': request.headers,
      'is_flv': request.isFlv,
      'auth_token': request.authToken,
      'stall_timeout_ms': request.stallTimeoutMs,
      'min_bitrate_bps': request.minBitrateBps,
      'expires_at_ms': request.expiresAtMs,
      'lease_lead_ms': request.leaseLeadMs,
    },
  })).toString();

  @override
  Future<bool> switchRelayRoute({
    required String sessionId,
    required String upstreamUrl,
    List<String> backupUrls = const [],
    Map<String, String> headers = const {},
    int? expiresAtMs,
  }) async =>
      (await _call('relay_switch_route', {
            'session_id': sessionId,
            'upstream_url': upstreamUrl,
            'backup_urls': backupUrls,
            'headers': headers,
            if (expiresAtMs != null) 'expires_at_ms': expiresAtMs,
          }))
          as bool? ??
      false;

  @override
  Future<bool> relayUnregisterSession(String sessionId) async =>
      (await _call('relay_unregister_session', {'session_id': sessionId}))
          as bool? ??
      false;

  @override
  Future<List<String>> listActiveRecordings() async {
    final raw =
        await _call('relay_active_recordings') as List<Object?>? ?? const [];
    return raw.map((e) => e.toString()).toList();
  }

  @override
  Future<RelayStatsDto?> getRelayStats(String sessionId) async {
    final raw = await _call('relay_session_stats', {'session_id': sessionId});
    if (raw is! Map<String, Object?>) return null;
    return RelayStatsDto(
      bytesTransferred: (raw['bytes_transferred'] as num?)?.toInt() ?? 0,
      activeLineId: raw['active_line_id']?.toString() ?? 'primary',
      failoverCount: (raw['failover_count'] as num?)?.toInt() ?? 0,
      lastError: raw['last_error']?.toString(),
      recordingActive: raw['recording_active'] == true,
      recordingError: raw['recording_error']?.toString(),
    );
  }

  @override
  Future<bool> startZeroCopyRecord({
    required String sessionId,
    required String outputDir,
    required String filePrefix,
    int maxSliceDurationSecs = 0,
    int maxSliceBytes = 0,
  }) async =>
      (await _call('relay_start_record', {
            'session_id': sessionId,
            'output_dir': outputDir,
            'file_prefix': filePrefix,
            'max_slice_duration_secs': maxSliceDurationSecs,
            'max_slice_bytes': maxSliceBytes,
          }))
          as bool? ??
      false;

  @override
  Future<bool> stopZeroCopyRecord(String sessionId) async =>
      (await _call('relay_stop_record', {'session_id': sessionId})) as bool? ??
      false;

  @override
  Future<bool> isRelayRecording(String sessionId) async =>
      (await _call('relay_is_recording', {'session_id': sessionId})) as bool? ??
      false;

  // --- Live Danmaku ---

  @override
  Future<int> connectLiveDanmaku(
    String platformId,
    String roomId, {
    int chatCap = 512,
    int priorityCap = 128,
    int dedupWindow = 256,
  }) async {
    final sid =
        ((await _call('danmaku_connect_live', {
                  'platform_id': platformId,
                  'room_id': roomId,
                  'chat_cap': chatCap,
                  'priority_cap': priorityCap,
                  'dedup_window': dedupWindow,
                }))
                as num)
            .toInt();
    _startDanmakuPump(sid);
    return sid;
  }

  @override
  Future<bool> closeDanmakuSession(int sessionId) async {
    _danmakuTimers.remove(sessionId)?.cancel();
    _danmakuBuffers.remove(sessionId);
    _danmakuPriorityBuffers.remove(sessionId);
    _danmakuConsecutiveErrors.remove(sessionId);
    _danmakuDraining.remove(sessionId);
    return (await _call('danmaku_session_close', {'session_id': sessionId}))
            as bool? ??
        false;
  }

  @override
  Future<String?> getDanmakuLastError(int sessionId) async => (await _call(
    'danmaku_session_last_error',
    {'session_id': sessionId},
  ))?.toString();

  @override
  List<DanmakuItem> drainDanmakuFrame(int sessionId, {int maxBatch = 6}) {
    final prioBuf = _danmakuPriorityBuffers[sessionId];
    final buf = _danmakuBuffers[sessionId];
    final out = <DanmakuItem>[];
    if (prioBuf != null && prioBuf.isNotEmpty) {
      final takePrio = prioBuf.length < maxBatch ? prioBuf.length : maxBatch;
      out.addAll(prioBuf.sublist(0, takePrio));
      prioBuf.removeRange(0, takePrio);
    }
    final rem = maxBatch - out.length;
    if (rem > 0 && buf != null && buf.isNotEmpty) {
      final takeNorm = buf.length < rem ? buf.length : rem;
      out.addAll(buf.sublist(0, takeNorm));
      buf.removeRange(0, takeNorm);
    }
    return out;
  }

  @override
  Future<List<DanmakuItem>> decodeDanmakuPacket(
    String platformId,
    Uint8List packet,
  ) async {
    final raw = await _call('decode_danmaku_packet', {
      'platform_id': platformId,
      'packet_base64': base64Encode(packet),
    });
    return _parseDanmakuList(raw);
  }

  // --- Encrypted Account Vault & Visible WebView Auth ---

  @override
  Future<void> configureAuthVault(String dbPath, String masterKeyHex) async {
    _dbPath ??= dbPath;
    await _call('auth_configure_vault', {
      'db_path': dbPath,
      'master_key_hex': masterKeyHex,
    });
  }

  @override
  Future<AuthLoginSpecDto?> getAuthLoginSpec(String platformId) async =>
      _parseLoginSpec(
        await _call('auth_login_spec', {'platform_id': platformId}),
      );

  @override
  Future<void> setAuthCookie(
    String platformId,
    String rawCookie, {
    String? profileId,
  }) async {
    await _call('auth_set_cookie', {
      'platform_id': platformId,
      'profile_id': profileId,
      'raw_cookie': rawCookie,
    });
  }

  @override
  Future<int> importNetscapeCookies(
    String platformId,
    String cookiesTxt, {
    String? extraDomain,
    String? profileId,
  }) async =>
      ((await _call('auth_import_netscape_cookies', {
                'platform_id': platformId,
                'profile_id': profileId,
                'cookies_txt': cookiesTxt,
                'extra_domain': extraDomain,
              }))
              as num)
          .toInt();

  @override
  Future<List<AccountSessionMetaDto>> listAuthSessions() async {
    final raw = await _call('auth_list_sessions') as List<Object?>? ?? const [];
    return raw
        .whereType<Map<String, Object?>>()
        .map(
          (m) => AccountSessionMetaDto(
            accountKey: m['account_key']?.toString() ?? '',
            platformId: m['platform_id']?.toString() ?? '',
            profileId: m['profile_id']?.toString() ?? 'default',
            status: _parseAuthStatus(m['status']),
            updatedAtMs: (m['updated_at_ms'] as num?)?.toInt() ?? 0,
          ),
        )
        .toList();
  }

  @override
  Future<bool> deleteAuthSession(String platformId, {String? profileId}) async {
    final ack = _parseAck(
      await _call('auth_delete_session', {
        'platform_id': platformId,
        'profile_id': profileId,
      }),
    );
    return ack.ok;
  }

  @override
  Future<MutationAckDto> setAppSecret(String key, String value) async =>
      _parseAck(
        await _call('vault_set_app_secret', {'key': key, 'value': value}),
      );

  @override
  Future<String?> getAppSecret(String key) async {
    final res = await _call('vault_get_app_secret', {'key': key});
    return res is String ? res : null;
  }

  @override
  Future<bool> deleteAppSecret(String key) async =>
      await _call('vault_delete_app_secret', {'key': key}) == true;

  @override
  Future<AuthSessionStatus> getAuthStatus(
    String platformId, {
    String? profileId,
  }) async => _parseAuthStatus(
    await _call('auth_status', {
      'platform_id': platformId,
      'profile_id': profileId,
    }),
  );

  @override
  Future<AuthChallengeDto> getAuthChallenge(
    String platformId,
    String reason,
  ) async {
    final raw =
        await _call('auth_challenge_for', {
              'platform_id': platformId,
              'reason': reason,
            })
            as Map<String, Object?>;
    return AuthChallengeDto(
      platformId: raw['platform_id']?.toString() ?? platformId,
      status: _parseAuthStatus(raw['status']),
      reason: raw['reason']?.toString() ?? reason,
      loginSpec: _parseLoginSpec(raw['login_spec']),
    );
  }

  // --- Utilities ---

  @override
  Future<({String platformId, String roomId})?> resolveLiveInput(
    String raw,
  ) async {
    try {
      final res = await _call('resolve_live_input', {'raw': raw});
      if (res is! Map<String, Object?>) return null;
      final pid = res['platform_id']?.toString() ?? '';
      final rid = res['room_id']?.toString() ?? '';
      if (pid.isEmpty || rid.isEmpty) return null;
      return (platformId: pid, roomId: rid);
    } on AppErrorDto {
      return null;
    }
  }

  @override
  Future<void> dispose() async {
    if (_disposed) return;
    for (final t in _danmakuTimers.values) {
      t.cancel();
    }
    _danmakuTimers.clear();
    _danmakuBuffers.clear();
    _danmakuPriorityBuffers.clear();
    _danmakuConsecutiveErrors.clear();

    // Phase 1: Ask Rust lifecycle to stop active leases, danmaku sockets, and loopback relay.
    try {
      await _call('on_app_shutdown').timeout(const Duration(milliseconds: 600));
    } on Object {
      // Proceed to isolate teardown even if shutdown RPC timed out.
    }

    _disposed = true;
    for (final c in _pending.values) {
      if (!c.isCompleted) {
        c.completeError(
          const AppErrorDto(code: 'cancelled', detail: 'client disposed'),
        );
      }
    }
    _pending.clear();

    // Phase 2: Request cooperative worker drain & ACK before terminating isolates.
    final ackPort = ReceivePort();
    final totalWorkers = 1 + _ioWorkers.length;
    var ackCount = 0;
    final allAcked = Completer<void>();
    final ackSub = ackPort.listen((_) {
      ackCount++;
      if (ackCount >= totalWorkers && !allAcked.isCompleted) {
        allAcked.complete();
      }
    });
    _controlWorker.sendPort.send(_WorkerShutdown(ackPort.sendPort));
    for (final slot in _ioWorkers) {
      slot.sendPort.send(_WorkerShutdown(ackPort.sendPort));
    }
    try {
      await allAcked.future.timeout(const Duration(milliseconds: 400));
    } on Object {
      // Straggler workers will be terminated below.
    } finally {
      await ackSub.cancel();
      ackPort.close();
    }

    await _mainSub.cancel();
    _mainPort.close();
    await _eventController.close();
    _controlWorker.isolate.kill(priority: Isolate.beforeNextEvent);
    for (final slot in _ioWorkers) {
      slot.isolate.kill(priority: Isolate.beforeNextEvent);
    }
  }
}
