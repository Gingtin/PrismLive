import 'package:flutter/material.dart';

/// Three approved flagship skins sharing the exact same layout skeleton.
enum PrismAesthetic {
  obsidianCinema('暗曜棱镜', '纯黑影院 · 纯白墨水'),
  monetExpressive('流光莫奈', '封面动态色阶 · M3 先锋'),
  titaniumLight('极昼钛白', '日光画册 · 锐利高对比');

  const PrismAesthetic(this.label, this.subtitle);
  final String label;
  final String subtitle;
}

/// Semantic color tokens for zero-blur optical depth and crisp contrast.
@immutable
class PrismPalette extends ThemeExtension<PrismPalette> {
  const PrismPalette({
    required this.aesthetic,
    required this.canvas,
    required this.card,
    required this.cardElevated,
    required this.sheet,
    required this.dock,
    required this.pillActiveBg,
    required this.pillActiveFg,
    required this.pillIdleBg,
    required this.pillIdleFg,
    required this.textPrimary,
    required this.textMuted,
    required this.divider,
    required this.liveRed,
    required this.okGreen,
    required this.warnAmber,
    required this.specularTop,
    required this.specularBorder,
    required this.accentTint,
    required this.isLight,
  });

  final PrismAesthetic aesthetic;
  final Color canvas;
  final Color card;
  final Color cardElevated;
  final Color sheet;
  final Color dock;
  final Color pillActiveBg;
  final Color pillActiveFg;
  final Color pillIdleBg;
  final Color pillIdleFg;
  final Color textPrimary;
  final Color textMuted;
  final Color divider;
  final Color liveRed;
  final Color okGreen;
  final Color warnAmber;
  final Color specularTop;
  final Color specularBorder;
  final Color accentTint;
  final bool isLight;

  static PrismPalette of(BuildContext context) {
    final ext = Theme.of(context).extension<PrismPalette>();
    return ext ?? obsidian();
  }

  static PrismPalette obsidian() => const PrismPalette(
        aesthetic: PrismAesthetic.obsidianCinema,
        canvas: Color(0xFF070709),
        card: Color(0xFF111116),
        cardElevated: Color(0xFF191922),
        sheet: Color(0xFF14141A),
        dock: Color(0xF5111117),
        pillActiveBg: Color(0xFFFAFAFC),
        pillActiveFg: Color(0xFF09090B),
        pillIdleBg: Color(0x14FFFFFF),
        pillIdleFg: Color(0xC8FAFAFC),
        textPrimary: Color(0xFFFAFAFC),
        textMuted: Color(0x96FAFAFC),
        divider: Color(0x16FFFFFF),
        liveRed: Color(0xFFFF2D55),
        okGreen: Color(0xFF34D399),
        warnAmber: Color(0xFFFBBF24),
        specularTop: Color(0x28FFFFFF),
        specularBorder: Color(0x10FFFFFF),
        accentTint: Color(0xFFFAFAFC),
        isLight: false,
      );

  static PrismPalette monet({Color seedAccent = const Color(0xFF818CF8)}) {
    final tint = HSLColor.fromColor(seedAccent);
    final canvas = HSLColor.fromAHSL(1, tint.hue, 0.34, 0.08).toColor();
    final card = HSLColor.fromAHSL(1, tint.hue, 0.33, 0.135).toColor();
    final elevated = HSLColor.fromAHSL(1, tint.hue, 0.32, 0.19).toColor();
    final sheet = HSLColor.fromAHSL(1, tint.hue, 0.34, 0.12).toColor();
    final pillActive = HSLColor.fromAHSL(1, tint.hue, 0.80, 0.81).toColor();
    final pillActiveFg = HSLColor.fromAHSL(1, tint.hue, 0.42, 0.10).toColor();
    return PrismPalette(
      aesthetic: PrismAesthetic.monetExpressive,
      canvas: canvas,
      card: card,
      cardElevated: elevated,
      sheet: sheet,
      dock: card.withValues(alpha: 0.96),
      pillActiveBg: pillActive,
      pillActiveFg: pillActiveFg,
      pillIdleBg: pillActive.withValues(alpha: 0.13),
      pillIdleFg: const Color(0xFFE6EBFF),
      textPrimary: const Color(0xFFF3F6FF),
      textMuted: const Color(0xA6DCE4FF),
      divider: pillActive.withValues(alpha: 0.14),
      liveRed: const Color(0xFFFF2D55),
      okGreen: const Color(0xFF34D399),
      warnAmber: const Color(0xFFFBBF24),
      specularTop: pillActive.withValues(alpha: 0.24),
      specularBorder: pillActive.withValues(alpha: 0.11),
      accentTint: pillActive,
      isLight: false,
    );
  }

