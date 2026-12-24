import 'dart:math' as math;

import 'package:flutter/material.dart';

import '../models/prism_models.dart';

/// Procedural cinema-grade live stage artwork used for Hero spotlights, poster
/// cards, and mini-player thumbnails before network covers arrive.
///
/// Automatically stops its ambient ticker when [animate] is false or when the
/// device requests reduced motion (`MediaQuery.disableAnimationsOf`).
class CinemaStageArtwork extends StatefulWidget {
  const CinemaStageArtwork({
    super.key,
    required this.scene,
    this.animate = true,
    this.pixelVeil = false,
  });

  final ArtworkScene scene;
  final bool animate;
  final bool pixelVeil;

  @override
  State<CinemaStageArtwork> createState() => _CinemaStageArtworkState();
}

class _CinemaStageArtworkState extends State<CinemaStageArtwork>
    with SingleTickerProviderStateMixin {
  late final AnimationController _phaseCtrl;

  @override
  void initState() {
    super.initState();
    _phaseCtrl = AnimationController(
      vsync: this,
      duration: const Duration(seconds: 12),
    );
  }

  @override
  void didChangeDependencies() {
    super.didChangeDependencies();
    _syncAnimation();
  }

  @override
  void didUpdateWidget(covariant CinemaStageArtwork oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.animate != widget.animate ||
        oldWidget.scene != widget.scene) {
      _syncAnimation();
    }
  }

  void _syncAnimation() {
    final shouldRun =
        widget.animate && !MediaQuery.disableAnimationsOf(context);
    if (shouldRun && !_phaseCtrl.isAnimating) {
      _phaseCtrl.repeat();
    } else if (!shouldRun && _phaseCtrl.isAnimating) {
      _phaseCtrl.stop();
    }
  }

  @override
  void dispose() {
    _phaseCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return RepaintBoundary(
      child: AnimatedBuilder(
        animation: _phaseCtrl,
        builder: (context, _) => CustomPaint(
          painter: _CinemaScenePainter(
            scene: widget.scene,
            phase: _phaseCtrl.value * math.pi * 2,
            pixelVeil: widget.pixelVeil,
          ),
          size: Size.infinite,
        ),
      ),
    );
  }
}

class _CinemaScenePainter extends CustomPainter {
  _CinemaScenePainter({
    required this.scene,
    required this.phase,
    required this.pixelVeil,
  });

  final ArtworkScene scene;
  final double phase;
  final bool pixelVeil;

  @override
  void paint(Canvas canvas, Size size) {
    if (size.isEmpty) return;
    final rect = Offset.zero & size;

    switch (scene) {
      case ArtworkScene.auroraMountain:
        _paintAurora(canvas, rect);
        break;
      case ArtworkScene.verticalSilk:
        _paintSilk(canvas, rect);
        break;
      case ArtworkScene.vinylSpotlight:
        _paintVinyl(canvas, rect);
        break;
      case ArtworkScene.esportsArena:
        _paintArena(canvas, rect);
        break;
      case ArtworkScene.alpineRail:
        _paintAlpine(canvas, rect);
        break;
      case ArtworkScene.privateVault:
        _paintVault(canvas, rect);
        break;
    }

    if (pixelVeil) {
      _paintPixelVeil(canvas, size);
    }
  }

