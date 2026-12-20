import 'dart:convert';
import 'dart:io';

import 'package:live_iptv/live_iptv.dart';
import 'package:live_net/live_net.dart';
import 'package:test/test.dart';

final class _UnusedHttp implements LiveHttp {
  @override
  Future<LiveResponse> send(LiveRequest request) => throw UnimplementedError();

  @override
  Future<LiveStreamedResponse> open(LiveRequest request) => throw UnimplementedError();

  @override
  void close() {}
}

String _makeM3u(int count, {String prefix = 'Channel'}) {
  final buf = StringBuffer('#EXTM3U\n');
  for (var i = 1; i <= count; i++) {
    buf
      ..writeln('#EXTINF:-1,$prefix $i')
      ..writeln('https://cdn.example.com/$prefix/$i.m3u8');
  }
  return buf.toString();
}

void main() {
  group('IptvImporter Subscription Poisoning Guard & Rollback', () {
    late Directory tempDir;
    late MemoryIptvLibrary library;
    late IptvImporter importer;
    var seq = 0;

    setUp(() async {
      tempDir = await Directory.systemTemp.createTemp('prismlive_iptv_guard_');
      library = MemoryIptvLibrary();
      importer = IptvImporter(
        library: library,
        http: _UnusedHttp(),
        playlistDirectory: tempDir,
        selectedGuideSourceId: () => '',
        newId: () => 'id_${++seq}',
      );
    });

    tearDown(() async {
      if (tempDir.existsSync()) await tempDir.delete(recursive: true);
    });

    test('blocks HTML anti-bot error payload from poisoning playlist', () async {
      const htmlBlock = '<!DOCTYPE html><html><body>403 Access Denied - Cloudflare</body></html>';
      final res = await importer.importPlaylist(
        bytes: utf8.encode(htmlBlock),
        format: IptvPlaylistFormat.m3u,
        name: 'MyList',
        url: 'https://example.com/list.m3u',
      );
      expect(res.status, IptvImportStatus.invalid);
      expect(res.error, isA<SubscriptionPoisoningException>());
    });

    test('blocks catastrophic >80% channel drop during sync and preserves previous channels', () async {
      final first = await importer.importPlaylist(
        bytes: utf8.encode(_makeM3u(10)),
        format: IptvPlaylistFormat.m3u,
        name: 'MainTV',
        url: 'https://example.com/main.m3u',
      );
      expect(first.isImported, isTrue);
      final saved = (await library.playlist(first.id!))!;
      expect((await library.channels(saved.id)).length, 10);

      // Remote server returns only 1 channel (90% drop > 80% threshold)
      final poisonedSync = await importer.importPlaylist(
        bytes: utf8.encode(_makeM3u(1)),
        format: IptvPlaylistFormat.m3u,
        name: 'MainTV',
        url: 'https://example.com/main.m3u',
        expected: saved,
        force: true,
      );
      expect(poisonedSync.status, IptvImportStatus.invalid);
      expect(poisonedSync.error, isA<SubscriptionPoisoningException>());
      // Local 10 channels remain completely untouched
      expect((await library.channels(saved.id)).length, 10);
    });

    test('supports one-click rollback to pre-update snapshot after a valid sync', () async {
      final first = await importer.importPlaylist(
        bytes: utf8.encode(_makeM3u(10, prefix: 'Old')),
        format: IptvPlaylistFormat.m3u,
        name: 'MainTV',
        url: 'https://example.com/main.m3u',
      );
      final saved = (await library.playlist(first.id!))!;

      // Valid update with 8 channels (20% drop <= 80% threshold)
      final second = await importer.importPlaylist(
        bytes: utf8.encode(_makeM3u(8, prefix: 'New')),
        format: IptvPlaylistFormat.m3u,
        name: 'MainTV',
        url: 'https://example.com/main.m3u',
        expected: saved,
        force: true,
      );
      expect(second.isImported, isTrue);
      expect(importer.hasRollbackSnapshot(saved.id), isTrue);
      expect((await library.channels(saved.id)).first.name, 'New 1');

      // Roll back to previous working 10-channel snapshot
      final rolledBack = await importer.rollbackPlaylist(saved.id);
      expect(rolledBack, isTrue);
      final restored = await library.channels(saved.id);
      expect(restored.length, 10);
      expect(restored.first.name, 'Old 1');
    });
  });

  group('ChannelLineOptimizer', () {
    test('ranks live lines by first-frame latency, demotes IPv6 when unavailable, and prunes dead lines', () async {
      const channel = AggregatedChannel(
        normalizedKey: 'cctv1',
        displayName: 'CCTV-1',
        group: '央视',
        lines: [
          AggregatedStreamLine(url: 'https://slow.example.com/1.m3u8'),
          AggregatedStreamLine(url: 'http://[2409:8087::1]/1.m3u8', isIpv6: true),
          AggregatedStreamLine(url: 'https://dead.example.com/1.m3u8'),
          AggregatedStreamLine(url: 'https://fast.example.com/1.m3u8'),
        ],
      );

      final result = await ChannelLineOptimizer.rankChannelLines(
        channel,
        ipv6Available: false,
        dropPermanentlyDead: true,
        prober: (line) async {
          if (line.url.contains('fast')) {
            return const StreamProbeResult(health: StreamHealth.live, latency: Duration(milliseconds: 120));
          }
          if (line.url.contains('slow')) {
            return const StreamProbeResult(health: StreamHealth.live, latency: Duration(milliseconds: 680));
          }
          if (line.url.contains('dead')) {
            return const StreamProbeResult(health: StreamHealth.dead, statusCode: 410);
          }
          return const StreamProbeResult(health: StreamHealth.live, latency: Duration(milliseconds: 50));
        },
      );

      expect(result.bestPlayable?.line.url, 'https://fast.example.com/1.m3u8');
      expect(result.channel.lines.map((l) => l.url).toList(), [
        'https://fast.example.com/1.m3u8',
        'https://slow.example.com/1.m3u8',
        'http://[2409:8087::1]/1.m3u8',
      ]);
    });

    test('promotes fast IPv6 line to #1 when host has global IPv6 connectivity', () async {
      const channel = AggregatedChannel(
        normalizedKey: 'cctv1',
        displayName: 'CCTV-1',
        group: '央视',
        lines: [
          AggregatedStreamLine(url: 'https://v4.example.com/1.m3u8'),
          AggregatedStreamLine(url: 'https://[2409:8087::1]/1.m3u8', isIpv6: true),
        ],
      );

      final result = await ChannelLineOptimizer.rankChannelLines(
        channel,
        ipv6Available: true,
        prober: (line) async => line.isIpv6
            ? const StreamProbeResult(health: StreamHealth.live, latency: Duration(milliseconds: 60))
            : const StreamProbeResult(health: StreamHealth.live, latency: Duration(milliseconds: 300)),
      );

      expect(result.channel.lines.first.isIpv6, isTrue);
      expect(result.bestPlayable?.probe.latency, const Duration(milliseconds: 60));
    });

    test('sortPlaylistChannels ranks by first-frame latency and demotes IPv6 when unavailable', () {
      final slowV4 = IptvChannel(
        id: '1',
        playlistId: 'p1',
        entry: IptvEntry(name: 'CCTV-1 Slow', streamUrl: 'http://10.0.0.1/live.m3u8'),
      );
      final fastV6 = IptvChannel(
        id: '2',
        playlistId: 'p1',
        entry: IptvEntry(name: 'CCTV-1 IPv6', streamUrl: 'http://[2409:8087::1]/live.m3u8'),
      );
      final fastV4 = IptvChannel(
        id: '3',
        playlistId: 'p1',
        entry: IptvEntry(name: 'CCTV-1 Fast', streamUrl: 'http://10.0.0.2/live.m3u8'),
      );
      final probes = <String, StreamProbeResult>{
        'http://10.0.0.1/live.m3u8': const StreamProbeResult(
          health: StreamHealth.live,
          latency: Duration(milliseconds: 280),
        ),
        'http://[2409:8087::1]/live.m3u8': const StreamProbeResult(
          health: StreamHealth.live,
          latency: Duration(milliseconds: 60),
        ),
        'http://10.0.0.2/live.m3u8': const StreamProbeResult(
          health: StreamHealth.live,
          latency: Duration(milliseconds: 110),
        ),
      };

      expect(ChannelLineOptimizer.countIpv6Channels([slowV4, fastV6, fastV4]), 1);

      final ipv4Only = ChannelLineOptimizer.sortPlaylistChannels(
        [slowV4, fastV6, fastV4],
        probes,
        ipv6Available: false,
      );
      expect(ipv4Only.map((c) => c.id).toList(), ['3', '1', '2']);

      final dualStack = ChannelLineOptimizer.sortPlaylistChannels(
        [slowV4, fastV6, fastV4],
        probes,
        ipv6Available: true,
      );
      expect(dualStack.map((c) => c.id).toList(), ['2', '3', '1']);
    });

    test('sticky preferred line avoids flapping when latency difference is small', () async {
      ChannelLineOptimizer.clearPreferredLines();
      const channel = AggregatedChannel(
        normalizedKey: 'cctv1',
        displayName: 'CCTV-1',
        group: '央视',
        lines: [
          AggregatedStreamLine(url: 'https://a.example.com/1.m3u8'),
          AggregatedStreamLine(url: 'https://b.example.com/1.m3u8'),
        ],
      );
      ChannelLineOptimizer.recordPreferredLine('cctv1', 'https://b.example.com/1.m3u8');
      final ranked = await ChannelLineOptimizer.rankChannelLines(
        channel,
        ipv6Available: false,
        prober: (line) async => line.url.contains('a.')
            ? const StreamProbeResult(health: StreamHealth.live, latency: Duration(milliseconds: 90))
            : const StreamProbeResult(health: StreamHealth.live, latency: Duration(milliseconds: 140)),
      );
      expect(ranked.channel.lines.first.url, 'https://b.example.com/1.m3u8');
      ChannelLineOptimizer.clearPreferredLines();
    });
  });
}
