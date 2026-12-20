import 'dart:async';
import 'dart:convert';
import 'dart:typed_data';

import 'package:live_iptv/src/model.dart';
import 'package:live_net/live_net.dart';

/// Health and broadcast status of a live stream URL.
enum StreamHealth {
  /// Stream is actively returning live video data or playlist segments.
  live,

  /// Stream server is online and reachable, but currently idle or not broadcasting
  /// (e.g. HTTP 404/502/503/504, or manifest with zero segments / endlist).
  /// Streams in this state should be retained as temporarily offline, not deleted.
  offline,

  /// Permanent failure: host cannot be resolved, connection refused, or HTTP 410.
  dead,

  /// Probe timed out or status cannot be conclusively determined.
  unknown,
}

/// The result of a stream health probe.
class StreamProbeResult {
  /// Creates a probe result.
  const new({required this.health, this.statusCode, this.message, this.latency, this.bandwidth, this.resolution});

  /// The evaluated health of the stream.
  final StreamHealth health;

  /// HTTP status code if a response was received.
  final int? statusCode;

  /// Diagnostic or status explanation.
  final String? message;

  /// Response latency.
  final Duration? latency;

  /// Highest advertised HLS master `BANDWIDTH` in bits/sec, when parsed.
  final int? bandwidth;

  /// Highest advertised HLS master `RESOLUTION` (e.g. `1920x1080`), when parsed.
  final String? resolution;

  /// Whether the stream is ready for immediate playback.
  bool get isPlayable => health == StreamHealth.live;

  /// Whether the stream is only temporarily unstarted/offline.
  bool get isTemporaryOffline => health == StreamHealth.offline;

  /// Whether the stream is permanently dead.
  bool get isPermanentlyDead => health == StreamHealth.dead;

  @override
  String toString() => 'StreamProbeResult(${health.name}, code=$statusCode, latency=${latency?.inMilliseconds}ms)';
}

/// Progress update during a batch stream health probe.
final class StreamProbeProgress {
  /// Creates a progress update.
  const new({
    required this.completed,
    required this.total,
    required this.liveCount,
    required this.offlineCount,
    required this.deadCount,
    this.currentChannel,
    this.currentResult,
  });

  /// Total number of streams probed so far.
  final int completed;

  /// Total count of streams to probe.
  final int total;

  /// Number of streams verified online and actively broadcasting.
  final int liveCount;

  /// Number of streams online but temporarily idle/unstarted.
  final int offlineCount;

  /// Number of streams permanently unreachable or invalid.
  final int deadCount;

  /// The channel currently being or just probed.
  final IptvChannel? currentChannel;

  /// Probe result for [currentChannel].
  final StreamProbeResult? currentResult;

  /// Progress fraction in 0.0 .. 1.0.
  double get fraction => total > 0 ? completed / total : 0.0;
}

/// Lightweight, non-destructive probe for IPTV and live stream URLs.
abstract final class StreamProbe {
  /// Upper bound for a probe request.
  static const Duration defaultProbeTimeout = Duration(seconds: 4);

  static const String _defaultUserAgent =
      'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36';

  static final Map<String, ({StreamProbeResult result, DateTime timestamp})> _cache = {};

  /// Upper bound on cached probe entries to prevent unbounded memory growth.
  static const int maxCacheEntries = 2000;

  /// Default cache time-to-live for stream probe results.
  static const Duration defaultCacheTtl = Duration(minutes: 5);

  /// Looks up cached probe result if fresh.
  static StreamProbeResult? getCached(String url, {Duration ttl = defaultCacheTtl}) {
    final entry = _cache[url];
    if (entry != null && DateTime.now().difference(entry.timestamp) < ttl) {
      return entry.result;
    }
    return null;
  }

  /// Records a result in the probe cache.
  static void cacheResult(String url, StreamProbeResult result) {
    if (_cache.length >= maxCacheEntries && !_cache.containsKey(url)) {
      _cache.remove(_cache.keys.first);
    }
    _cache[url] = (result: result, timestamp: DateTime.now());
  }

  /// Clears the stream probe cache.
  static void clearCache() => _cache.clear();

  static bool _hasHeader(Map<String, String>? headers, String target) {
    if (headers == null || headers.isEmpty) return false;
    final lower = target.toLowerCase();
    return headers.keys.any((key) => key.toLowerCase() == lower);
  }