  void _paintAurora(Canvas canvas, Rect rect) {
    final bg = Paint()
      ..shader = const LinearGradient(
        begin: Alignment.topCenter,
        end: Alignment.bottomCenter,
        colors: [Color(0xFF040B1A), Color(0xFF0B254A), Color(0xFF07111A)],
      ).createShader(rect);
    canvas.drawRect(rect, bg);

    // Subtle stars
    final starPaint = Paint();
    for (var i = 0; i < 34; i++) {
      final sx = ((i * 73.1) % 100) / 100 * rect.width;
      final sy = ((i * 41.7) % 62) / 100 * rect.height;
      final twinkle = 0.25 + 0.65 * (0.5 + 0.5 * math.sin(phase * 2 + i));
      starPaint.color = Colors.white.withValues(alpha: twinkle);
      canvas.drawCircle(Offset(sx, sy), (i % 3 == 0 ? 1.5 : 0.85), starPaint);
    }

    // Two flowing aurora curtains
    for (var band = 0; band < 2; band++) {
      final path = Path()..moveTo(0, rect.height);
      final baseY = rect.height * (0.32 + band * 0.10);
      for (var x = 0.0; x < rect.width; x += 14.0) {
        final wave = math.sin(x * 0.015 + phase + band * 1.4) *
                (rect.height * 0.075) +
            math.cos(x * 0.008 - phase * 0.8) * (rect.height * 0.04);
        path.lineTo(x, baseY + wave);
      }
      final endWave = math.sin(rect.width * 0.015 + phase + band * 1.4) *
              (rect.height * 0.075) +
          math.cos(rect.width * 0.008 - phase * 0.8) * (rect.height * 0.04);
      path.lineTo(rect.width, baseY + endWave);
      path.lineTo(rect.width, rect.height);
      path.close();

      final aurora = Paint()
        ..shader = LinearGradient(
          begin: Alignment.topCenter,
          end: Alignment.bottomCenter,
          colors: band == 0
              ? [
                  const Color(0xFF38BDF8).withValues(alpha: 0.36),
                  Colors.transparent,
                ]
              : [
                  const Color(0xFF34D399).withValues(alpha: 0.22),
                  Colors.transparent,
                ],
        ).createShader(rect);
      canvas.drawPath(path, aurora);
    }

    // Crisp mountain silhouette
    final ridge = Path()
      ..moveTo(0, rect.height)
      ..lineTo(0, rect.height * 0.68)
      ..lineTo(rect.width * 0.20, rect.height * 0.55)
      ..lineTo(rect.width * 0.39, rect.height * 0.63)
      ..lineTo(rect.width * 0.61, rect.height * 0.47)
      ..lineTo(rect.width * 0.82, rect.height * 0.60)
      ..lineTo(rect.width, rect.height * 0.53)
      ..lineTo(rect.width, rect.height)
      ..close();
    canvas.drawPath(ridge, Paint()..color = const Color(0xFF070A12));
  }

  void _paintSilk(Canvas canvas, Rect rect) {
    final bg = Paint()
      ..shader = const LinearGradient(
        begin: Alignment.topRight,
        end: Alignment.bottomLeft,
        colors: [Color(0xFF4A0A2C), Color(0xFF1E051E), Color(0xFF09060C)],
      ).createShader(rect);
    canvas.drawRect(rect, bg);

    for (var i = 0; i < 3; i++) {
      final path = Path();
      final baseY = rect.height * (0.36 + i * 0.11);
      for (var x = 0.0; x < rect.width; x += 10.0) {
        final y = baseY +
            math.sin(x * 0.017 + phase + i * 1.2) * (rect.height * 0.11);
        if (x == 0) {
          path.moveTo(x, y);
        } else {
          path.lineTo(x, y);
        }
      }
      path.lineTo(
        rect.width,
        baseY +
            math.sin(rect.width * 0.017 + phase + i * 1.2) *
                (rect.height * 0.11),
      );
      final stroke = Paint()
        ..style = PaintingStyle.stroke
        ..strokeWidth = (24 - i * 6).toDouble()
        ..strokeCap = StrokeCap.round
        ..color = (i == 0
                ? const Color(0xFFF43F5E)
                : i == 1
                    ? const Color(0xFFD946EF)
                    : const Color(0xFFFB7185))
            .withValues(alpha: 0.36 - i * 0.08);
      canvas.drawPath(path, stroke);
    }
  }

