import 'dart:async';
import 'package:flutter/foundation.dart';

/// Single source of truth for player overlay, gesture-lock, transient gesture HUD,
/// zero-copy recording session state, and multi-device controls.
enum PlayerOverlayState { hidden, visible, locked, sheetOpen }

enum PlayerAction {
  tapCanvas,
  doubleTapCanvas,
  pointerHover,
  togglePlayPause,
  toggleMute,
  toggleDanmaku,
  toggleLock,
  toggleFullscreen,
  toggleRecording,
  openSheet,
  closeSheet,
  adjustVolume,
  adjustBrightness,
}

enum GestureFeedbackKind { volume, brightness, statusToast }

enum RecordingFormat {
  flv('FLV', '零拷贝直出，兼容全部国内直播流'),
  fmp4('fMP4', '分段容错，断电不丢片头'),
  ts('MPEG-TS', 'IPTV 与 HLS 直播流原生封装');

  const RecordingFormat(this.label, this.description);
  final String label;
  final String description;
}

@immutable
class GestureFeedbackState {
  const GestureFeedbackState({
    required this.kind,
    required this.label,
    this.value,
  });

  final GestureFeedbackKind kind;
  final String label;
  final double? value;
}

class PlayerInteractionController extends ChangeNotifier {
  PlayerInteractionController({
    this.autoHideDuration = const Duration(seconds: 3),
    this.feedbackDuration = const Duration(milliseconds: 1100),
    bool initialDanmakuEnabled = true,
    bool autoHideOnStart = true,
  }) : _danmakuEnabled = initialDanmakuEnabled {
    if (autoHideOnStart) {
      _scheduleAutoHide();
    }
  }

  final Duration autoHideDuration;
  final Duration feedbackDuration;

  PlayerOverlayState _overlayState = PlayerOverlayState.visible;
  bool _isPlaying = true;
  bool _isMuted = false;
  bool _danmakuEnabled;
  bool _isFullscreen = false;
  bool _isRecording = false;
  RecordingFormat _recordingFormat = RecordingFormat.flv;
  int _recordingSplitMinutes = 60;
  Duration _recordingElapsed = Duration.zero;
  double _volume = 0.8;
  double _brightness = 0.7;
  GestureFeedbackState? _gestureFeedback;
  Timer? _hideTimer;
  Timer? _feedbackTimer;
  Timer? _recordingTimer;

  PlayerOverlayState get overlayState => _overlayState;
  bool get isLocked => _overlayState == PlayerOverlayState.locked;
  bool get isPlaying => _isPlaying;
  bool get isMuted => _isMuted;
  bool get danmakuEnabled => _danmakuEnabled;
  bool get isFullscreen => _isFullscreen;
  bool get isRecording => _isRecording;
  RecordingFormat get recordingFormat => _recordingFormat;
  int get recordingSplitMinutes => _recordingSplitMinutes;
  Duration get recordingElapsed => _recordingElapsed;
  double get volume => _volume;
  double get brightness => _brightness;
  GestureFeedbackState? get gestureFeedback => _gestureFeedback;

  String get formattedRecordingElapsed {
    final totalSec = _recordingElapsed.inSeconds;
    final hours = totalSec ~/ 3600;
    final mins = (totalSec % 3600) ~/ 60;
    final secs = totalSec % 60;
    String two(int n) => n.toString().padLeft(2, '0');
    return hours > 0
        ? '${two(hours)}:${two(mins)}:${two(secs)}'
        : '${two(mins)}:${two(secs)}';
  }

  void configureRecording({RecordingFormat? format, int? splitMinutes}) {
    if (format != null) _recordingFormat = format;
    if (splitMinutes != null) _recordingSplitMinutes = splitMinutes;
    notifyListeners();
  }

  void syncDanmakuEnabled(bool enabled) {
    if (_danmakuEnabled == enabled) return;
    _danmakuEnabled = enabled;
    notifyListeners();
  }

  void showFeedbackToast(String message) {
    _emitFeedback(
      GestureFeedbackState(
        kind: GestureFeedbackKind.statusToast,
        label: message,
      ),
    );
  }