  static Map<String, String> _mergeHeaders(Map<String, String>? custom, {required bool includeRange}) => {
    ...?custom,
    if (!_hasHeader(custom, 'user-agent')) 'user-agent': _defaultUserAgent,
    if (!_hasHeader(custom, 'accept')) 'accept': '*/*',
    if (includeRange && !_hasHeader(custom, 'range')) 'range': 'bytes=0-4096',
  };

  static Future<({int status, Map<String, List<String>> headers, List<int> bytes})> _fetchPrefix(
    LiveHttp http,
    LiveRequest request,
    Stopwatch stopwatch,
    Duration timeout,
  ) async {
    try {
      final streamed = await http.open(request);
      if (streamed.status < 200 || streamed.status >= 300) {
        await streamed.discard();
        return (status: streamed.status, headers: streamed.headers, bytes: const <int>[]);
      }
      final isHlsCandidate =
          (streamed.header('content-type')?.toLowerCase().contains('mpegurl') ?? false) ||
          request.url.path.toLowerCase().endsWith('.m3u8');
      final bytes = await _readStreamPrefix(
        streamed.body,
        maxBytes: 4096,
        stopOnNonTextChunk: !isHlsCandidate,
        timeout: timeout - stopwatch.elapsed,
        site: request.site,
      );
      return (status: streamed.status, headers: streamed.headers, bytes: bytes);
    } on Object catch (error) {
      // Mocks that only implement LiveHttp.send leave open() unimplemented.
      if (error is! UnimplementedError) rethrow;
      final response = await http.send(request);
      return (status: response.status, headers: response.headers, bytes: response.bytes.take(4096).toList());
    }
  }

  static Future<List<int>> _readStreamPrefix(
    Stream<List<int>> body, {
    required int maxBytes,
    required bool stopOnNonTextChunk,
    required Duration timeout,
    required String site,
  }) async {
    if (timeout <= Duration.zero) {
      await body.listen(null).cancel();
      throw TimeoutException('Stream probe timed out before reading body');
    }
    final builder = BytesBuilder(copy: false);
    final done = Completer<List<int>>();
    late final StreamSubscription<List<int>> sub;
    final timer = Timer(timeout, () {
      if (!done.isCompleted) {
        done.completeError(TransportFailure(site, TransportReason.timeout, 'Stream body timed out'));
      }
    });
    var inspectedFirstChunk = false;
    sub = body.listen(
      (chunk) {
        if (done.isCompleted || chunk.isEmpty) return;
        final remaining = maxBytes - builder.length;
        if (remaining > 0) {
          builder.add(chunk.length <= remaining ? chunk : chunk.sublist(0, remaining));
        }
        if (stopOnNonTextChunk && !inspectedFirstChunk) {
          inspectedFirstChunk = true;
          final prefix = utf8.decode(builder.toBytes(), allowMalformed: true).trimLeft();
          if (!prefix.startsWith('#')) {
            done.complete(builder.takeBytes());
            return;
          }
        }
        if (builder.length >= maxBytes && !done.isCompleted) {
          done.complete(builder.takeBytes());
        }
      },
      onError: (Object error, StackTrace stack) {
        if (!done.isCompleted) done.completeError(error, stack);
      },
      onDone: () {
        if (!done.isCompleted) done.complete(builder.takeBytes());
      },
      cancelOnError: true,
    );
    try {
      return await done.future;
    } finally {
      timer.cancel();
      await sub.cancel();
    }
  }

