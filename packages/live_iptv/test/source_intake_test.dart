import 'package:live_iptv/live_iptv.dart';
import 'package:test/test.dart';

void main() {
  group('SourceIntakeEngine', () {
    test('rewrites GitHub/Gitee/GitLab blob URLs to direct raw URLs with optional mirror', () {
      const ghBlob = 'https://github.com/fanmingming/live/blob/main/tv/m3u/ipv6.m3u';
      expect(
        SourceIntakeEngine.normalizeSubscriptionUrl(ghBlob),
        'https://raw.githubusercontent.com/fanmingming/live/main/tv/m3u/ipv6.m3u',
      );
      expect(
        SourceIntakeEngine.normalizeSubscriptionUrl(ghBlob, githubMirrorPrefix: 'https://ghfast.top'),
        'https://ghfast.top/https://raw.githubusercontent.com/fanmingming/live/main/tv/m3u/ipv6.m3u',
      );
    });

    test('rewrites RTP and UDP multicast streams through local UDPXY gateway', () {
      expect(
        SourceIntakeEngine.rewriteMulticastWithUdpxy(
          'rtp://239.76.253.151:9000',
          udpxyGateway: 'http://192.168.5.2:4022/',
        ),
        'http://192.168.5.2:4022/rtp/239.76.253.151:9000',
      );
      expect(
        SourceIntakeEngine.rewriteMulticastWithUdpxy('udp://@239.1.1.1:5140', udpxyGateway: 'http://192.168.5.2:4022'),
        'http://192.168.5.2:4022/udp/239.1.1.1:5140',
      );
      expect(
        SourceIntakeEngine.rewriteMulticastWithUdpxy(
          'https://cdn.example.com/live.m3u8',
          udpxyGateway: 'http://192.168.5.2:4022',
        ),
        'https://cdn.example.com/live.m3u8',
      );
    });

    test('parses Xtream Codes URL and derives both M3U Plus and XMLTV EPG URLs', () {
      final preview = SourceIntakeEngine.inspect(
        'http://tv.example.com:8080/get.php?username=alice&password=secret123&type=m3u_plus&output=m3u8',
      );
      expect(preview.kind, SourceIntakeKind.xtreamCodes);
      expect(preview.xtream?.username, 'alice');
      expect(preview.subscriptionUrls.single, contains('type=m3u_plus&output=m3u8'));
      expect(preview.epgUrls.single, 'http://tv.example.com:8080/xmltv.php?username=alice&password=secret123');
    });

    test('extracts live subscriptions and EPG from TVBox JSON config', () {
      const tvboxJson = '''
      {
        "lives": [
          {
            "name": "主直播源",
            "url": "https://github.com/org/repo/blob/main/live.txt",
            "epg": "https://epg.example.com/e.xml"
          }
        ]
      }
      ''';
      final preview = SourceIntakeEngine.inspect(tvboxJson);
      expect(preview.kind, SourceIntakeKind.tvboxLives);
      expect(preview.subscriptionUrls, ['https://raw.githubusercontent.com/org/repo/main/live.txt']);
      expect(preview.epgUrls, ['https://epg.example.com/e.xml']);
    });

    test('normalizes noisy CCTV names, folds multi-line # sources, and reports multicast/IPv6 stats', () {
      const messy = r'''
CCTV-1 综合 HD,http://v4.example.com/cctv1.m3u8$主线#http://[2409:8087::1]/cctv1.m3u8$IPv6
CCTV01高清,rtp://239.76.253.151:9000
CCTV1 [超清],http://v4.example.com/cctv1.m3u8$重复源
''';
      final preview = SourceIntakeEngine.inspect(messy, udpxyGateway: 'http://192.168.5.2:4022');
      expect(preview.kind, SourceIntakeKind.mixedLines);
      expect(preview.rawEntryCount, 4);
      expect(preview.deduplicatedChannelCount, 1);
      expect(preview.multicastLineCount, 1);
      expect(preview.ipv6LineCount, 1);

      final channel = preview.channels.single;
      expect(channel.normalizedKey, 'cctv1');
      // 4 raw entries with 1 duplicate URL -> 3 unique backup lines
      expect(channel.lines.length, 3);
      expect(channel.lines.any((l) => l.url == 'http://192.168.5.2:4022/rtp/239.76.253.151:9000'), isTrue);
      // IPv4 line prioritized ahead of IPv6 when preferIpv6 is false
      expect(channel.lines.first.isIpv6, isFalse);
    });

    test('toM3u serializes deduplicated channels with UDPXY rewrite and VLC headers', () {
      const raw = '''
#EXTM3U
#EXTINF:-1 tvg-id="cctv1" group-title="央视",CCTV-1 HD
#EXTVLCOPT:http-user-agent=PureLiveTest/1.0
#EXTVLCOPT:http-referrer=https://origin.example.com/
rtp://239.1.1.1:8000
''';
      final preview = SourceIntakeEngine.inspect(raw, udpxyGateway: 'http://192.168.5.2:4022');
      final m3u = preview.toM3u();
      expect(m3u, contains('#EXTM3U'));
      expect(m3u, contains('tvg-id="cctv1"'));
      expect(m3u, contains('group-title="央视"'));
      expect(m3u, contains('#EXTVLCOPT:http-user-agent=PureLiveTest/1.0'));
      expect(m3u, contains('#EXTVLCOPT:http-referrer=https://origin.example.com/'));
      expect(m3u, contains('http://192.168.5.2:4022/rtp/239.1.1.1:8000'));
    });

    test('preserves CCTV-4K/8K keys, strips TVBox BOM/comments, splits #rtmp, and emits #EXTHTTP', () {
      expect(SourceIntakeEngine.normalizeChannelKey('CCTV-4K 超高清'), 'cctv4k');
      expect(SourceIntakeEngine.normalizeChannelKey('CCTV-4 中文国际 HD'), 'cctv4');
      expect(SourceIntakeEngine.normalizeChannelKey('CCTV-8K'), 'cctv8k');

      const tvboxWithComments =
          '\uFEFF{\n// live config comment\n"lives": [{"name": "TV", "url": "https://gist.githubusercontent.com/u/id/raw/list.m3u"}]\n}';
      final tvboxPreview = SourceIntakeEngine.inspect(tvboxWithComments);
      expect(tvboxPreview.kind, SourceIntakeKind.tvboxLives);
      expect(tvboxPreview.subscriptionUrls, ['https://gist.githubusercontent.com/u/id/raw/list.m3u']);

      const multiProto = r'CCTV-1,https://a.example.com/1.m3u8$主线#rtmp://b.example.com/live/1$RTMP';
      final multiPreview = SourceIntakeEngine.inspect(multiProto);
      expect(multiPreview.channels.single.lines.map((l) => l.url).toList(), contains('rtmp://b.example.com/live/1'));

      const withExtraHeaders = '''
#EXTM3U
#EXTINF:-1,Test Channel
#EXTVLCOPT:http-user-agent=Box/1.0
#EXTHTTP:{"origin":"https://origin.example","cookie":"sid=1"}
https://cdn.example.com/live.m3u8
''';
      final headerM3u = SourceIntakeEngine.inspect(withExtraHeaders).toM3u();
      expect(headerM3u, contains('#EXTVLCOPT:http-user-agent=Box/1.0'));
      expect(headerM3u, contains('#EXTHTTP:'));
      expect(headerM3u, contains('"origin":"https://origin.example"'));
      expect(headerM3u, contains('"cookie":"sid=1"'));
    });
  });
}
