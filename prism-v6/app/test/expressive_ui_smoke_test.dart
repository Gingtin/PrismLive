import 'package:flutter/material.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:prism_live_app/main.dart';
import 'package:prism_live_app/theme/prism_theme.dart';

void main() {
  testWidgets(
    'PRISM v3 flagship Android flow: hero, expand, 3-mode stage, skins, vault, and sheets',
    (tester) async {
      tester.view.physicalSize = const Size(393, 852);
      tester.view.devicePixelRatio = 1.0;
      addTearDown(() {
        tester.view.resetPhysicalSize();
        tester.view.resetDevicePixelRatio();
      });

      await tester.pumpWidget(const PrismLiveApp(animateArtwork: false));
      await tester.pump(const Duration(milliseconds: 100));

      // Home Hero & 3+1 Floating Dock
      expect(find.text('PRISM'), findsOneWidget);
      expect(find.text('进入舞台'), findsOneWidget);
      expect(find.text('关注'), findsOneWidget);
      expect(find.text('漫游'), findsOneWidget);
      expect(find.text('片库'), findsOneWidget);

      // Private space is completely hidden by default
      expect(find.text('私密空间'), findsNothing);
      expect(find.text('隐身'), findsNothing);

      // Scroll slightly down and expand first card inline via `•••`
      await tester.drag(find.byType(ListView).first, const Offset(0, -280));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 100));
      final expandBtn = find.bySemanticsLabel('展开快捷操作').first;
      await tester.ensureVisible(expandBtn);
      await tester.pump();
      await tester.tap(expandBtn);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      expect(find.text('加入 1+2 导播同屏'), findsOneWidget);
      expect(find.text('开始原画直录'), findsOneWidget);

      // Dismiss card action sheet cleanly
      await tester.tapAt(const Offset(20, 20));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));

      // Open Live Stage and cycle Cinema -> Vertical -> 1+2 Director -> collapse
      await tester.drag(find.byType(ListView).first, const Offset(0, 600));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 200));
      await tester.ensureVisible(find.text('进入舞台'));
      await tester.pump();
      await tester.tap(find.text('进入舞台'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 180));
      expect(find.text('灵动小窗'), findsOneWidget);
      expect(find.text('横屏舞台'), findsOneWidget);
      expect(find.text('竖屏无界'), findsOneWidget);
      expect(find.text('1+2 导播'), findsOneWidget);

      await tester.tap(find.text('竖屏无界'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 160));
      expect(find.text('上下滑切台'), findsOneWidget);

      await tester.tap(find.text('1+2 导播'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 160));
      expect(find.text('1 + N 导播主副同屏'), findsOneWidget);
      // Tap a muted sub-stage to promote it to main audible stage
      await tester.tap(find.text('静音机位').first);
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 260));

      await tester.tap(find.text('灵动小窗'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 160));
      expect(find.bySemanticsLabel('关闭灵动小窗'), findsOneWidget);

      // Switch to Explore tab and open 34-platform matrix sheet
      await tester.tap(find.text('漫游'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 160));
      expect(find.text('漫游 34 站'), findsOneWidget);
      await tester.tap(find.text('全网矩阵'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      expect(find.text('全网 34 站点矩阵'), findsOneWidget);
      await tester.tap(find.text('收起'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));

      // Open Search Orb sheet
      await tester.tap(find.bySemanticsLabel('搜索或粘贴直播链接'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));
      expect(find.text('全网直达与链接解析'), findsOneWidget);
      Navigator.of(tester.element(find.text('全网直达与链接解析'))).pop();
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 300));

      // Switch to Vault tab, test 3 flagship skins, unlock private space & lock from Home
      await tester.tap(find.text('片库'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 160));
      expect(find.text('片库与中继'), findsOneWidget);

      await tester.tap(find.text('流光莫奈'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 200));
      final monetPalette = PrismPalette.of(tester.element(find.text('片库与中继')));
      expect(monetPalette.aesthetic, PrismAesthetic.monetExpressive);

      await tester.tap(find.text('极昼钛白'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 200));
      final lightPalette = PrismPalette.of(tester.element(find.text('片库与中继')));
      expect(lightPalette.isLight, isTrue);

      await tester.tap(find.text('暗曜棱镜'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 200));

      // Scroll to bottom of Vault and unlock Private Space
      await tester.drag(find.byType(ListView).last, const Offset(0, -600));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 160));
      await tester.ensureVisible(find.text('解锁'));
      await tester.pump();
      await tester.tap(find.text('解锁'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 200));
      // No device credential in widget test -> in-app 4–6 digit PIN setup dialog must appear
      expect(find.text('设置私密空间 PIN 码'), findsOneWidget);
      final pinFields = find.descendant(
        of: find.byType(AlertDialog),
        matching: find.byType(TextField),
      );
      await tester.enterText(pinFields.at(0), '1234');
      await tester.enterText(pinFields.at(1), '1234');
      await tester.tap(find.text('保存并解锁'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 200));
      expect(find.text('立即隐身'), findsOneWidget);

      // Return to Home, scroll to top Hero bar, and verify one-tap Stealth Lock works
      await tester.tap(find.text('关注'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 160));
      await tester.drag(find.byType(ListView).first, const Offset(0, 600));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 200));
      expect(find.text('隐身'), findsOneWidget);
      await tester.tap(find.text('隐身'));
      await tester.pump();
      await tester.pump(const Duration(milliseconds: 160));
      expect(find.text('隐身'), findsNothing);
    },
  );

  testWidgets('Wide foldable layout switches cleanly to side rail', (
    tester,
  ) async {
    tester.view.physicalSize = const Size(960, 720);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(() {
      tester.view.resetPhysicalSize();
      tester.view.resetDevicePixelRatio();
    });

    await tester.pumpWidget(const PrismLiveApp(animateArtwork: false));
    await tester.pump(const Duration(milliseconds: 100));

    expect(find.text('PRISM'), findsOneWidget);
    expect(find.text('关注'), findsOneWidget);
    expect(find.text('漫游'), findsOneWidget);
    expect(find.text('片库'), findsOneWidget);
    expect(tester.takeException(), isNull);
  });
}