  void _paintVinyl(Canvas canvas, Rect rect) {
    final center = Offset(rect.width * 0.74, rect.height * 0.30);
    final bg = Paint()
      ..shader = const RadialGradient(
        center: Alignment(0.48, -0.42),
        radius: 1.15,
        colors: [
          Color(0xFFD97706),
          Color(0xFF451A03),
          Color(0xFF0B0807),
        ],
      ).createShader(rect);
    canvas.drawRect(rect, bg);

    final ringPaint = Paint()
      ..style = PaintingStyle.stroke
      ..strokeWidth = 1.0
      ..color = Colors.white.withValues(alpha: 0.11);
    final pulse = math.sin(phase * 2) * 3.0;
    for (var i = 1; i <= 5; i++) {
      canvas.drawCircle(center, i * (rect.shortestSide * 0.11) + pulse, ringPaint);
    }
  }

  void _paintArena(Canvas canvas, Rect rect) {
    final bg = Paint()
      ..shader = const RadialGradient(
        center: Alignment(0.0, -0.4),
        radius: 1.15,
        colors: [
          Color(0xFF6D28D9),
          Color(0xFF1E1B4B),
          Color(0xFF07070B),
        ],
      ).createShader(rect);
    canvas.drawRect(rect, bg);

    final beam = Paint()
      ..shader = LinearGradient(
        begin: Alignment.topCenter,
        end: Alignment.bottomCenter,
        colors: [
          const Color(0xFFA78BFA).withValues(alpha: 0.25),
          Colors.transparent,
        ],
      ).createShader(rect);
    final sway = math.sin(phase) * rect.width * 0.08;
    final p1 = Path()
      ..moveTo(rect.width * 0.15, 0)
      ..lineTo(rect.width * 0.32, 0)
      ..lineTo(rect.width * 0.58 + sway, rect.height)
      ..lineTo(rect.width * 0.34 + sway, rect.height)
      ..close();
    canvas.drawPath(p1, beam);
  }

  void _paintAlpine(Canvas canvas, Rect rect) {
    final bg = Paint()
      ..shader = const RadialGradient(
        center: Alignment(0.65, -0.55),
        radius: 1.25,
        colors: [
          Color(0xFF0E7490),
          Color(0xFF0F172A),
          Color(0xFF06090F),
        ],
      ).createShader(rect);
    canvas.drawRect(rect, bg);

    final horizon = rect.height * 0.62;
    canvas.drawLine(
      Offset(0, horizon),
      Offset(rect.width, horizon),
      Paint()
        ..color = Colors.white.withValues(alpha: 0.12)
        ..strokeWidth = 1.0,
    );
    final peak = Path()
      ..moveTo(0, rect.height)
      ..lineTo(0, horizon + 12)
      ..lineTo(rect.width * 0.28, rect.height * 0.44)
      ..lineTo(rect.width * 0.56, horizon - 4)
      ..lineTo(rect.width * 0.80, rect.height * 0.49)
      ..lineTo(rect.width, horizon)
      ..lineTo(rect.width, rect.height)
      ..close();
    canvas.drawPath(peak, Paint()..color = const Color(0xFF070C16));
  }

  void _paintVault(Canvas canvas, Rect rect) {
    final bg = Paint()
      ..shader = const LinearGradient(
        begin: Alignment.topLeft,
        end: Alignment.bottomRight,
        colors: [Color(0xFF1F2026), Color(0xFF111216)],
      ).createShader(rect);
    canvas.drawRect(rect, bg);
  }

  void _paintPixelVeil(Canvas canvas, Size size) {
    const step = 12.0;
    final p1 = Paint()..color = Colors.white.withValues(alpha: 0.12);
    final p2 = Paint()..color = Colors.white.withValues(alpha: 0.05);
    for (var y = 0.0; y < size.height; y += step) {
      for (var x = 0.0; x < size.width; x += step) {
        final odd = (((x / step).floor() + (y / step).floor()) % 2) == 0;
        canvas.drawRect(
          Rect.fromLTWH(x + 1, y + 1, step - 3, step - 3),
          odd ? p1 : p2,
        );
      }
    }
  }

  @override
  bool shouldRepaint(covariant _CinemaScenePainter oldDelegate) {
    return oldDelegate.scene != scene ||
        oldDelegate.phase != phase ||
        oldDelegate.pixelVeil != pixelVeil;
  }
}
