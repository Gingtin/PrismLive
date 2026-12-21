import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';

/// Modern Apple HIG design tokens (macOS Sequoia / iOS 18 / Apple TV+ vibrancy).
/// Explicitly de-gamified: neutral layered surfaces, SF-style typography hierarchy,
/// generous whitespace, and crisp 16-20pt continuous corner radii.
class AppleHigTheme {
  const AppleHigTheme._();

  static const Color accentBlue = Color(0xFF0A84FF);
  static const Color liveCrimson = Color(0xFFFF375F);
  static const Color safeGreen = Color(0xFF30D158);
  static const Color warmAmber = Color(0xFFFF9F0A);

  static const double cardRadius = 18.0;
  static const double pillRadius = 999.0;
  static const double groupRadius = 14.0;

  static ThemeData light() {
    const surface = Color(0xFFF5F5F7);
    const card = Color(0xFFFFFFFF);
    const label = Color(0xFF1D1D1F);
    const secondaryLabel = Color(0xFF6E6E73);

    return ThemeData(
      useMaterial3: true,
      brightness: Brightness.light,
      scaffoldBackgroundColor: surface,
      colorScheme: const ColorScheme.light(
        primary: accentBlue,
        secondary: liveCrimson,
        surface: card,
        onSurface: label,
      ),
      cardTheme: CardThemeData(
        color: card,
        elevation: 0,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(cardRadius),
          side: BorderSide(color: Colors.black.withValues(alpha: 0.06)),
        ),
      ),
      textTheme: const TextTheme(
        headlineMedium: TextStyle(
          fontSize: 28,
          fontWeight: FontWeight.w700,
          letterSpacing: -0.5,
          color: label,
        ),
        titleMedium: TextStyle(
          fontSize: 16,
          fontWeight: FontWeight.w600,
          letterSpacing: -0.2,
          color: label,
        ),
        bodyMedium: TextStyle(
          fontSize: 14,
          height: 1.4,
          color: label,
        ),
        bodySmall: TextStyle(
          fontSize: 12,
          color: secondaryLabel,
        ),
      ),
      cupertinoOverrideTheme: const CupertinoThemeData(
        brightness: Brightness.light,
        primaryColor: accentBlue,
      ),
    );
  }

  static ThemeData dark() {
    const surface = Color(0xFF0E0E10);
    const card = Color(0xFF1C1C1E);
    const label = Color(0xFFF5F5F7);
    const secondaryLabel = Color(0xFF98989D);

    return ThemeData(
      useMaterial3: true,
      brightness: Brightness.dark,
      scaffoldBackgroundColor: surface,
      colorScheme: const ColorScheme.dark(
        primary: accentBlue,
        secondary: liveCrimson,
        surface: card,
        onSurface: label,
      ),
      cardTheme: CardThemeData(
        color: card,
        elevation: 0,
        shape: RoundedRectangleBorder(
          borderRadius: BorderRadius.circular(cardRadius),
          side: BorderSide(color: Colors.white.withValues(alpha: 0.08)),
        ),
      ),
      textTheme: const TextTheme(
        headlineMedium: TextStyle(
          fontSize: 28,
          fontWeight: FontWeight.w700,
          letterSpacing: -0.5,
          color: label,
        ),
        titleMedium: TextStyle(
          fontSize: 16,
          fontWeight: FontWeight.w600,
          letterSpacing: -0.2,
          color: label,
        ),
        bodyMedium: TextStyle(
          fontSize: 14,
          height: 1.4,
          color: label,
        ),
        bodySmall: TextStyle(
          fontSize: 12,
          color: secondaryLabel,
        ),
      ),
      cupertinoOverrideTheme: const CupertinoThemeData(
        brightness: Brightness.dark,
        primaryColor: accentBlue,
      ),
    );
  }
}
