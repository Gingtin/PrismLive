import 'dart:ui' as ui;
import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/scheduler.dart';

/// Render configuration bound to `ScenePreset` (e.g., Gaming full vs. Travel subtle vs. Music off).
@immutable
class DanmakuRenderConfig {
  const DanmakuRenderConfig({
    this.enabled = true,
    this.opacity = 0.85,
    this.fontSize = 16.0,
    this.areaFraction = 0.5,
    this.scrollDurationSeconds = 7.5,
    this.priorityOnly = false,
  });

  final bool enabled;
  final double opacity;
  final double fontSize;
  final double areaFraction;
  final double scrollDurationSeconds;
  final bool priorityOnly;

  DanmakuRenderConfig copyWith({
    bool? enabled,
    double? opacity,
    double? fontSize,
    double? areaFraction,
    double? scrollDurationSeconds,
    bool? priorityOnly,
  }) {
    return DanmakuRenderConfig(
      enabled: enabled ?? this.enabled,
      opacity: opacity ?? this.opacity,
      fontSize: fontSize ?? this.fontSize,
      areaFraction: areaFraction ?? this.areaFraction,
      scrollDurationSeconds:
          scrollDurationSeconds ?? this.scrollDurationSeconds,
      priorityOnly: priorityOnly ?? this.priorityOnly,
    );
  }
}

class DanmakuItem {
  const DanmakuItem({
    required this.id,
    required this.text,
    this.sender = '',
    this.kind = 'chat',
    this.repeatCount = 1,
    this.timestampMs = 0,
    this.color = Colors.white,
    this.isPriority = false,
  });

  final int id;
  final String text;
  final String sender;
  final String kind;
  final int repeatCount;
  final int timestampMs;
  final Color color;
  final bool isPriority;

  String get displayText => repeatCount > 1 ? '$text ×$repeatCount' : text;
}

class ActiveDanmaku {
  ActiveDanmaku({
    required this.item,
    required this.trackIndex,
    required this.x,
    required this.speedPxPerSec,
    required this.width,
    required this.height,
    this.paragraph,
  });

  final DanmakuItem item;
  final int trackIndex;
  double x;
  final double speedPxPerSec;
  final double width;
  final double height;

  /// Pre-laid-out `ui.Paragraph` cached once on spawn so every 120Hz frame
  /// performs only pure float arithmetic + `canvas.drawParagraph` (zero layout/GC).
  ui.Paragraph? paragraph;
}

/// Pure, widget-free track collision scheduler tested independently of Flutter rendering.
class DanmakuTrackScheduler {
  DanmakuTrackScheduler({this.maxActive = 120, this.minGapPx = 28.0});

  final int maxActive;
  final double minGapPx;
  final List<ActiveDanmaku> active = <ActiveDanmaku>[];

  /// Attempts to assign a non-overlapping track for an incoming danmaku.
  /// Returns `null` if all tracks are congested (graceful drop, never stutters).
  int? allocateTrack({
    required double viewportWidth,
    required int trackCount,
    required double itemWidth,
    required double speedPxPerSec,
    required bool isPriority,
  }) {
    if (trackCount <= 0 || viewportWidth <= 0) return null;
    if (!isPriority && active.length >= maxActive) return null;

    for (var track = 0; track < trackCount; track++) {
      var trackFree = true;
      for (final existing in active) {
        if (existing.trackIndex != track) continue;
        final existingTail = existing.x + existing.width;
        if (existingTail + minGapPx > viewportWidth) {
          trackFree = false;
          break;
        }
        // Prevent faster incoming bullet from catching up before existing leaves left edge.
        if (speedPxPerSec > existing.speedPxPerSec) {
          final existingRemainingSec =
              existingTail / existing.speedPxPerSec.clamp(1.0, 10000.0);
          final catchUpDistance =
              (speedPxPerSec - existing.speedPxPerSec) * existingRemainingSec;
          if (catchUpDistance >= (viewportWidth - existingTail - minGapPx)) {
            trackFree = false;
            break;
          }
        }
      }
      if (trackFree) return track;
    }
    return isPriority ? 0 : null;
  }

