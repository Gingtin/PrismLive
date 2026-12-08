import 'dart:async';
import 'dart:ui' as ui;

import 'package:flutter/foundation.dart';
import 'package:flutter/gestures.dart';
import 'package:flutter/material.dart';
import 'package:flutter/scheduler.dart';
import 'package:flutter/services.dart';
import 'package:live_store/live_store.dart';
import 'package:live_ui/live_ui.dart';
import 'package:pure_live/app/app_log.dart';
import 'package:pure_live/features/live_play/logic/background_playback.dart';
import 'package:pure_live/features/live_play/logic/room_controller.dart';
import 'package:pure_live/features/live_play/logic/room_layout.dart';
import 'package:pure_live/features/live_play/player/room_swipe.dart';

/// The icon of a gesture's [level] (3.x `BrightnessVolumnDargArea`: none,
/// under half, half and more).
IconData gestureLevelIcon(GestureLevel gesture, double level) => switch (gesture) {
  GestureLevel.volume =>
    level <= 0
        ? AppIcons.volumeMute
        : level < 0.5
        ? AppIcons.volumeDown
        : AppIcons.volumeUp,
  GestureLevel.brightness =>
    level <= 0
        ? AppIcons.brightnessLow
        : level < 0.5
        ? AppIcons.brightnessMedium
        : AppIcons.brightnessHigh,
};

/// What a gesture changes.
enum GestureLevel {
  /// The volume (the phone's media volume, else the player's).
  volume,

  /// The window's brightness (phones).
  brightness,
}

/// Volume and brightness gestures over the picture (3.x `VideoController`
/// drag handling and `volume_control.dart`): on phones a vertical drag on
/// the right half changes the media volume and on the left half the
/// brightness; with a mouse the wheel changes the player's volume, kept as
/// the room's. A level bar shows while it changes. With a [swipe] (the
/// portrait fullscreen opened from a list, U.2b2) the picture is in thirds:
/// brightness on the left, the room on the middle, volume on the right.
class PlayerGestureLayer extends StatefulWidget {
  /// Wraps [child].
  const new({
    required this.controller,
    required this.child,
    this.enabled = true,
    this.onSwipeUp,
    this.swipe,
    super.key,
  });

  /// The room.
  final LiveRoomController controller;

  /// The picture and its tap handling.
  final Widget child;

  /// Off while the controls are locked.
  final bool enabled;

  /// The portrait fullscreen: an upward swipe from the lowest
  /// [portraitRestoreZone] brings the panel back (3.x
  /// `BrightnessVolumnDargArea._onVerticalDragStart`).
  final VoidCallback? onSwipeUp;

  /// The swipe between rooms; null without one.
  final RoomSwipeController? swipe;

  @override
  State<PlayerGestureLayer> createState() => PlayerGestureLayerState();
}

/// The state of [PlayerGestureLayer]; [nudgeVolume] serves the mouse wheel.
class PlayerGestureLayerState extends State<PlayerGestureLayer> {
  GestureLevel? _showing;
  double _level = 0;
  final ValueNotifier<({GestureLevel kind, double level})?> _hud = ValueNotifier(null);
  int _lastHapticStep = -1;
  Timer? _hide;
  Timer? _save;

  GestureLevel? _dragging;
  double? _restoring;

  /// The level a drag starts from is being read (the system's volume or
  /// brightness): retain moves until it arrives, without starting from 0.
  bool _reading = false;
  int _dragEpoch = 0;
  double _pendingDelta = 0;
  double _pendingMinimum = 0;
  double _pendingMaximum = 1;
  bool _pendingMoved = false;
  bool _reportedUpdate = false;

  /// A drag in the middle third moves between rooms (U.2b2).
  bool _switching = false;

  /// Where the finger went down, down the screen (A07.15): the drag starts
  /// only after the finger has moved, by then out of the system's edge.
  Offset? _downPosition;
  Offset? _pointerPosition;

  /// The frame callback that tells the system the level a drag set, or
  /// null (research 2026-10-02 S9: a touch screen sampling at 240 or 480 Hz
  /// moves several times a frame; the system hears the latest once).
  int? _sending;

  /// What the drag set and the system has not heard yet.
  GestureLevel? _unsent;

  bool get _systemVolume => DeviceControls.available;