  /// Probes the stream at [url] using [http].
  static Future<StreamProbeResult> probe(
    LiveHttp http,
    Uri url, {
    Map<String, String>? headers,
    Duration timeout = defaultProbeTimeout,
    CancelToken? cancel,
    bool followHlsVariant = false,
  }) async {
    final stopwatch = Stopwatch()..start();
    if (url.scheme != 'http' && url.scheme != 'https') {
      return const StreamProbeResult(
        health: StreamHealth.live,
        latency: Duration(milliseconds: 120),
        message: 'Dynamic live stream',
      );
    }
    try {
      final callerSpecifiedRange = _hasHeader(headers, 'range');
      var response = await _fetchPrefix(
        http,
        LiveRequest(
          site: 'iptv',
          url: url,
          headers: _mergeHeaders(headers, includeRange: true),
          timeout: timeout,
          cancel: cancel,
        ),
        stopwatch,
        timeout,
      );
      if ((response.status == 400 ||
              response.status == 403 ||
              response.status == 405 ||
              response.status == 416 ||
              response.status == 501) &&
          !callerSpecifiedRange) {
        final remaining = timeout - stopwatch.elapsed;
        if (remaining > const Duration(milliseconds: 50)) {
          response = await _fetchPrefix(
            http,
            LiveRequest(
              site: 'iptv',
              url: url,
              headers: _mergeHeaders(headers, includeRange: false),
              timeout: remaining,
              cancel: cancel,
            ),
            stopwatch,
            timeout,
          );
        }
      }
      stopwatch.stop();
      final status = response.status;

      if (status >= 200 && status < 300) {
        final contentType =
            response.headers.entries
                .where((e) => e.key.toLowerCase() == 'content-type')
                .expand((e) => e.value)
                .firstOrNull
                ?.toLowerCase() ??
            '';
        final bodyPrefix = utf8.decode(response.bytes.take(4096).toList(), allowMalformed: true);
        final trimmedLower = bodyPrefix.trimLeft().toLowerCase();
        if (contentType.contains('text/html') ||
            trimmedLower.startsWith('<!doctype html') ||
            trimmedLower.startsWith('<html')) {
          return StreamProbeResult(
            health: StreamHealth.offline,
            statusCode: status,
            latency: stopwatch.elapsed,
            message: 'HTTP 200 returned HTML page instead of media stream',
          );
        }
        if (bodyPrefix.contains('#EXTM3U')) {
          if (bodyPrefix.contains('#EXT-X-STREAM-INF:')) {
            final variant = _parseBestHlsVariant(bodyPrefix, baseUri: url);
            if (variant == null) {
              return StreamProbeResult(
                health: StreamHealth.offline,
                statusCode: status,
                latency: stopwatch.elapsed,
                message: 'HLS master manifest has no variant URI',
              );
            }
            if (followHlsVariant && variant.uri != null && variant.uri != url) {
              final remaining = timeout - stopwatch.elapsed;
              if (remaining > const Duration(milliseconds: 50)) {
                final child = await probe(http, variant.uri!, headers: headers, timeout: remaining, cancel: cancel);
                return StreamProbeResult(
                  health: child.health,
                  statusCode: child.statusCode ?? status,
                  latency: stopwatch.elapsed + (child.latency ?? Duration.zero),
                  bandwidth: variant.bandwidth,
                  resolution: variant.resolution,
                  message: child.message,
                );
              }
            }
            return StreamProbeResult(
              health: StreamHealth.live,
              statusCode: status,
              latency: stopwatch.elapsed,
              bandwidth: variant.bandwidth,
              resolution: variant.resolution,
              message: 'HLS master manifest with active variants',
            );
          }
          if (bodyPrefix.contains('#EXTINF:')) {
            return StreamProbeResult(
              health: StreamHealth.live,
              statusCode: status,
              latency: stopwatch.elapsed,
              message: 'HLS manifest with active segments',
            );
          }
          if (bodyPrefix.contains('#EXT-X-ENDLIST')) {
            return StreamProbeResult(
              health: StreamHealth.offline,
              statusCode: status,
              latency: stopwatch.elapsed,
              message: 'HLS broadcast ended / standby',
            );
          }
          return StreamProbeResult(
            health: StreamHealth.offline,
            statusCode: status,
            latency: stopwatch.elapsed,
            message: 'HLS manifest currently empty',
          );
        }
        return StreamProbeResult(
          health: StreamHealth.live,
          statusCode: status,
          latency: stopwatch.elapsed,
          message: 'Stream online and responding',
        );
      }

      if (status == 404 || status == 502 || status == 503 || status == 504) {
        return StreamProbeResult(
          health: StreamHealth.offline,
          statusCode: status,
          latency: stopwatch.elapsed,
          message: 'Stream not pushed / room idle ($status)',
        );
      }

      if (status == 410) {
        return StreamProbeResult(
          health: StreamHealth.dead,
          statusCode: status,
          latency: stopwatch.elapsed,
          message: 'Stream permanently removed (410 Gone)',
        );
      }

      if (status == 401 || status == 403) {
        return StreamProbeResult(
          health: StreamHealth.offline,
          statusCode: status,
          latency: stopwatch.elapsed,
          message: 'Access restricted or auth expired ($status)',
        );
      }

      return StreamProbeResult(
        health: StreamHealth.unknown,
        statusCode: status,
        latency: stopwatch.elapsed,
        message: 'HTTP $status',
      );
    } on Object catch (error) {
      stopwatch.stop();
      if (cancel?.isCancelled == true || (error is TransportFailure && error.reason == TransportReason.cancelled)) {
        return StreamProbeResult(health: StreamHealth.unknown, latency: stopwatch.elapsed, message: 'Cancelled');
      }
      final msg = error.toString().toLowerCase();
      if (msg.contains('resolve') ||
          msg.contains('not known') ||
          msg.contains('getaddrinfo') ||
          msg.contains('connection refused') ||
          msg.contains('no route to host')) {
        return StreamProbeResult(
          health: StreamHealth.dead,
          latency: stopwatch.elapsed,
          message: 'Host unreachable or DNS failed',
        );
      }
      if (msg.contains('timeout') || msg.contains('timed out')) {
        return StreamProbeResult(
          health: StreamHealth.unknown,
          latency: stopwatch.elapsed,
          message: 'Connection timed out',
        );
      }
      return StreamProbeResult(
        health: StreamHealth.offline,
        latency: stopwatch.elapsed,
        message: 'Network error: $error',
      );
    }
  }