  /// Advances all active bullets by `dtSeconds` and sweeps off-screen entries in-place.
  void step(double dtSeconds) {
    if (dtSeconds <= 0 || active.isEmpty) return;
    // Clamp dt to avoid giant jumps after OS app resume
    final clampedDt = dtSeconds.clamp(0.0, 0.1);
    var writeIdx = 0;
    for (var i = 0; i < active.length; i++) {
      final item = active[i];
      item.x -= item.speedPxPerSec * clampedDt;
      if (item.x + item.width > -16.0) {
        active[writeIdx++] = item;
      } else {
        item.paragraph?.dispose();
        item.paragraph = null;
      }
    }
    if (writeIdx < active.length) {
      active.removeRange(writeIdx, active.length);
    }
  }

  void clear() {
    for (final item in active) {
      item.paragraph?.dispose();
    }
    active.clear();
  }
}

/// 120Hz zero-widget-rebuild Canvas danmaku layer isolated inside its own `RepaintBoundary`.
/// Automatically suspends its `Ticker` when disabled to eliminate idle GPU/CPU drain.
class DanmakuCanvasOverlay extends StatefulWidget {
  const DanmakuCanvasOverlay({
    super.key,
    required this.configListenable,
    required this.drainFrameBatch,
  });

  final ValueListenable<DanmakuRenderConfig> configListenable;

  /// Called once per vsync frame to pull a bounded batch from Rust `danmaku_session_drain_frame`.
  final List<DanmakuItem> Function(int maxBatch) drainFrameBatch;

  @override
  State<DanmakuCanvasOverlay> createState() => _DanmakuCanvasOverlayState();
}

