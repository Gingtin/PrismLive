import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:live_iptv/live_iptv.dart';
import 'package:live_ui/live_ui.dart';
import 'package:pure_live/features/iptv/iptv_universal_intake_card.dart';

Widget _wrap(Widget child) => MaterialApp(
  theme: const LiveTheme(primaryColor: Colors.teal).dark,
  home: Scaffold(body: SingleChildScrollView(child: child)),
);

void main() {
  group('IptvUniversalIntakeCard', () {
    testWidgets('recognizes Xtream Codes URL and submits both playlist and EPG', (tester) async {
      SourceIntakePreview? submitted;
      String? submittedName;
      bool? submittedEpg;

      await tester.pumpWidget(
        _wrap(
          IptvUniversalIntakeCard(
            onImport: (preview, {required name, required includeEpg}) async {
              submitted = preview;
              submittedName = name;
              submittedEpg = includeEpg;
            },
          ),
        ),
      );

      await tester.enterText(
        find.byKey(const ValueKey('iptv-universal-intake-input')),
        'http://demo.provider.net:8080/get.php?username=alice&password=secret&output=m3u8',
      );
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('iptv-universal-intake-badge')), findsOneWidget);
      expect(find.byKey(const ValueKey('iptv-universal-intake-epg-toggle')), findsOneWidget);

      await tester.tap(find.byKey(const ValueKey('iptv-universal-intake-submit')));
      await tester.pumpAndSettle();

      expect(submitted?.kind, SourceIntakeKind.xtreamCodes);
      expect(submitted?.subscriptionUrls.single, contains('type=m3u_plus'));
      expect(submitted?.epgUrls.single, contains('xmltv.php'));
      expect(submittedName, 'Xtream 订阅');
      expect(submittedEpg, isTrue);
    });

    testWidgets('auto-prompts UDPXY gateway for multicast streams and rewrites on submit', (tester) async {
      SourceIntakePreview? submitted;

      await tester.pumpWidget(
        _wrap(
          IptvUniversalIntakeCard(
            onImport: (preview, {required name, required includeEpg}) async {
              submitted = preview;
            },
          ),
        ),
      );

      await tester.enterText(
        find.byKey(const ValueKey('iptv-universal-intake-input')),
        'CCTV-1,rtp://239.1.1.1:8000',
      );
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('iptv-universal-intake-udpxy')), findsOneWidget);

      await tester.enterText(
        find.byKey(const ValueKey('iptv-universal-intake-udpxy')),
        'http://192.168.5.2:4022',
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('iptv-universal-intake-submit')));
      await tester.pumpAndSettle();

      expect(submitted?.channels.single.lines.single.url, 'http://192.168.5.2:4022/rtp/239.1.1.1:8000');
      expect(submitted?.toM3u(), contains('http://192.168.5.2:4022/rtp/239.1.1.1:8000'));
    });

    testWidgets('auto-rewrites GitHub blob URL to raw and reveals optional mirror field', (tester) async {
      SourceIntakePreview? submitted;

      await tester.pumpWidget(
        _wrap(
          IptvUniversalIntakeCard(
            onImport: (preview, {required name, required includeEpg}) async {
              submitted = preview;
            },
          ),
        ),
      );

      await tester.enterText(
        find.byKey(const ValueKey('iptv-universal-intake-input')),
        'https://github.com/iptv-org/iptv/blob/master/index.m3u',
      );
      await tester.pumpAndSettle();

      expect(find.byKey(const ValueKey('iptv-universal-intake-mirror')), findsOneWidget);

      await tester.enterText(
        find.byKey(const ValueKey('iptv-universal-intake-mirror')),
        'https://ghfast.top/',
      );
      await tester.pumpAndSettle();

      await tester.tap(find.byKey(const ValueKey('iptv-universal-intake-submit')));
      await tester.pumpAndSettle();

      expect(
        submitted?.subscriptionUrls.single,
        'https://ghfast.top/https://raw.githubusercontent.com/iptv-org/iptv/master/index.m3u',
      );
    });
  });
}
