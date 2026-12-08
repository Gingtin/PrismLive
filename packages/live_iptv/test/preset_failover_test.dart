import 'dart:convert';
import 'dart:io';

import 'package:live_iptv/live_iptv.dart';
import 'package:live_net/live_net.dart';
import 'package:test/test.dart';

final class _FailoverFakeHttp implements LiveHttp {
  _FailoverFakeHttp(this.responses);

  final Map<String, ({int status, List<int> body})> responses;
  final List<String> requestedUrls = [];

  @override
  Future<LiveHttpResponse> getBytes(
    Uri url, {
    Map<String, String>? headers,
    Duration? timeout,
    CancelToken? cancel,
    String? site,
  }) async {
    final key = url.toString();
    requestedUrls.add(key);
    final match = responses[key];
    if (match == null) {
      return LiveHttpResponse(statusCode: 404, headers: const {}, bodyBytes: const []);
    }
    return LiveHttpResponse(statusCode: match.status, headers: const {}, bodyBytes: match.body);
  }

  @override
  Future<LiveHttpResponse> get(
    Uri url, {
    Map<String, String>? headers,
    Duration? timeout,
    CancelToken? cancel,
    String? site,
  }) => getBytes(url, headers: headers, timeout: timeout, cancel: cancel, site: site);

  @override
  Future<LiveHttpResponse> post(
    Uri url, {
    Object? body,
    Map<String, String>? headers,
    Duration? timeout,
    CancelToken? cancel,
    String? site,
  }) => throw UnimplementedError();

  @override
  Future<LiveHttpResponse> head(
    Uri url, {
    Map<String, String>? headers,
    Duration? timeout,
    CancelToken? cancel,
    String? site,
  }) => throw UnimplementedError();
}

void main() {
  group('Curated presets & failover', () {
    test('all curated playlist and EPG presets use HTTPS and unique URLs', () {
      expect(IptvImporter.curatedPresets, isNotEmpty);
      expect(IptvImporter.curatedEpgPresets, isNotEmpty);

      final playlistUrls = IptvImporter.curatedPresets.map((e) => e.url).toList();
      expect(playlistUrls.toSet().length, playlistUrls.length);
      for (final url in playlistUrls) {
        expect(Uri.parse(url).scheme, 'https');
      }

      final epgUrls = IptvImporter.curatedEpgPresets.map((e) => e.url).toList();
      expect(epgUrls.toSet().length, epgUrls.length);
      for (final url in epgUrls) {
        expect(Uri.parse(url).scheme, 'https');
      }
    });

    test('loadHotPlaylist fails over to mirror when primary URL returns 404 or HTML block page', () async {
      final dir = await Directory.systemTemp.createTemp('iptv_failover_test_');
      addTearDown(() => dir.delete(recursive: true));

      final http = _FailoverFakeHttp({
        IptvImporter.hotPlaylistUrl: (
          status: 200,
          body: utf8.encode('<!DOCTYPE html><html><body>Cloudflare Challenge</body></html>'),
        ),
        IptvImporter.hotPlaylistFallbacks.first: (
          status: 200,
          body: utf8.encode('#EXTM3U\n#EXTINF:-1,CCTV-1\nhttp://10.0.0.1/cctv1.m3u8\n'),
        ),
      });

      final importer = IptvImporter(
        library: MemoryIptvLibrary(),
        http: http,
        playlistDirectory: dir.path,
      );

      final result = await importer.loadHotPlaylist();
      expect(result.isImported, isTrue);
      expect(http.requestedUrls, [
        IptvImporter.hotPlaylistUrl,
        IptvImporter.hotPlaylistFallbacks.first,
      ]);

      final hot = await importer.library.playlist(IptvPlaylist.hotId);
      expect(hot?.source, IptvImporter.hotPlaylistFallbacks.first);
    });

    test('loadDefaultGuide fails over to backup EPG mirror when primary returns 404', () async {
      final dir = await Directory.systemTemp.createTemp('epg_failover_test_');
      addTearDown(() => dir.delete(recursive: true));

      const sampleXml = '<?xml version="1.0" encoding="UTF-8"?><tv><channel id="cctv1"><display-name>CCTV-1</display-name></channel></tv>';
      final http = _FailoverFakeHttp({
        IptvImporter.defaultGuideFallbacks.first: (
          status: 200,
          body: utf8.encode(sampleXml),
        ),
      });

      final importer = IptvImporter(
        library: MemoryIptvLibrary(),
        http: http,
        playlistDirectory: dir.path,
      );

      final source = await importer.loadDefaultGuide();
      expect(source, isNotNull);
      expect(source?.source, IptvImporter.defaultGuideFallbacks.first);
    });
  });
}