class _DanmakuCanvasOverlayState extends State<DanmakuCanvasOverlay>
    with SingleTickerProviderStateMixin {
  late final Ticker _ticker;
  final DanmakuTrackScheduler _scheduler = DanmakuTrackScheduler();
  final ValueNotifier<int> _frameTick = ValueNotifier<int>(0);
  Duration _lastElapsed = Duration.zero;
  Size _viewport = Size.zero;

  @override
  void initState() {
    super.initState();
    _ticker = createTicker(_onTick);
    widget.configListenable.addListener(_onConfigChanged);
    _syncTickerState();
  }

  @override
  void didUpdateWidget(covariant DanmakuCanvasOverlay oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.configListenable != widget.configListenable) {
      oldWidget.configListenable.removeListener(_onConfigChanged);
      widget.configListenable.addListener(_onConfigChanged);
      _syncTickerState();
    }
  }

  void _onConfigChanged() {
    _syncTickerState();
  }

  void _syncTickerState() {
    final enabled = widget.configListenable.value.enabled;
    if (enabled) {
      if (!_ticker.isActive) {
        _lastElapsed = Duration.zero;
        _ticker.start();
      }
    } else {
      if (_ticker.isActive) {
        _ticker.stop();
      }
      if (_scheduler.active.isNotEmpty) {
        _scheduler.clear();
        _frameTick.value++;
      }
    }
  }

  void _onTick(Duration elapsed) {
    final dt = _lastElapsed == Duration.zero
        ? 1 / 60
        : (elapsed - _lastElapsed).inMicroseconds / 1000000.0;
    _lastElapsed = elapsed;

    final cfg = widget.configListenable.value;
    if (!cfg.enabled) {
      _syncTickerState();
      return;
    }

    _scheduler.step(dt);

    if (_viewport.width > 0 && _viewport.height > 0) {
      final lineHeight = cfg.fontSize * 1.45;
      final trackCount = ((_viewport.height * cfg.areaFraction) / lineHeight)
          .floor()
          .clamp(1, 18);

      final incoming = widget.drainFrameBatch(6);
      for (final item in incoming) {
        if (cfg.priorityOnly && !item.isPriority) continue;

        final paragraph = _buildParagraph(item, cfg);
        final width = paragraph.maxIntrinsicWidth;
        final height = paragraph.height;
        final speed =
            (_viewport.width + width) /
            cfg.scrollDurationSeconds.clamp(3.0, 15.0);

        final track = _scheduler.allocateTrack(
          viewportWidth: _viewport.width,
          trackCount: trackCount,
          itemWidth: width,
          speedPxPerSec: speed,
          isPriority: item.isPriority,
        );
        if (track == null) {
          paragraph.dispose();
          continue;
        }

        _scheduler.active.add(
          ActiveDanmaku(
            item: item,
            trackIndex: track,
            x: _viewport.width + 8.0,
            speedPxPerSec: speed,
            width: width,
            height: height,
            paragraph: paragraph,
          ),
        );
      }
    }

    if (_scheduler.active.isNotEmpty) {
      _frameTick.value++;
    }
  }

  ui.Paragraph _buildParagraph(DanmakuItem item, DanmakuRenderConfig cfg) {
    final builder =
        ui.ParagraphBuilder(
          ui.ParagraphStyle(
            maxLines: 1,
            fontSize: item.isPriority ? cfg.fontSize + 1.5 : cfg.fontSize,
            fontWeight: item.isPriority ? FontWeight.w700 : FontWeight.w600,
          ),
        )..pushStyle(
          ui.TextStyle(
            color: item.color.withValues(alpha: cfg.opacity.clamp(0.1, 1.0)),
            shadows: const [
              Shadow(
                offset: Offset(0, 1),
                blurRadius: 2.5,
                color: Color(0xCC000000),
              ),
            ],
          ),
        );
    builder.addText(item.displayText);
    final paragraph = builder.build();
    paragraph.layout(const ui.ParagraphConstraints(width: double.infinity));
    return paragraph;
  }

  @override
  void dispose() {
    widget.configListenable.removeListener(_onConfigChanged);
    _ticker.dispose();
    _scheduler.clear();
    _frameTick.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return RepaintBoundary(
      child: LayoutBuilder(
        builder: (context, constraints) {
          _viewport = constraints.biggest;
          return IgnorePointer(
            child: CustomPaint(
              size: Size.infinite,
              painter: _DanmakuPainter(
                repaint: _frameTick,
                scheduler: _scheduler,
                configListenable: widget.configListenable,
              ),
            ),
          );
        },
      ),
    );
  }
}

class _DanmakuPainter extends CustomPainter {
  _DanmakuPainter({
    required Listenable repaint,
    required this.scheduler,
    required this.configListenable,
  }) : super(repaint: repaint);

  static final Paint _priorityFillPaint = Paint()
    ..color = const Color(0xA61C1C1E);
  static final Paint _priorityBorderPaint = Paint()
    ..color = const Color(0x55FFD60A)
    ..style = PaintingStyle.stroke
    ..strokeWidth = 1.0;

  final DanmakuTrackScheduler scheduler;
  final ValueListenable<DanmakuRenderConfig> configListenable;

  @override
  void paint(Canvas canvas, Size size) {
    final cfg = configListenable.value;
    if (!cfg.enabled || scheduler.active.isEmpty) return;

    final lineHeight = cfg.fontSize * 1.45;
    for (final entry in scheduler.active) {
      final p = entry.paragraph;
      if (p == null) continue;
      final y = 12.0 + entry.trackIndex * lineHeight;
      if (y + entry.height > size.height) continue;

      if (entry.item.isPriority) {
        final rrect = RRect.fromRectAndRadius(
          Rect.fromLTWH(
            entry.x - 10,
            y - 3,
            entry.width + 20,
            entry.height + 6,
          ),
          const Radius.circular(999),
        );
        canvas.drawRRect(rrect, _priorityFillPaint);
        canvas.drawRRect(rrect, _priorityBorderPaint);
      }
      canvas.drawParagraph(p, Offset(entry.x, y));
    }
  }

  @override
  bool shouldRepaint(covariant _DanmakuPainter oldDelegate) => false;
}
