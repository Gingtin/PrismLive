import 'dart:async';
import 'dart:developer' as developer;

import 'package:audio_session/audio_session.dart';
import 'package:flutter/widgets.dart';
import 'package:pure_live/features/multiview/logic/multiview_controller.dart';
import 'package:pure_live/shared/audio/audio_focus.dart';

/// System audio focus manager for multi-view playback (Android/iOS):
/// requests focus when any cell is actively playing, pauses all active cells
/// permanently on headphone unplug (`becomingNoisy`) or permanent focus loss,
/// pauses & resumes across transient calls/alarms, and ducks audible output
/// without mutating per-room user volume settings.
class MultiviewAudioFocus with WidgetsBindingObserver {
  /// Creates the focus coordinator over [controller]; call [start].
  new({required this.controller, required this.port, this.mayPlayNow, bool mixWithOthers = false, this.mixingChanges})
    : _mixing = mixWithOthers;

  /// The multi-view controller.
  final MultiviewController controller;

  /// The system's audio focus port.
  final AudioFocusPort port;

  /// Whether playback may resume right now; null resumes unconditionally.
  final bool Function()? mayPlayNow;

  /// Runtime coexistence setting stream.
  final Stream<bool>? mixingChanges;

  bool _mixing;
  final List<StreamSubscription<Object?>> _subscriptions = [];
  Future<void> _queue = Future.value();
  bool _started = false;
  bool _disposed = false;
  bool _observing = false;

  bool _active = false;
  bool _wasActive = false;
  bool _resuming = false;
  bool _pausedByFocus = false;
  Set<int> _pausedIds = const {};
  Set<int> _resumeWhenBackIds = const {};

  /// Changes media coexistence without automatically resuming paused cells.
  void setMixing({required bool enabled}) {
    if (_disposed || _mixing == enabled) return;
    _mixing = enabled;
    _enqueue(() async {
      if (port case final AudioMixingPort configurable) {
        await configurable.configureMixing(enabled: _mixing);
      }
      if (controller.hasActivePlayback) {
        await _activate(active: false);
        _active = true;
        await _activate(active: true);
      }
    });
  }

  /// Starts observing controller playback and system audio focus events.
  void start({bool observeLifecycle = true}) {
    if (_started || _disposed) return;
    _started = true;
    controller.addListener(_onController);
    if (mixingChanges case final changes?) {
      _subscriptions.add(changes.listen((enabled) => setMixing(enabled: enabled)));
    }
    _subscriptions
      ..add(port.interruptions.listen(_onInterruption, onError: _onPortError))
      ..add(port.becomingNoisy.listen((_) => _enqueue(_onNoisy), onError: _onPortError));
    if (observeLifecycle) {
      WidgetsBinding.instance.addObserver(this);
      _observing = true;
    }
    _onController();
  }

  void _onPortError(Object error) => developer.log('Multiview audio session failed: $error', name: 'audio_focus');

  void _onController() {
    if (_disposed) return;
    final active = controller.hasActivePlayback;
    if (active && !_wasActive && !_resuming) {
      _pausedByFocus = false;
      _pausedIds = const {};
      _resumeWhenBackIds = const {};
    }
    if (active && !_active) {
      _active = true;
      _enqueue(() => _activate(active: true));
    }
    _wasActive = active;
  }

  void _onInterruption(AudioInterruptionEvent event) {
    switch ((event.begin, event.type)) {
      case (true, AudioInterruptionType.pause):
        _enqueue(_pauseForInterruption);
      case (true, AudioInterruptionType.unknown):
        _active = false;
        if (_mixing) return;
        _enqueue(_pausePermanently);
      case (true, AudioInterruptionType.duck):
        _enqueue(() async => controller.setDuckFactor(RoomAudioFocus.duckFactor));
      case (false, AudioInterruptionType.duck):
        _enqueue(() async => controller.setDuckFactor(1));
      case (false, _):
        _enqueue(_interruptionEnded);
    }
  }

  Future<void> _pauseForInterruption() async {
    _resumeWhenBackIds = const {};
    if (!controller.hasActivePlayback) return;
    final paused = await controller.pauseAll();
    if (paused.isNotEmpty) {
      _pausedIds = paused;
      _pausedByFocus = true;
    }
  }

  Future<void> _pausePermanently() async {
    _pausedByFocus = false;
    _pausedIds = const {};
    _resumeWhenBackIds = const {};
    if (controller.hasActivePlayback) {
      await controller.pauseAll();
    }
  }

  Future<void> _interruptionEnded() async {
    if (!_pausedByFocus) return;
    final ids = _pausedIds;
    _pausedByFocus = false;
    _pausedIds = const {};
    if (ids.isEmpty) return;
    if (mayPlayNow?.call() ?? true) {
      _resuming = true;
      try {
        await controller.resumeCells(ids);
      } finally {
        _resuming = false;
      }
    } else {
      _resumeWhenBackIds = ids;
    }
  }

  Future<void> _onNoisy() async {
    await _pausePermanently();
  }

  Future<void> _activate({required bool active}) async {
    try {
      if (active) {
        if (port case final AudioMixingPort configurable) {
          await configurable.configureMixing(enabled: _mixing);
        }
      }
      final granted = await port.activate(active: active);
      if (active && !granted) developer.log('Multiview audio focus was not granted', name: 'audio_focus');
    } on Object catch (error, stack) {
      developer.log('Multiview audio focus failed: $error', name: 'audio_focus', stackTrace: stack);
    }
  }

  void _enqueue(Future<void> Function() operation) {
    _queue = _queue.then((_) async {
      if (_disposed) return;
      try {
        await operation();
      } on Object catch (error, stack) {
        developer.log('Multiview audio focus event failed: $error', name: 'audio_focus', stackTrace: stack);
      }
    });
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    if (state == AppLifecycleState.resumed) onAppResumed();
  }

  /// Resumes cells paused by a transient interruption once back in foreground.
  @visibleForTesting
  void onAppResumed() {
    if (_resumeWhenBackIds.isEmpty) return;
    _enqueue(() async {
      final ids = _resumeWhenBackIds;
      _resumeWhenBackIds = const {};
      if (ids.isEmpty) return;
      _resuming = true;
      try {
        await controller.resumeCells(ids);
      } finally {
        _resuming = false;
      }
    });
  }

  /// Releases focus subscriptions and returns system audio focus.
  Future<void> dispose() async {
    if (_disposed) return;
    controller.removeListener(_onController);
    if (_observing) WidgetsBinding.instance.removeObserver(this);
    for (final subscription in _subscriptions) {
      unawaited(subscription.cancel());
    }
    _subscriptions.clear();
    await _queue;
    _disposed = true;
    controller.setDuckFactor(1);
    if (_active) {
      _active = false;
      await _activate(active: false);
    }
  }
}
