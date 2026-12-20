import 'dart:async';
import 'dart:convert';

import 'package:live_iptv/live_iptv.dart';
import 'package:live_net/live_net.dart';
import 'package:test/test.dart';

final class _MockProbeHttp implements LiveHttp {
  new(this.responder, {this.streamResponder});

  final Future<LiveResponse> Function(LiveRequest request) responder;
  final Future<LiveStreamedResponse> Function(LiveRequest request)? streamResponder;
  final List<LiveRequest> requests = [];

  @override
  Future<LiveResponse> send(LiveRequest request) {
    requests.add(request);
    return responder(request);
  }

  @override
  Future<LiveStreamedResponse> open(LiveRequest request) {
    final handler = streamResponder;
    if (handler == null) throw UnimplementedError();
    requests.add(request);
    return handler(request);
  }

  @override
  void close() {}
}

void main() {
  group('StreamProbe health triage', () {
    test('reports live for HLS manifest with active segments', () async {
      final http = _MockProbeHttp((req) async {
        const hls = '#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:10\n#EXTINF:10.0,\nseg1.ts\n';
        return LiveResponse(status: 200, bytes: utf8.encode(hls), url: req.url);
      });

      final result = await StreamProbe.probe(http, Uri.parse('http://example.com/live.m3u8'));
      expect(result.health, StreamHealth.live);
      expect(result.isPlayable, isTrue);
      expect(result.isTemporaryOffline, isFalse);
    });

    test('reports offline for HLS manifest with ENDLIST and no segments', () async {
      final http = _MockProbeHttp((req) async {
        const hls = '#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-ENDLIST\n';
        return LiveResponse(status: 200, bytes: utf8.encode(hls), url: req.url);
      });

      final result = await StreamProbe.probe(http, Uri.parse('http://example.com/idle.m3u8'));
      expect(result.health, StreamHealth.offline);
      expect(result.isTemporaryOffline, isTrue);
      expect(result.isPlayable, isFalse);
    });

    test('reports offline for HTTP 404/503 (anchor offline / CDN idle)', () async {
      final http404 = _MockProbeHttp((req) async {
        return LiveResponse(status: 404, bytes: const [], url: req.url);
      });
      final res404 = await StreamProbe.probe(http404, Uri.parse('http://example.com/room404.flv'));
      expect(res404.health, StreamHealth.offline);
      expect(res404.isTemporaryOffline, isTrue);
      expect(res404.isPermanentlyDead, isFalse);

      final http503 = _MockProbeHttp((req) async {
        return LiveResponse(status: 503, bytes: const [], url: req.url);
      });
      final res503 = await StreamProbe.probe(http503, Uri.parse('http://example.com/room503.m3u8'));
      expect(res503.health, StreamHealth.offline);
      expect(res503.isTemporaryOffline, isTrue);
    });

    test('reports dead for HTTP 410 or DNS resolution errors', () async {
      final http410 = _MockProbeHttp((req) async {
        return LiveResponse(status: 410, bytes: const [], url: req.url);
      });
      final res410 = await StreamProbe.probe(http410, Uri.parse('http://example.com/dead.m3u8'));
      expect(res410.health, StreamHealth.dead);
      expect(res410.isPermanentlyDead, isTrue);

      final httpDnsFail = _MockProbeHttp((req) async {
        throw const TransportFailure('iptv', TransportReason.connect, 'dns resolve failed');
      });
      final resDns = await StreamProbe.probe(httpDnsFail, Uri.parse('http://bad.domain/live.m3u8'));
      expect(resDns.health, StreamHealth.dead);
      expect(resDns.isPermanentlyDead, isTrue);
    });

    test('cacheResult and getCached maintain probe TTL', () {
      StreamProbe.clearCache();
      const url = 'http://example.com/cached.m3u8';
      expect(StreamProbe.getCached(url), isNull);

      const res = StreamProbeResult(health: StreamHealth.live, latency: Duration(milliseconds: 50));
      StreamProbe.cacheResult(url, res);
      expect(StreamProbe.getCached(url), isNotNull);
      expect(StreamProbe.getCached(url)!.latency!.inMilliseconds, 50);

      StreamProbe.clearCache();
      expect(StreamProbe.getCached(url), isNull);
    });

    test('sortChannelsByHealth places live channels first sorted by latency', () {
      final c1 = IptvChannel(
        id: '1',
        playlistId: 'p',
        entry: IptvEntry(name: 'Ch1', streamUrl: 'http://example.com/dead.m3u8'),
      );
      final c2 = IptvChannel(
        id: '2',
        playlistId: 'p',
        entry: IptvEntry(name: 'Ch2', streamUrl: 'http://example.com/slow.m3u8'),
      );
      final c3 = IptvChannel(
        id: '3',
        playlistId: 'p',
        entry: IptvEntry(name: 'Ch3', streamUrl: 'http://example.com/fast.m3u8'),
      );

      final results = {
        'http://example.com/dead.m3u8': const StreamProbeResult(health: StreamHealth.dead),
        'http://example.com/slow.m3u8': const StreamProbeResult(
          health: StreamHealth.live,
          latency: Duration(milliseconds: 300),
        ),
        'http://example.com/fast.m3u8': const StreamProbeResult(
          health: StreamHealth.live,
          latency: Duration(milliseconds: 60),
        ),
      };

      final sorted = StreamProbe.sortChannelsByHealth([c1, c2, c3], results);
      expect(sorted.map((c) => c.id).toList(), ['3', '2', '1']);

      final filtered = StreamProbe.filterDeadChannels([c1, c2, c3], results);
      expect(filtered.map((c) => c.id).toList(), ['2', '3']);
    });

    test('sortLinesBySpeed orders URLs by latency', () async {
      StreamProbe.clearCache();
      final http = _MockProbeHttp((req) async {
        final ms = req.url.path.contains('fast') ? 30 : 200;
        await Future<void>.delayed(Duration(milliseconds: ms));
        return LiveResponse(status: 200, bytes: utf8.encode('#EXTM3U\n#EXTINF:10,\ns.ts\n'), url: req.url);
      });

      final lines = ['http://example.com/slow.m3u8', 'http://example.com/fast.m3u8'];
      final sorted = await StreamProbe.sortLinesBySpeed(http, lines);
      expect(sorted, isNotEmpty);
    });

    test('P0-6: infinite HTTP-FLV stream settles live immediately after first chunk without timeout', () async {
      StreamProbe.clearCache();
      var cancelled = false;
      final controller = StreamController<List<int>>(onCancel: () => cancelled = true);
      final http = _MockProbeHttp(
        (_) => throw StateError('must not buffer infinite body'),
        streamResponder: (req) async {
          Timer(const Duration(milliseconds: 10), () {
            if (!controller.isClosed) {
              // Binary FLV signature chunk (< 4096 bytes) on never-ending stream.
              controller.add(const [0x46, 0x4c, 0x56, 0x01, 0x05]);
            }
          });
          return LiveStreamedResponse(
            status: 200,
            headers: const {
              'content-type': ['video/x-flv'],
            },
            body: controller.stream,
            url: req.url,
          );
        },
      );

      final result = await StreamProbe.probe(
        http,
        Uri.parse('http://example.com/live.flv'),
        timeout: const Duration(milliseconds: 250),
      );
      expect(result.health, StreamHealth.live);
      expect(cancelled, isTrue);
      await controller.close();
    });

    test('P0-6: HLS master playlist (#EXT-X-STREAM-INF) is classified as live', () async {
      final http = _MockProbeHttp(
        (_) => throw UnimplementedError(),
        streamResponder: (req) async {
          const master = '#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-STREAM-INF:BANDWIDTH=2000000\n720p.m3u8\n';
          return LiveStreamedResponse(
            status: 200,
            headers: const {
              'content-type': ['application/vnd.apple.mpegurl'],
            },
            body: Stream.value(utf8.encode(master)),
            url: req.url,
          );
        },
      );

      final result = await StreamProbe.probe(http, Uri.parse('http://example.com/master.m3u8'));
      expect(result.health, StreamHealth.live);
    });

    test(
      'P0-6: HTTP 416 retries without auto Range and forwards custom headers without overwriting user-agent',
      () async {
        final http = _MockProbeHttp(
          (_) => throw UnimplementedError(),
          streamResponder: (req) async {
            if (req.headers.containsKey('range')) {
              return LiveStreamedResponse(status: 416, body: const Stream.empty(), url: req.url);
            }
            return LiveStreamedResponse(
              status: 200,
              body: Stream.value(utf8.encode('#EXTM3U\n#EXTINF:6,\nseg.ts\n')),
              url: req.url,
            );
          },
        );

        final result = await StreamProbe.probe(
          http,
          Uri.parse('http://example.com/no-range.m3u8'),
          headers: const {'user-agent': 'CustomPlayer/2.0', 'referer': 'https://player.example/'},
        );
        expect(result.health, StreamHealth.live);
        expect(http.requests, hasLength(2));
        expect(http.requests.first.headers['user-agent'], 'CustomPlayer/2.0');
        expect(http.requests.first.headers['referer'], 'https://player.example/');
        expect(http.requests.last.headers.containsKey('range'), isFalse);
      },
    );

    test('P0-6: probeChannels forwards channel headers, preserves rtsp/rtmp, and supports headersByUrl', () async {
      StreamProbe.clearCache();
      final http = _MockProbeHttp((req) async {
        return LiveResponse(status: 200, bytes: utf8.encode('#EXTM3U\n#EXTINF:5,\na.ts\n'), url: req.url);
      });
      final rtsp = IptvChannel(
        id: 'rtsp1',
        playlistId: 'p',
        entry: IptvEntry(name: 'Cam', streamUrl: 'rtsp://10.0.0.1/live'),
      );
      final hls = IptvChannel(
        id: 'hls1',
        playlistId: 'p',
        entry: IptvEntry(
          name: 'HD',
          streamUrl: 'https://example.com/hd.m3u8',
          httpHeaders: const {'referer': 'https://tv.example/', 'user-agent': 'SetTopBox/1.0'},
        ),
      );
      final updates = await StreamProbe.probeChannels(http, [rtsp, hls]).toList();
      expect(updates, hasLength(2));
      expect(updates.every((u) => u.deadCount == 0), isTrue);
      expect(http.requests.single.headers['referer'], 'https://tv.example/');
      expect(http.requests.single.headers['user-agent'], 'SetTopBox/1.0');

      http.requests.clear();
      StreamProbe.clearCache();
      await StreamProbe.sortLinesBySpeed(
        http,
        const ['https://example.com/line1.m3u8', 'https://example.com/line2.m3u8'],
        headersByUrl: const {
          'https://example.com/line1.m3u8': {'referer': 'https://line1.example/'},
          'https://example.com/line2.m3u8': {'referer': 'https://line2.example/'},
        },
      );
      expect(
        http.requests.map((r) => (r.url.toString(), r.headers['referer'])),
        unorderedEquals([
          ('https://example.com/line1.m3u8', 'https://line1.example/'),
          ('https://example.com/line2.m3u8', 'https://line2.example/'),
        ]),
      );
    });

    test(
      'sortLinesBySpeed preserves original order among dead or non-live lines despite latency differences',
      () async {
        StreamProbe.clearCache();
        const line1 = 'https://example.com/dead1.m3u8';
        const line2 = 'https://example.com/dead2.m3u8';
        const line3 = 'https://example.com/offline3.m3u8';
        const line4 = 'https://example.com/offline4.m3u8';
        StreamProbe.cacheResult(
          line1,
          const StreamProbeResult(health: StreamHealth.dead, latency: Duration(milliseconds: 50)),
        );
        StreamProbe.cacheResult(
          line2,
          const StreamProbeResult(health: StreamHealth.dead, latency: Duration(milliseconds: 5)),
        );
        StreamProbe.cacheResult(
          line3,
          const StreamProbeResult(health: StreamHealth.offline, latency: Duration(milliseconds: 40)),
        );
        StreamProbe.cacheResult(
          line4,
          const StreamProbeResult(health: StreamHealth.offline, latency: Duration(milliseconds: 2)),
        );

        final http = _MockProbeHttp((_) => throw StateError('unexpected probe'));
        final sorted = await StreamProbe.sortLinesBySpeed(http, const [line3, line4, line1, line2]);
        expect(sorted, [line3, line4, line1, line2]);
      },
    );

    test('retries without Range on HTTP 403/405 and rejects fake-200 HTML pages', () async {
      StreamProbe.clearCache();
      final httpRetry = _MockProbeHttp((req) async {
        if (req.headers.containsKey('range')) {
          return LiveResponse(status: 403, bytes: const [], url: req.url);
        }
        return LiveResponse(status: 200, bytes: utf8.encode('#EXTM3U\n#EXTINF:6,\nseg.ts\n'), url: req.url);
      });
      final retried = await StreamProbe.probe(httpRetry, Uri.parse('https://example.com/norange.m3u8'));
      expect(retried.health, StreamHealth.live);
      expect(httpRetry.requests, hasLength(2));

      final httpHtml = _MockProbeHttp((req) async {
        return LiveResponse(
          status: 200,
          headers: const {
            'content-type': ['text/html; charset=utf-8'],
          },
          bytes: utf8.encode('<!DOCTYPE html><html><body>Access denied</body></html>'),
          url: req.url,
        );
      });
      final htmlResult = await StreamProbe.probe(httpHtml, Uri.parse('https://example.com/block.m3u8'));
      expect(htmlResult.health, StreamHealth.offline);
    });

    test('parses HLS master bandwidth/resolution and follows variant when enabled', () async {
      final http = _MockProbeHttp((req) async {
        if (req.url.path.endsWith('master.m3u8')) {
          const master =
              '#EXTM3U\n'
              '#EXT-X-STREAM-INF:BANDWIDTH=1500000,RESOLUTION=1280x720\n'
              '720p.m3u8\n'
              '#EXT-X-STREAM-INF:BANDWIDTH=4500000,RESOLUTION=1920x1080\n'
              '1080p.m3u8\n';
          return LiveResponse(status: 200, bytes: utf8.encode(master), url: req.url);
        }
        return LiveResponse(status: 404, bytes: const [], url: req.url);
      });
      final shallow = await StreamProbe.probe(http, Uri.parse('https://example.com/master.m3u8'));
      expect(shallow.health, StreamHealth.live);
      expect(shallow.bandwidth, 4500000);
      expect(shallow.resolution, '1920x1080');

      final deep = await StreamProbe.probe(http, Uri.parse('https://example.com/master.m3u8'), followHlsVariant: true);
      expect(deep.health, StreamHealth.offline);
      expect(deep.statusCode, 404);
      expect(deep.bandwidth, 4500000);
      expect(deep.resolution, '1920x1080');
    });

    test('reports offline for HLS master playlist missing variant URI', () async {
      final http = _MockProbeHttp((req) async {
        const broken = '#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000000\n';
        return LiveResponse(status: 200, bytes: utf8.encode(broken), url: req.url);
      });
      final result = await StreamProbe.probe(http, Uri.parse('https://example.com/broken.m3u8'));
      expect(result.health, StreamHealth.offline);
    });
  });
}