  static final RegExp _bandwidthPattern = RegExp(r'\bBANDWIDTH=(\d+)', caseSensitive: false);
  static final RegExp _resolutionPattern = RegExp(r'\bRESOLUTION=(\d+x\d+)', caseSensitive: false);

  static ({Uri? uri, int? bandwidth, String? resolution})? _parseBestHlsVariant(
    String manifest, {
    required Uri baseUri,
  }) {
    final lines = manifest.split(RegExp(r'\r?\n'));
    ({Uri? uri, int? bandwidth, String? resolution})? best;
    for (var i = 0; i < lines.length; i++) {
      final line = lines[i].trim();
      if (!line.startsWith('#EXT-X-STREAM-INF:')) continue;
      final bw = int.tryParse(_bandwidthPattern.firstMatch(line)?.group(1) ?? '');
      final res = _resolutionPattern.firstMatch(line)?.group(1);
      Uri? target;
      for (var j = i + 1; j < lines.length; j++) {
        final next = lines[j].trim();
        if (next.isEmpty) continue;
        if (next.startsWith('#')) continue;
        final parsed = Uri.tryParse(next);
        if (parsed != null) {
          target = parsed.hasScheme ? parsed : baseUri.resolveUri(parsed);
        }
        break;
      }
      if (target == null) continue;
      if (best == null || (bw ?? 0) > (best.bandwidth ?? 0)) {
        best = (uri: target, bandwidth: bw, resolution: res);
      }
    }
    return best;
  }

  /// Probes [channels] concurrently with worker limit [concurrency].
  /// Yields a [StreamProbeProgress] after each channel finishes probing.
  static Stream<StreamProbeProgress> probeChannels(
    LiveHttp http,
    List<IptvChannel> channels, {
    int concurrency = 6,
    Duration timeout = const Duration(seconds: 3),
    CancelToken? cancel,
  }) async* {
    if (channels.isEmpty) return;

    final controller = StreamController<StreamProbeProgress>();
    var completed = 0;
    var liveCount = 0;
    var offlineCount = 0;
    var deadCount = 0;
    var queueIndex = 0;

    Future<void> worker() async {
      while (true) {
        if (cancel?.isCancelled == true) break;
        final int index;
        if (queueIndex >= channels.length) break;
        index = queueIndex++;
        final channel = channels[index];
        final urlStr = channel.entry.streamUrl.trim();
        final uri = Uri.tryParse(urlStr);

        StreamProbeResult result;
        if (uri == null || uri.scheme.isEmpty) {
          result = const StreamProbeResult(health: StreamHealth.dead, message: 'Invalid URL scheme');
        } else {
          try {
            result = await probe(http, uri, headers: channel.entry.httpHeaders, timeout: timeout, cancel: cancel);
          } on Object catch (e) {
            if (cancel?.isCancelled == true) break;
            result = StreamProbeResult(health: StreamHealth.unknown, message: e.toString());
          }
        }
        if (cancel?.isCancelled == true) break;
        cacheResult(urlStr, result);

        completed++;
        switch (result.health) {
          case StreamHealth.live:
            liveCount++;
          case StreamHealth.offline:
            offlineCount++;
          case StreamHealth.dead:
            deadCount++;
          case StreamHealth.unknown:
            offlineCount++;
        }

        controller.add(
          StreamProbeProgress(
            completed: completed,
            total: channels.length,
            liveCount: liveCount,
            offlineCount: offlineCount,
            deadCount: deadCount,
            currentChannel: channel,
            currentResult: result,
          ),
        );
      }
    }

    final workers = List.generate(concurrency.clamp(1, channels.length), (_) => worker());

    unawaited(Future.wait(workers).whenComplete(controller.close));

    yield* controller.stream;
  }