  void dispatch(PlayerAction action, {double delta = 0.0}) {
    // When locked, block every gesture/action except explicit unlock.
    if (_overlayState == PlayerOverlayState.locked &&
        action != PlayerAction.toggleLock) {
      return;
    }

    switch (action) {
      case PlayerAction.tapCanvas:
        if (_overlayState == PlayerOverlayState.hidden) {
          _setOverlay(PlayerOverlayState.visible, scheduleAutoHide: true);
        } else if (_overlayState == PlayerOverlayState.visible) {
          _setOverlay(PlayerOverlayState.hidden);
        } else if (_overlayState == PlayerOverlayState.sheetOpen) {
          _setOverlay(PlayerOverlayState.visible, scheduleAutoHide: true);
        }
        break;
      case PlayerAction.doubleTapCanvas:
      case PlayerAction.togglePlayPause:
        _isPlaying = !_isPlaying;
        _emitFeedback(
          GestureFeedbackState(
            kind: GestureFeedbackKind.statusToast,
            label: _isPlaying ? '继续播放' : '已暂停',
          ),
          notify: false,
        );
        _setOverlay(PlayerOverlayState.visible, scheduleAutoHide: _isPlaying);
        break;
      case PlayerAction.pointerHover:
        if (_overlayState == PlayerOverlayState.hidden) {
          _setOverlay(PlayerOverlayState.visible, scheduleAutoHide: true);
        } else if (_overlayState == PlayerOverlayState.visible) {
          _scheduleAutoHide();
        }
        break;
      case PlayerAction.toggleMute:
        _isMuted = !_isMuted;
        _emitFeedback(
          GestureFeedbackState(
            kind: GestureFeedbackKind.volume,
            label: _isMuted ? '已静音' : '音量 ${(_volume * 100).round()}%',
            value: _isMuted ? 0.0 : _volume,
          ),
          notify: false,
        );
        _rescheduleIfVisible();
        notifyListeners();
        break;
      case PlayerAction.toggleDanmaku:
        _danmakuEnabled = !_danmakuEnabled;
        _emitFeedback(
          GestureFeedbackState(
            kind: GestureFeedbackKind.statusToast,
            label: _danmakuEnabled ? '弹幕已开启' : '弹幕已关闭',
          ),
          notify: false,
        );
        _rescheduleIfVisible();
        notifyListeners();
        break;
      case PlayerAction.toggleFullscreen:
        _isFullscreen = !_isFullscreen;
        _emitFeedback(
          GestureFeedbackState(
            kind: GestureFeedbackKind.statusToast,
            label: _isFullscreen ? '沉浸全屏' : '退出全屏',
          ),
          notify: false,
        );
        _rescheduleIfVisible();
        notifyListeners();
        break;
      case PlayerAction.toggleRecording:
        _isRecording = !_isRecording;
        if (_isRecording) {
          _recordingElapsed = Duration.zero;
          _recordingTimer?.cancel();
          _recordingTimer = Timer.periodic(const Duration(seconds: 1), (_) {
            _recordingElapsed += const Duration(seconds: 1);
            notifyListeners();
          });
          _emitFeedback(
            GestureFeedbackState(
              kind: GestureFeedbackKind.statusToast,
              label: '开始 ${_recordingFormat.label} 零拷贝录制',
            ),
            notify: false,
          );
        } else {
          _recordingTimer?.cancel();
          _recordingTimer = null;
          _emitFeedback(
            GestureFeedbackState(
              kind: GestureFeedbackKind.statusToast,
              label: '已封装录制 ($formattedRecordingElapsed)',
            ),
            notify: false,
          );
        }
        _rescheduleIfVisible();
        notifyListeners();
        break;
      case PlayerAction.toggleLock:
        if (_overlayState == PlayerOverlayState.locked) {
          _emitFeedback(
            const GestureFeedbackState(
              kind: GestureFeedbackKind.statusToast,
              label: '已解锁手势',
            ),
            notify: false,
          );
          _setOverlay(PlayerOverlayState.visible, scheduleAutoHide: true);
        } else {
          _setOverlay(PlayerOverlayState.locked);
        }
        break;
      case PlayerAction.openSheet:
        _setOverlay(PlayerOverlayState.sheetOpen);
        break;
      case PlayerAction.closeSheet:
        _setOverlay(PlayerOverlayState.visible, scheduleAutoHide: true);
        break;
      case PlayerAction.adjustVolume:
        _volume = (_volume + delta).clamp(0.0, 1.0);
        if (_volume > 0 && _isMuted) _isMuted = false;
        if (_volume == 0) _isMuted = true;
        _emitFeedback(
          GestureFeedbackState(
            kind: GestureFeedbackKind.volume,
            label: '音量 ${(_volume * 100).round()}%',
            value: _volume,
          ),
        );
        break;
      case PlayerAction.adjustBrightness:
        _brightness = (_brightness + delta).clamp(0.05, 1.0);
        _emitFeedback(
          GestureFeedbackState(
            kind: GestureFeedbackKind.brightness,
            label: '亮度 ${(_brightness * 100).round()}%',
            value: _brightness,
          ),
        );
        break;
    }
  }

  void _emitFeedback(GestureFeedbackState next, {bool notify = true}) {
    _feedbackTimer?.cancel();
    _gestureFeedback = next;
    _feedbackTimer = Timer(feedbackDuration, () {
      _gestureFeedback = null;
      notifyListeners();
    });
    if (notify) {
      notifyListeners();
    }
  }

  void _scheduleAutoHide() {
    _hideTimer?.cancel();
    if (_overlayState == PlayerOverlayState.visible && _isPlaying) {
      _hideTimer = Timer(autoHideDuration, () {
        if (_overlayState == PlayerOverlayState.visible && _isPlaying) {
          _overlayState = PlayerOverlayState.hidden;
          notifyListeners();
        }
      });
    }
  }

  void _setOverlay(PlayerOverlayState next, {bool scheduleAutoHide = false}) {
    _hideTimer?.cancel();
    _overlayState = next;
    if (scheduleAutoHide) {
      _scheduleAutoHide();
    }
    notifyListeners();
  }

  void _rescheduleIfVisible() {
    if (_overlayState == PlayerOverlayState.visible && _isPlaying) {
      _scheduleAutoHide();
    }
  }

  @override
  void dispose() {
    _hideTimer?.cancel();
    _feedbackTimer?.cancel();
    _recordingTimer?.cancel();
    super.dispose();
  }
}