  static PrismPalette titanium() => const PrismPalette(
        aesthetic: PrismAesthetic.titaniumLight,
        canvas: Color(0xFFF4F4F6),
        card: Color(0xFFFFFFFF),
        cardElevated: Color(0xFFECECEF),
        sheet: Color(0xFFFFFFFF),
        dock: Color(0xF6FFFFFF),
        pillActiveBg: Color(0xFF09090B),
        pillActiveFg: Color(0xFFFAFAFC),
        pillIdleBg: Color(0x0F09090B),
        pillIdleFg: Color(0xBF09090B),
        textPrimary: Color(0xFF09090B),
        textMuted: Color(0x9109090B),
        divider: Color(0x1409090B),
        liveRed: Color(0xFFE11D48),
        okGreen: Color(0xFF059669),
        warnAmber: Color(0xFFD97706),
        specularTop: Color(0xE6FFFFFF),
        specularBorder: Color(0x1209090B),
        accentTint: Color(0xFF09090B),
        isLight: true,
      );

  @override
  PrismPalette copyWith({
    PrismAesthetic? aesthetic,
    Color? canvas,
    Color? card,
    Color? cardElevated,
    Color? sheet,
    Color? dock,
    Color? pillActiveBg,
    Color? pillActiveFg,
    Color? pillIdleBg,
    Color? pillIdleFg,
    Color? textPrimary,
    Color? textMuted,
    Color? divider,
    Color? liveRed,
    Color? okGreen,
    Color? warnAmber,
    Color? specularTop,
    Color? specularBorder,
    Color? accentTint,
    bool? isLight,
  }) {
    return PrismPalette(
      aesthetic: aesthetic ?? this.aesthetic,
      canvas: canvas ?? this.canvas,
      card: card ?? this.card,
      cardElevated: cardElevated ?? this.cardElevated,
      sheet: sheet ?? this.sheet,
      dock: dock ?? this.dock,
      pillActiveBg: pillActiveBg ?? this.pillActiveBg,
      pillActiveFg: pillActiveFg ?? this.pillActiveFg,
      pillIdleBg: pillIdleBg ?? this.pillIdleBg,
      pillIdleFg: pillIdleFg ?? this.pillIdleFg,
      textPrimary: textPrimary ?? this.textPrimary,
      textMuted: textMuted ?? this.textMuted,
      divider: divider ?? this.divider,
      liveRed: liveRed ?? this.liveRed,
      okGreen: okGreen ?? this.okGreen,
      warnAmber: warnAmber ?? this.warnAmber,
      specularTop: specularTop ?? this.specularTop,
      specularBorder: specularBorder ?? this.specularBorder,
      accentTint: accentTint ?? this.accentTint,
      isLight: isLight ?? this.isLight,
    );
  }

  @override
  PrismPalette lerp(ThemeExtension<PrismPalette>? other, double t) {
    if (other is! PrismPalette) return this;
    return PrismPalette(
      aesthetic: t < 0.5 ? aesthetic : other.aesthetic,
      canvas: Color.lerp(canvas, other.canvas, t)!,
      card: Color.lerp(card, other.card, t)!,
      cardElevated: Color.lerp(cardElevated, other.cardElevated, t)!,
      sheet: Color.lerp(sheet, other.sheet, t)!,
      dock: Color.lerp(dock, other.dock, t)!,
      pillActiveBg: Color.lerp(pillActiveBg, other.pillActiveBg, t)!,
      pillActiveFg: Color.lerp(pillActiveFg, other.pillActiveFg, t)!,
      pillIdleBg: Color.lerp(pillIdleBg, other.pillIdleBg, t)!,
      pillIdleFg: Color.lerp(pillIdleFg, other.pillIdleFg, t)!,
      textPrimary: Color.lerp(textPrimary, other.textPrimary, t)!,
      textMuted: Color.lerp(textMuted, other.textMuted, t)!,
      divider: Color.lerp(divider, other.divider, t)!,
      liveRed: Color.lerp(liveRed, other.liveRed, t)!,
      okGreen: Color.lerp(okGreen, other.okGreen, t)!,
      warnAmber: Color.lerp(warnAmber, other.warnAmber, t)!,
      specularTop: Color.lerp(specularTop, other.specularTop, t)!,
      specularBorder: Color.lerp(specularBorder, other.specularBorder, t)!,
      accentTint: Color.lerp(accentTint, other.accentTint, t)!,
      isLight: t < 0.5 ? isLight : other.isLight,
    );
  }
}

/// Builds the full Material 3 `ThemeData` for any of the 3 flagship skins.
class PrismTheme {
  const PrismTheme._();

  static const double cardRadius = 26.0;
  static const double expandedCardRadius = 32.0;
  static const double sheetRadius = 34.0;
  static const double pillRadius = 999.0;