  static int _healthRank(StreamHealth? health) => switch (health) {
    StreamHealth.live => 0,
    StreamHealth.offline => 1,
    StreamHealth.unknown || null => 2,
    StreamHealth.dead => 3,
  };

  /// Sorts channels by availability and response latency:
  /// 1. Playable (`live`) first, ordered by lowest latency.
  /// 2. Temporarily offline (`offline`), maintaining original relative order.
  /// 3. Unknown, maintaining original relative order.
  /// 4. Permanently dead (`dead`) at the bottom.
  static List<IptvChannel> sortChannelsByHealth(List<IptvChannel> channels, Map<String, StreamProbeResult> results) {
    return List<IptvChannel>.of(channels)..sort((a, b) {
      final resA = results[a.entry.streamUrl.trim()] ?? getCached(a.entry.streamUrl.trim());
      final resB = results[b.entry.streamUrl.trim()] ?? getCached(b.entry.streamUrl.trim());

      final rankA = _healthRank(resA?.health);
      final rankB = _healthRank(resB?.health);
      if (rankA != rankB) return rankA.compareTo(rankB);

      if (resA?.health == StreamHealth.live && resB?.health == StreamHealth.live) {
        final latA = resA?.latency?.inMilliseconds ?? 99999;
        final latB = resB?.latency?.inMilliseconds ?? 99999;
        return latA.compareTo(latB);
      }
      return 0;
    });
  }

  /// Filters out permanently dead channels.
  static List<IptvChannel> filterDeadChannels(List<IptvChannel> channels, Map<String, StreamProbeResult> results) =>
      channels.where((c) {
        final res = results[c.entry.streamUrl.trim()] ?? getCached(c.entry.streamUrl.trim());
        return res?.health != StreamHealth.dead;
      }).toList();

  /// Quickly probes a list of stream URLs concurrently and returns them sorted by responsiveness.
  static Future<List<String>> sortLinesBySpeed(
    LiveHttp http,
    List<String> urls, {
    Map<String, String>? headers,
    Map<String, Map<String, String>>? headersByUrl,
    Duration timeout = const Duration(milliseconds: 1600),
    CancelToken? cancel,
  }) async {
    if (urls.length <= 1) return urls;

    final results = <String, StreamProbeResult>{};
    await Future.wait(
      urls.map((u) async {
        final cached = getCached(u);
        if (cached != null) {
          results[u] = cached;
          return;
        }
        final uri = Uri.tryParse(u);
        if (uri == null) return;
        try {
          final r = await probe(http, uri, headers: headersByUrl?[u] ?? headers, timeout: timeout, cancel: cancel);
          results[u] = r;
          if (cancel?.isCancelled != true) cacheResult(u, r);
        } on Object catch (_) {}
      }),
    );

    return List<String>.of(urls)..sort((a, b) {
      final resA = results[a];
      final resB = results[b];
      final rankA = _healthRank(resA?.health);
      final rankB = _healthRank(resB?.health);
      if (rankA != rankB) return rankA.compareTo(rankB);
      if (resA?.health == StreamHealth.live && resB?.health == StreamHealth.live) {
        final latA = resA?.latency?.inMilliseconds ?? 99999;
        final latB = resB?.latency?.inMilliseconds ?? 99999;
        if (latA != latB) return latA.compareTo(latB);
      }
      return urls.indexOf(a).compareTo(urls.indexOf(b));
    });
  }
}