  void _trace(String phase, {GestureLevel? kind}) {
    if (defaultTargetPlatform != TargetPlatform.iOS) return;
    AppLog.instance.info('gesture', 'gesture-input phase=$phase enabled=${widget.enabled} kind=${kind?.name ?? "-"}');
  }

  @override
  void initState() {
    super.initState();
    _trace('attached');
  }

  @override
  void didUpdateWidget(covariant PlayerGestureLayer oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.enabled != widget.enabled) _trace('enabled-changed');
    if (oldWidget.enabled && !widget.enabled) _onDragCancel();
  }

  @override
  void dispose() {
    _dragEpoch++;
    if (_sending case final id?) SchedulerBinding.instance.cancelFrameCallbackWithId(id);
    if (_unsent case final kind?) unawaited(_send(kind, _level));
    _hide?.cancel();
    _hud.dispose();
    if (_save?.isActive ?? false) {
      _save!.cancel();
      unawaited(widget.controller.saveVolume());
    }
    super.dispose();
  }

  void _show(GestureLevel kind, double level) {
    _hide?.cancel();
    final clamped = level.clamp(0.0, 1.0);
    final step = (clamped * 20).round();
    if (step != _lastHapticStep) {
      _lastHapticStep = step;
      var haptic = true;
      try {
        haptic = widget.controller.store.settings.get(Settings.playerHapticFeedback);
      } on Object {
        // Mock controllers in gesture unit tests may omit store.
      }
      if (haptic) {
        if (step == 0 || step == 20) {
          unawaited(HapticFeedback.mediumImpact());
        } else {
          unawaited(HapticFeedback.selectionClick());
        }
      }
    }
    _showing = kind;
    _level = clamped;
    _hud.value = (kind: kind, level: clamped);
    _hide = Timer(const Duration(seconds: 1), () {
      if (mounted) {
        _showing = null;
        _hud.value = null;
      }
    });
  }

  Future<double> _current(GestureLevel kind) async => switch (kind) {
    GestureLevel.volume when _systemVolume => await DeviceControls.volume() ?? widget.controller.volume,
    GestureLevel.volume => widget.controller.volume,
    GestureLevel.brightness => await DeviceControls.brightness() ?? 0.5,
  };

  Future<void> _apply(GestureLevel kind, double value) async {
    final level = value.clamp(0.0, 1.0);
    _show(kind, level);
    await _send(kind, level);
  }

  /// Shows [kind]'s level at once and tells the system with the next frame.
  void _applySoon(GestureLevel kind) {
    if (!_reportedUpdate) {
      _reportedUpdate = true;
      _trace('update', kind: kind);
    }
    _show(kind, _level);
    _unsent = kind;
    _sending ??= SchedulerBinding.instance.scheduleFrameCallback((_) {
      _sending = null;
      final unsent = _unsent;
      _unsent = null;
      if (unsent != null && mounted) unawaited(_send(unsent, _level));
    });
  }

  /// Tells the system (or the player) [kind]'s [level].
  Future<void> _send(GestureLevel kind, double level) async {
    switch (kind) {
      case GestureLevel.volume when _systemVolume:
        await DeviceControls.setVolume(level);
      case GestureLevel.volume:
        await widget.controller.setVolume(level);
        // The player's volume is the room's: kept once the wheel rests.
        _save?.cancel();
        _save = Timer(const Duration(milliseconds: 600), () => unawaited(widget.controller.saveVolume()));
      case GestureLevel.brightness:
        await DeviceControls.setBrightness(level);
    }
  }

  /// Changes the volume by [delta] (arrow keys, the mouse wheel).
  /// A phone's system volume shows its level in the middle; a computer's
  /// player volume is shown by the bar's own slider, not over the picture
  /// (issue #12: "影响了视觉感官").
  Future<void> nudgeVolume(double delta) async {
    if (!_systemVolume) {
      // PlaybackSession updates its state before awaiting the engine. Quick
      // notches add up there, including any intervening slider or mute change.
      final level = (widget.controller.volume + delta).clamp(0.0, 1.0);
      await _send(GestureLevel.volume, level);
      return;
    }
    final now = _showing == GestureLevel.volume ? _level : await _current(GestureLevel.volume);
    await _apply(GestureLevel.volume, now + delta);
  }

  void _onDragStart(DragStartDetails details) {
    final size = context.size ?? Size.zero;
    final epoch = ++_dragEpoch;
    _reportedUpdate = false;
    _trace('start');
    _reading = false;
    _lastHapticStep = -1;
    _pendingDelta = 0;
    _pendingMinimum = 0;
    _pendingMaximum = 1;
    _pendingMoved = false;
    _restoring = null;
    _dragging = null;
    _switching = false;
    final movement = (_pointerPosition ?? details.globalPosition) - (_downPosition ?? details.globalPosition);
    // Coalesced events can cross both slop thresholds at once. Keep a
    // mainly horizontal swipe from winning the vertical control path.
    if (movement.dx.abs() > movement.dy.abs()) {
      _trace('horizontal');
      return;
    }
    if (widget.onSwipeUp != null &&
        details.localPosition.dy >= size.height - portraitRestoreZone &&
        movement.dy <= 0) {
      _restoring = 0;
      _trace('restore-panel');
      return;
    }
    // A07.15: going home, pulling down the status bar, or swiping from the
    // side back edge changes nothing. Global, since the picture need not fill
    // the screen; the portrait fullscreen's restore above goes first (A07.15 c2).
    final down = _downPosition ?? details.globalPosition;
    final screen = MediaQuery.sizeOf(context);
    final edges = MediaQuery.systemGestureInsetsOf(context);
    final android = defaultTargetPlatform == TargetPlatform.android;
    if (inSystemGestureArea(
      globalY: down.dy,
      screenHeight: screen.height,
      insets: (top: edges.top, bottom: edges.bottom),
      bottomFallback: android ? androidGestureFallback : 0,
      globalX: down.dx,
      screenWidth: screen.width,
      horizontalInsets: (left: edges.left, right: edges.right),
      horizontalFallback: android ? androidHorizontalGestureFallback : 0,
    )) {
      _trace('system-edge');
      return;
    }
    final swipe = widget.swipe;
    final drag = pictureDragAt(x: details.localPosition.dx, width: size.width, switchRooms: swipe != null);
    if (drag == PictureDrag.switchRoom) {
      _switching = true;
      swipe?.start();
      return;
    }
    if (!DeviceControls.available) return;
    final kind = drag == PictureDrag.brightness ? GestureLevel.brightness : GestureLevel.volume;
    _dragging = kind;
    _reading = true;
    _trace('reading', kind: kind);
    unawaited(
      _current(kind).then((value) {
        if (!mounted || epoch != _dragEpoch || !widget.enabled) return;
        _reading = false;
        _trace('baseline', kind: kind);
        _level = (value + _pendingDelta).clamp(_pendingMinimum, _pendingMaximum);
        // A normal release keeps the moves already made. Cancellation,
        // locking, disposal or a newer drag invalidate this read instead.
        if (_pendingMoved) _applySoon(kind);
      }),
    );
  }

  void _onDragEnd(DragEndDetails details) {
    if (_switching) {
      _switching = false;
      widget.swipe?.end(details.primaryVelocity ?? 0);
      return;
    }
    final restoring = _restoring;
    _restoring = null;
    _dragging = null;
    if (restoring != null && swipeRestoresPanel(upward: restoring, velocity: details.primaryVelocity ?? 0)) {
      widget.onSwipeUp?.call();
    }
  }

  void _onDragUpdate(DragUpdateDetails details) {
    if (_switching) {
      widget.swipe?.update(details.delta.dy);
      return;
    }
    if (_restoring case final upward?) {
      _restoring = (upward - details.delta.dy).clamp(0.0, double.infinity);
      return;
    }
    final kind = _dragging;
    final height = context.size?.height ?? 0;
    if (kind == null || height <= 0) return;
    // A full-height drag moves the level by 1.2 (3.x).
    final delta = -details.delta.dy / height * 1.2;
    if (_reading) {
      _pendingMoved = true;
      _pendingDelta += delta;
      // Compose the same per-move clamping as an immediately available
      // baseline, including reversing after reaching either boundary.
      _pendingMinimum = (_pendingMinimum + delta).clamp(0.0, 1.0);
      _pendingMaximum = (_pendingMaximum + delta).clamp(0.0, 1.0);
      return;
    }
    _level = (_level + delta).clamp(0.0, 1.0);
    _applySoon(kind);
  }

  void _onDragCancel() {
    _dragEpoch++;
    _reading = false;
    _dragging = null;
    _restoring = null;
    if (_switching) widget.swipe?.cancel();
    _switching = false;
    if (_sending case final id?) SchedulerBinding.instance.cancelFrameCallbackWithId(id);
    _sending = null;
    _unsent = null;
  }

  @override
  Widget build(BuildContext context) {
    final mobile = DeviceControls.available;
    var content = widget.child;
    if (widget.enabled && (mobile || widget.onSwipeUp != null || widget.swipe != null)) {
      content = GestureDetector(
        behavior: HitTestBehavior.translucent,
        // Retain movement before the competing recognizers resolve, including
        // delayed native baseline reads and the portrait restore edge.
        dragStartBehavior: DragStartBehavior.down,
        onVerticalDragDown: (details) {
          _downPosition = details.globalPosition;
          _pointerPosition = details.globalPosition;
          _trace('down');
        },
        // Resolve a horizontal gesture before later vertical finger drift
        // reaches the volume, brightness or portrait-room swipe threshold.
        onHorizontalDragStart: (_) => _onDragCancel(),
        onVerticalDragStart: _onDragStart,
        onVerticalDragUpdate: _onDragUpdate,
        onVerticalDragEnd: _onDragEnd,
        onVerticalDragCancel: _onDragCancel,
        child: content,
      );
    }
    if (widget.enabled) {
      content = Listener(
        behavior: HitTestBehavior.translucent,
        // An accepted drag receives onEnd even for PointerCancelEvent.
        onPointerCancel: (_) => _onDragCancel(),
        // Raw coordinates still include horizontal displacement when a single
        // event crosses both recognizers' thresholds.
        onPointerMove: (event) => _pointerPosition = event.position,
        onPointerSignal: (event) {
          if (event is PointerScrollEvent && event.scrollDelta.dy != 0) {
            unawaited(nudgeVolume(event.scrollDelta.dy > 0 ? -0.05 : 0.05));
          }
        },
        child: content,
      );
    }
    return Stack(
      fit: StackFit.expand,
      children: [
        content,
        ValueListenableBuilder<({GestureLevel kind, double level})?>(
          valueListenable: _hud,
          builder: (context, hud, _) {
            if (hud == null) return const SizedBox.shrink();
            return RepaintBoundary(
              child: IgnorePointer(
                child: Center(
                  child: ClipRRect(
                    borderRadius: BorderRadius.circular(28),
                    child: BackdropFilter(
                      filter: ui.ImageFilter.blur(sigmaX: 16, sigmaY: 16),
                      child: Container(
                        key: ValueKey('gesture-level-${hud.kind.name}'),
                        decoration: BoxDecoration(
                          color: Colors.black.withValues(alpha: 0.65),
                          borderRadius: BorderRadius.circular(28),
                          border: Border.all(color: Colors.white.withValues(alpha: 0.16), width: 0.8),
                          boxShadow: [
                            BoxShadow(
                              color: Colors.black.withValues(alpha: 0.3),
                              blurRadius: 16,
                              offset: const Offset(0, 4),
                            ),
                          ],
                        ),
                        padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 12),
                        child: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Icon(gestureLevelIcon(hud.kind, hud.level), color: Colors.white, size: 22),
                            const SizedBox(width: 12),
                            SizedBox(
                              width: 110,
                              height: 6,
                              child: ClipRRect(
                                borderRadius: BorderRadius.circular(3),
                                child: LinearProgressIndicator(
                                  value: hud.level,
                                  minHeight: 6,
                                  backgroundColor: Colors.white.withValues(alpha: 0.22),
                                  valueColor: AlwaysStoppedAnimation<Color>(
                                    Theme.of(context).colorScheme.primary.withValues(alpha: 0.95),
                                  ),
                                ),
                              ),
                            ),
                            const SizedBox(width: 12),
                            Text(
                              '${(hud.level * 100).round()}%',
                              style: Theme.of(context).textTheme.titleSmall?.emphasis.tabular
                                  .copyWith(color: Colors.white, fontWeight: FontWeight.bold, letterSpacing: 0.5),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ),
                ),
              ),
            );
          },
        ),
      ],
    );
  }
}