  static const List<FontFeature> tabularFeatures = [
    FontFeature.tabularFigures(),
  ];

  static PrismPalette paletteFor(
    PrismAesthetic aesthetic, {
    Color dynamicSeed = const Color(0xFF818CF8),
  }) {
    switch (aesthetic) {
      case PrismAesthetic.obsidianCinema:
        return PrismPalette.obsidian();
      case PrismAesthetic.monetExpressive:
        return PrismPalette.monet(seedAccent: dynamicSeed);
      case PrismAesthetic.titaniumLight:
        return PrismPalette.titanium();
    }
  }

  static ThemeData build(
    PrismAesthetic aesthetic, {
    Color dynamicSeed = const Color(0xFF818CF8),
  }) {
    final p = paletteFor(aesthetic, dynamicSeed: dynamicSeed);
    final brightness = p.isLight ? Brightness.light : Brightness.dark;
    final scheme = (p.isLight
            ? const ColorScheme.light()
            : const ColorScheme.dark())
        .copyWith(
      primary: p.pillActiveBg,
      onPrimary: p.pillActiveFg,
      secondary: p.liveRed,
      onSecondary: Colors.white,
      surface: p.card,
      onSurface: p.textPrimary,
      surfaceContainerLow: p.card,
      surfaceContainerHigh: p.cardElevated,
      surfaceContainerHighest: p.sheet,
      outlineVariant: p.divider,
    );

    return ThemeData(
      useMaterial3: true,
      brightness: brightness,
      scaffoldBackgroundColor: p.canvas,
      splashFactory: NoSplash.splashFactory,
      highlightColor: Colors.transparent,
      colorScheme: scheme,
      extensions: [p],
      dividerColor: p.divider,
      textTheme: TextTheme(
        headlineMedium: TextStyle(
          fontSize: 24,
          fontWeight: FontWeight.w700,
          letterSpacing: -0.5,
          height: 1.2,
          color: p.textPrimary,
        ),
        titleLarge: TextStyle(
          fontSize: 20,
          fontWeight: FontWeight.w700,
          letterSpacing: -0.3,
          height: 1.25,
          color: p.textPrimary,
        ),
        titleMedium: TextStyle(
          fontSize: 15.5,
          fontWeight: FontWeight.w600,
          letterSpacing: -0.2,
          height: 1.35,
          color: p.textPrimary,
        ),
        bodyMedium: TextStyle(
          fontSize: 14,
          fontWeight: FontWeight.w400,
          height: 1.4,
          color: p.textPrimary,
        ),
        bodySmall: TextStyle(
          fontSize: 12.5,
          fontWeight: FontWeight.w400,
          height: 1.35,
          color: p.textMuted,
        ),
        labelSmall: TextStyle(
          fontSize: 12,
          fontWeight: FontWeight.w600,
          letterSpacing: 0.1,
          color: p.textMuted,
          fontFeatures: tabularFeatures,
        ),
      ),
    );
  }
}

/// Zero-blur optical surface simulating a 1px specular rim on dark obsidian or
/// crisp titanium glass without any GPU BackdropFilter overhead.
class PrismOpticalSurface extends StatelessWidget {
  const PrismOpticalSurface({
    super.key,
    required this.child,
    this.color,
    this.radius = PrismTheme.cardRadius,
    this.padding,
    this.borderColor,
    this.topHighlight = true,
    this.elevatedShadow = false,
  });

  final Widget child;
  final Color? color;
  final double radius;
  final EdgeInsetsGeometry? padding;
  final Color? borderColor;
  final bool topHighlight;
  final bool elevatedShadow;

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final fill = color ?? p.card;
    final perimeter = borderColor ?? p.specularBorder;

    return DecoratedBox(
      decoration: BoxDecoration(
        color: fill,
        borderRadius: BorderRadius.circular(radius),
        border: Border.all(color: perimeter, width: 1.0),
        boxShadow: elevatedShadow
            ? [
                BoxShadow(
                  color: Colors.black.withValues(alpha: p.isLight ? 0.12 : 0.65),
                  blurRadius: p.isLight ? 28 : 34,
                  offset: const Offset(0, 14),
                  spreadRadius: -10,
                ),
              ]
            : null,
      ),
      child: Material(
        type: MaterialType.transparency,
        child: Stack(
          children: [
            if (padding != null)
              Padding(padding: padding!, child: child)
            else
              child,
            if (topHighlight)
              Positioned(
                left: radius * 0.45,
                right: radius * 0.45,
                top: 0,
                child: IgnorePointer(
                  child: SizedBox(
                    height: 1.0,
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                        gradient: LinearGradient(
                          colors: [
                            Colors.transparent,
                            p.specularTop,
                            Colors.transparent,
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
              ),
          ],
        ),
      ),
    );
  }
}
