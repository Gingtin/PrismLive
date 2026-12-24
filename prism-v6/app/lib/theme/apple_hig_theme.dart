import 'package:flutter/material.dart';

import 'prism_theme.dart';

/// Backward-compatible alias delegating to the v3 [PrismTheme] design system.
class AppleHigTheme {
  const AppleHigTheme._();

  static const Color accentBlue = Color(0xFFFAFAFC);
  static const Color liveCrimson = Color(0xFFFF2D55);
  static const Color safeGreen = Color(0xFF34D399);
  static const Color warmAmber = Color(0xFFFBBF24);

  static const double cardRadius = PrismTheme.cardRadius;
  static const double pillRadius = PrismTheme.pillRadius;
  static const double groupRadius = 18.0;

  static ThemeData light() => PrismTheme.build(PrismAesthetic.titaniumLight);
  static ThemeData dark() => PrismTheme.build(PrismAesthetic.obsidianCinema);
}
