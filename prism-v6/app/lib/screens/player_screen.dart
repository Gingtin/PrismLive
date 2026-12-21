import 'dart:ui';
import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../models/prism_models.dart';
import '../player/prism_video_engine.dart';
import '../state/player_interaction_controller.dart';
import '../theme/apple_hig_theme.dart';
import '../widgets/danmaku_canvas_overlay.dart';

enum PlayerSceneMode {
  travelSubtle('旅行轻弹幕', 0.28, 0.72, false),
  musicHifi('音乐洁净舞台', 0.20, 0.65, true),
  gamingEsports('电竞全屏弹幕', 0.55, 0.88, false),
  slowImmersion('慢直播纯享', 0.0, 0.0, true);

  const PlayerSceneMode(
    this.label,
    this.danmakuArea,
    this.danmakuOpacity,
    this.priorityOnly,
  );

  final String label;
  final double danmakuArea;
  final double danmakuOpacity;
  final bool priorityOnly;
}

/// Three-layer `RepaintBoundary`-isolated Apple HIG PlayerScreen:
/// - Layer 0: Video surface (native mpv/AVPlayer/ExoPlayer texture;
///            Linux `<60fps` non-blocking render contract per media_kit #1439)
/// - Layer 1: Independent 120Hz `DanmakuCanvasOverlay` (auto-suspends when disabled)
/// - Layer 2: Independent frosted-glass HUD + transient gesture feedback capsule
///            + persistent minimal REC badge while recording with HUD hidden
class PlayerScreen extends StatefulWidget {
  const PlayerScreen({
    super.key,
    required this.item,
    this.videoEngine,
  });

  final LiveCardItem item;
  final PrismVideoEngine? videoEngine;

  @override
  State<PlayerScreen> createState() => _PlayerScreenState();
}

class _PlayerScreenState extends State<PlayerScreen> {
  late final PlayerInteractionController _controller;
  late final PrismVideoEngine _videoEngine;
  late final bool _ownsVideoEngine;
  late final ValueNotifier<DanmakuRenderConfig> _danmakuConfig;
  late PlayerSceneMode _sceneMode;
  int _selectedLineIndex = 0;

  static const _cdnLines = [
    ('主线路 · 低延迟 HLS/FLV', '24 ms'),
    ('备用 CDN A · 4K 原画', '38 ms'),
    ('备用 CDN B · 弱网保底', '52 ms'),
  ];

  @override
  void initState() {
    super.initState();
    _ownsVideoEngine = widget.videoEngine == null;
    _videoEngine = widget.videoEngine ?? StubPrismVideoEngine();
    _sceneMode = _initialSceneForDomain(widget.item.domain);
    final initialDanmakuOn = _sceneMode != PlayerSceneMode.slowImmersion;
    _controller = PlayerInteractionController(
      initialDanmakuEnabled: initialDanmakuOn,
      autoHideOnStart: true,
    );
    _danmakuConfig = ValueNotifier<DanmakuRenderConfig>(
      _configForScene(_sceneMode, enabled: initialDanmakuOn),
    );
  }

  PlayerSceneMode _initialSceneForDomain(ContentDomainKind domain) {
    switch (domain) {
      case ContentDomainKind.gamingEsports:
        return PlayerSceneMode.gamingEsports;
      case ContentDomainKind.musicPerformance:
      case ContentDomainKind.danceStage:
        return PlayerSceneMode.musicHifi;
      case ContentDomainKind.slowLive:
      case ContentDomainKind.liveTv:
        return PlayerSceneMode.slowImmersion;
      default:
        return PlayerSceneMode.travelSubtle;
    }
  }

  DanmakuRenderConfig _configForScene(
    PlayerSceneMode mode, {
    required bool enabled,
  }) {
    final effectiveEnabled = enabled && mode.danmakuArea > 0;
    return DanmakuRenderConfig(
      enabled: effectiveEnabled,
      opacity: mode.danmakuOpacity > 0 ? mode.danmakuOpacity : 0.75,
      areaFraction: mode.danmakuArea > 0 ? mode.danmakuArea : 0.35,
      priorityOnly: mode.priorityOnly,
    );
  }

  void _applySceneMode(PlayerSceneMode mode) {
    final shouldEnableDanmaku = mode != PlayerSceneMode.slowImmersion;
    setState(() => _sceneMode = mode);
    _controller.syncDanmakuEnabled(shouldEnableDanmaku);
    _danmakuConfig.value = _configForScene(mode, enabled: shouldEnableDanmaku);
    _controller.showFeedbackToast('场景：${mode.label}');
  }

  void _toggleDanmaku() {
    _controller.dispatch(PlayerAction.toggleDanmaku);
    _danmakuConfig.value = _danmakuConfig.value.copyWith(
      enabled: _controller.danmakuEnabled,
    );
  }

  void _toggleRecording() {
    _controller.dispatch(PlayerAction.toggleRecording);
  }

  @override
  void dispose() {
    if (_ownsVideoEngine) {
      _videoEngine.dispose();
    }
    _controller.dispose();
    _danmakuConfig.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return CallbackShortcuts(
      bindings: <ShortcutActivator, VoidCallback>{
        const SingleActivator(LogicalKeyboardKey.space): () =>
            _controller.dispatch(PlayerAction.togglePlayPause),
        const SingleActivator(LogicalKeyboardKey.keyM): () =>
            _controller.dispatch(PlayerAction.toggleMute),
        const SingleActivator(LogicalKeyboardKey.keyD): _toggleDanmaku,
        const SingleActivator(LogicalKeyboardKey.keyL): () =>
            _controller.dispatch(PlayerAction.toggleLock),
        const SingleActivator(LogicalKeyboardKey.keyF): () =>
            _controller.dispatch(PlayerAction.toggleFullscreen),
        const SingleActivator(LogicalKeyboardKey.keyR): _toggleRecording,
        const SingleActivator(LogicalKeyboardKey.arrowUp): () =>
            _controller.dispatch(PlayerAction.adjustVolume, delta: 0.08),
        const SingleActivator(LogicalKeyboardKey.arrowDown): () =>
            _controller.dispatch(PlayerAction.adjustVolume, delta: -0.08),
        const SingleActivator(LogicalKeyboardKey.escape): () =>
            Navigator.of(context).maybePop(),
      },
      child: Focus(
        autofocus: true,
        child: Scaffold(
          backgroundColor: Colors.black,
          body: MouseRegion(
            onHover: (_) => _controller.dispatch(PlayerAction.pointerHover),
            child: Stack(
              fit: StackFit.expand,
              children: [
                // Layer 0: Isolated Video Surface
                RepaintBoundary(
                  child: GestureDetector(
                    behavior: HitTestBehavior.opaque,
                    onTap: () => _controller.dispatch(PlayerAction.tapCanvas),
                    onDoubleTap: () =>
                        _controller.dispatch(PlayerAction.doubleTapCanvas),
                    onVerticalDragUpdate: (details) {
                      final width = MediaQuery.sizeOf(context).width;
                      final delta = -details.delta.dy / 300.0;
                      if (details.globalPosition.dx < width / 2) {
                        _controller.dispatch(
                          PlayerAction.adjustBrightness,
                          delta: delta,
                        );
                      } else {
                        _controller.dispatch(
                          PlayerAction.adjustVolume,
                          delta: delta,
                        );
                      }
                    },
                    child: _buildVideoSurface(context),
                  ),
                ),

                // Layer 1: Independent 120Hz Canvas Danmaku Layer
                DanmakuCanvasOverlay(
                  configListenable: _danmakuConfig,
                  drainFrameBatch: (_) => const <DanmakuItem>[],
                ),

                // Layer 2: Isolated Apple HIG HUD + Transient Gesture Feedback
                RepaintBoundary(
                  child: ListenableBuilder(
                    listenable: _controller,
                    builder: (context, _) => Stack(
                      fit: StackFit.expand,
                      children: [
                        _buildHudOverlay(context),
                        if (_controller.overlayState ==
                                PlayerOverlayState.hidden &&
                            _controller.isRecording)
                          _buildFloatingRecIndicator(),
                        if (_controller.gestureFeedback != null)
                          _buildGestureFeedbackPill(
                            _controller.gestureFeedback!,
                          ),
                      ],
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildFloatingRecIndicator() {
    return SafeArea(
      child: Align(
        alignment: Alignment.topRight,
        child: Padding(
          padding: const EdgeInsets.only(top: 14, right: 16),
          child: GestureDetector(
            onTap: _showRecordingSheet,
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
              decoration: BoxDecoration(
                color: Colors.black.withValues(alpha: 0.62),
                borderRadius: BorderRadius.circular(999),
                border: Border.all(
                  color: AppleHigTheme.liveCrimson.withValues(alpha: 0.65),
                ),
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  const Icon(
                    CupertinoIcons.circle_fill,
                    size: 7,
                    color: AppleHigTheme.liveCrimson,
                  ),
                  const SizedBox(width: 6),
                  Text(
                    'REC ${_controller.formattedRecordingElapsed}',
                    style: const TextStyle(
                      color: Colors.white,
                      fontSize: 11,
                      fontWeight: FontWeight.w700,
                      fontFeatures: [FontFeature.tabularFigures()],
                    ),
                  ),
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }

  Widget _buildVideoSurface(BuildContext context) {
    final activeLine =
        '${_cdnLines[_selectedLineIndex].$1} (${_cdnLines[_selectedLineIndex].$2})';
    return _videoEngine.buildVideoView(
      context,
      item: widget.item,
      activeLineLabel: activeLine,
    );
  }

  Widget _buildGestureFeedbackPill(GestureFeedbackState feedback) {
    final icon = switch (feedback.kind) {
      GestureFeedbackKind.volume => _controller.isMuted
          ? CupertinoIcons.speaker_slash_fill
          : CupertinoIcons.speaker_2_fill,
      GestureFeedbackKind.brightness => CupertinoIcons.sun_max_fill,
      GestureFeedbackKind.statusToast => CupertinoIcons.sparkles,
    };

    return IgnorePointer(
      child: Center(
        child: _FrostedPill(
          padding: const EdgeInsets.symmetric(horizontal: 18, vertical: 12),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(icon, color: Colors.white, size: 18),
              const SizedBox(width: 10),
              Text(
                feedback.label,
                style: const TextStyle(
                  color: Colors.white,
                  fontSize: 13,
                  fontWeight: FontWeight.w600,
                ),
              ),
              if (feedback.value != null) ...[
                const SizedBox(width: 12),
                SizedBox(
                  width: 84,
                  child: ClipRRect(
                    borderRadius: BorderRadius.circular(4),
                    child: LinearProgressIndicator(
                      value: feedback.value,
                      minHeight: 4,
                      backgroundColor: Colors.white.withValues(alpha: 0.2),
                      valueColor: const AlwaysStoppedAnimation<Color>(
                        AppleHigTheme.accentBlue,
                      ),
                    ),
                  ),
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildHudOverlay(BuildContext context) {
    final state = _controller.overlayState;
    if (state == PlayerOverlayState.hidden) {
      return const SizedBox.shrink();
    }

    if (state == PlayerOverlayState.locked) {
      return SafeArea(
        child: Align(
          alignment: Alignment.centerLeft,
          child: Padding(
            padding: const EdgeInsets.only(left: 20),
            child: _FrostedPill(
              child: IconButton(
                icon: const Icon(CupertinoIcons.lock_fill, color: Colors.white),
                tooltip: '解锁屏幕手势 (L)',
                onPressed: () => _controller.dispatch(PlayerAction.toggleLock),
              ),
            ),
          ),
        ),
      );
    }

    return SafeArea(
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          mainAxisAlignment: MainAxisAlignment.spaceBetween,
          children: [
            // Top Apple HIG Frosted Bar
            Row(
              children: [
                _FrostedPill(
                  child: IconButton(
                    icon: const Icon(
                      CupertinoIcons.chevron_back,
                      color: Colors.white,
                    ),
                    tooltip: '返回 (Esc)',
                    onPressed: () => Navigator.of(context).maybePop(),
                  ),
                ),
                const SizedBox(width: 10),
                Expanded(
                  child: _FrostedPill(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 14,
                      vertical: 8,
                    ),
                    child: Row(
                      children: [
                        if (_controller.isRecording) ...[
                          GestureDetector(
                            onTap: _showRecordingSheet,
                            child: Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 9,
                                vertical: 3,
                              ),
                              margin: const EdgeInsets.only(right: 10),
                              decoration: BoxDecoration(
                                color: AppleHigTheme.liveCrimson
                                    .withValues(alpha: 0.28),
                                borderRadius: BorderRadius.circular(999),
                                border: Border.all(
                                  color: AppleHigTheme.liveCrimson
                                      .withValues(alpha: 0.7),
                                ),
                              ),
                              child: Row(
                                mainAxisSize: MainAxisSize.min,
                                children: [
                                  const Icon(
                                    CupertinoIcons.circle_fill,
                                    size: 7,
                                    color: AppleHigTheme.liveCrimson,
                                  ),
                                  const SizedBox(width: 5),
                                  Text(
                                    'REC ${_controller.formattedRecordingElapsed} · ${_controller.recordingFormat.label}',
                                    style: const TextStyle(
                                      color: Colors.white,
                                      fontSize: 10,
                                      fontWeight: FontWeight.w700,
                                      fontFeatures: [
                                        FontFeature.tabularFigures(),
                                      ],
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ),
                        ],
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Text(
                                widget.item.title,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: const TextStyle(
                                  color: Colors.white,
                                  fontSize: 14,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                              Text(
                                '${widget.item.creatorName} · ${widget.item.platformId}',
                                style: TextStyle(
                                  color: Colors.white.withValues(alpha: 0.7),
                                  fontSize: 11,
                                ),
                              ),
                            ],
                          ),
                        ),
                        PopupMenuButton<PlayerSceneMode>(
                          tooltip: '切换场景预设',
                          initialValue: _sceneMode,
                          onSelected: _applySceneMode,
                          itemBuilder: (_) => PlayerSceneMode.values
                              .map(
                                (m) => PopupMenuItem(
                                  value: m,
                                  child: Text(m.label),
                                ),
                              )
                              .toList(),
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 10,
                              vertical: 5,
                            ),
                            decoration: BoxDecoration(
                              color: AppleHigTheme.accentBlue
                                  .withValues(alpha: 0.25),
                              borderRadius: BorderRadius.circular(999),
                            ),
                            child: Text(
                              _sceneMode.label,
                              style: const TextStyle(
                                color: Colors.white,
                                fontSize: 12,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ],
            ),

            // Bottom Apple HIG Control Capsule
            _FrostedPill(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 6),
              child: Row(
                children: [
                  IconButton(
                    icon: Icon(
                      _controller.isPlaying
                          ? CupertinoIcons.pause_fill
                          : CupertinoIcons.play_fill,
                      color: Colors.white,
                    ),
                    tooltip: '播放/暂停 (Space)',
                    onPressed: () =>
                        _controller.dispatch(PlayerAction.togglePlayPause),
                  ),
                  IconButton(
                    icon: Icon(
                      _controller.isMuted
                          ? CupertinoIcons.speaker_slash_fill
                          : CupertinoIcons.speaker_2_fill,
                      color: Colors.white,
                    ),
                    tooltip: '静音 (M)',
                    onPressed: () =>
                        _controller.dispatch(PlayerAction.toggleMute),
                  ),
                  IconButton(
                    icon: Icon(
                      CupertinoIcons.captions_bubble_fill,
                      color: _controller.danmakuEnabled
                          ? AppleHigTheme.accentBlue
                          : Colors.white54,
                    ),
                    tooltip: '弹幕开关 (D)',
                    onPressed: _toggleDanmaku,
                  ),
                  IconButton(
                    icon: const Icon(
                      CupertinoIcons.slider_horizontal_3,
                      color: Colors.white,
                      size: 20,
                    ),
                    tooltip: '弹幕外观调节',
                    onPressed: _showDanmakuTuningSheet,
                  ),
                  GestureDetector(
                    onLongPress: _showRecordingSheet,
                    child: IconButton(
                      icon: Icon(
                        _controller.isRecording
                            ? CupertinoIcons.stop_circle_fill
                            : CupertinoIcons.recordingtape,
                        color: _controller.isRecording
                            ? AppleHigTheme.liveCrimson
                            : Colors.white,
                      ),
                      tooltip: _controller.isRecording
                          ? '停止录制 (R · 长按配置)'
                          : '零拷贝边看边录 (R · 长按配置)',
                      onPressed: _toggleRecording,
                    ),
                  ),
                  const Spacer(),
                  TextButton.icon(
                    onPressed: _showCdnLineSheet,
                    icon: const Icon(
                      CupertinoIcons.antenna_radiowaves_left_right,
                      size: 16,
                      color: Colors.white,
                    ),
                    label: Text(
                      '线路 ${_selectedLineIndex + 1}',
                      style: const TextStyle(color: Colors.white),
                    ),
                  ),
                  IconButton(
                    icon: Icon(
                      _controller.isFullscreen
                          ? CupertinoIcons.fullscreen_exit
                          : CupertinoIcons.fullscreen,
                      color: Colors.white,
                      size: 20,
                    ),
                    tooltip: '全屏切换 (F)',
                    onPressed: () =>
                        _controller.dispatch(PlayerAction.toggleFullscreen),
                  ),
                  IconButton(
                    icon: const Icon(
                      CupertinoIcons.lock_open,
                      color: Colors.white,
                    ),
                    tooltip: '锁定手势防误触 (L)',
                    onPressed: () =>
                        _controller.dispatch(PlayerAction.toggleLock),
                  ),
                ],
              ),
            ),
          ],
        ),
      ),
    );
  }

  void _showRecordingSheet() {
    _controller.dispatch(PlayerAction.openSheet);
    showModalBottomSheet<void>(
      context: context,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: ListenableBuilder(
          listenable: _controller,
          builder: (_, __) => Padding(
            padding: const EdgeInsets.fromLTRB(20, 4, 20, 20),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Text(
                      '零拷贝边看边录 (Rust StreamTee)',
                      style: Theme.of(ctx).textTheme.titleMedium,
                    ),
                    const Spacer(),
                    if (_controller.isRecording)
                      Text(
                        _controller.formattedRecordingElapsed,
                        style: const TextStyle(
                          color: AppleHigTheme.liveCrimson,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                  ],
                ),
                const SizedBox(height: 10),
                ...RecordingFormat.values.map((fmt) {
                  final selected = fmt == _controller.recordingFormat;
                  return ListTile(
                    contentPadding: EdgeInsets.zero,
                    title: Text(fmt.label),
                    subtitle: Text(fmt.description),
                    trailing: selected
                        ? const Icon(
                            CupertinoIcons.check_mark_circled_solid,
                            color: AppleHigTheme.accentBlue,
                          )
                        : null,
                    onTap: _controller.isRecording
                        ? null
                        : () => _controller.configureRecording(format: fmt),
                  );
                }),
                const SizedBox(height: 8),
                Row(
                  children: [
                    Text(
                      '自动分段间隔',
                      style: Theme.of(ctx).textTheme.bodyMedium,
                    ),
                    const Spacer(),
                    Wrap(
                      spacing: 8,
                      children: [30, 60, 0].map((mins) {
                        final label = mins == 0 ? '不分段' : '$mins 分钟';
                        return ChoiceChip(
                          label: Text(label),
                          selected: _controller.recordingSplitMinutes == mins,
                          onSelected: _controller.isRecording
                              ? null
                              : (_) => _controller.configureRecording(
                                    splitMinutes: mins,
                                  ),
                        );
                      }).toList(),
                    ),
                  ],
                ),
                const SizedBox(height: 16),
                SizedBox(
                  width: double.infinity,
                  child: FilledButton.icon(
                    style: FilledButton.styleFrom(
                      backgroundColor: _controller.isRecording
                          ? AppleHigTheme.liveCrimson
                          : AppleHigTheme.accentBlue,
                    ),
                    onPressed: () {
                      _toggleRecording();
                      Navigator.of(ctx).pop();
                    },
                    icon: Icon(
                      _controller.isRecording
                          ? CupertinoIcons.stop_fill
                          : CupertinoIcons.recordingtape,
                      size: 16,
                    ),
                    label: Text(
                      _controller.isRecording ? '停止并安全封装' : '立即开始零拷贝录制',
                    ),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    ).whenComplete(() => _controller.dispatch(PlayerAction.closeSheet));
  }

  void _showDanmakuTuningSheet() {
    _controller.dispatch(PlayerAction.openSheet);
    showModalBottomSheet<void>(
      context: context,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: ValueListenableBuilder<DanmakuRenderConfig>(
          valueListenable: _danmakuConfig,
          builder: (_, cfg, __) => Padding(
            padding: const EdgeInsets.fromLTRB(20, 4, 20, 20),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text('弹幕视觉调节', style: Theme.of(ctx).textTheme.titleMedium),
                const SizedBox(height: 12),
                _SliderRow(
                  label: '不透明度',
                  valueLabel: '${(cfg.opacity * 100).round()}%',
                  value: cfg.opacity,
                  min: 0.2,
                  max: 1.0,
                  onChanged: (v) =>
                      _danmakuConfig.value = cfg.copyWith(opacity: v),
                ),
                _SliderRow(
                  label: '显示区域',
                  valueLabel: '${(cfg.areaFraction * 100).round()}%',
                  value: cfg.areaFraction.clamp(0.15, 0.85),
                  min: 0.15,
                  max: 0.85,
                  onChanged: (v) =>
                      _danmakuConfig.value = cfg.copyWith(areaFraction: v),
                ),
                _SliderRow(
                  label: '字体大小',
                  valueLabel: '${cfg.fontSize.round()} pt',
                  value: cfg.fontSize.clamp(12.0, 26.0),
                  min: 12.0,
                  max: 26.0,
                  onChanged: (v) =>
                      _danmakuConfig.value = cfg.copyWith(fontSize: v),
                ),
                SwitchListTile.adaptive(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('仅显示高能与醒目留言 (SC)'),
                  subtitle: const Text('适合音乐现场与舞蹈舞台，保持画面洁净'),
                  value: cfg.priorityOnly,
                  onChanged: (v) =>
                      _danmakuConfig.value = cfg.copyWith(priorityOnly: v),
                ),
              ],
            ),
          ),
        ),
      ),
    ).whenComplete(() => _controller.dispatch(PlayerAction.closeSheet));
  }

  void _showCdnLineSheet() {
    _controller.dispatch(PlayerAction.openSheet);
    showModalBottomSheet<void>(
      context: context,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: ListView.separated(
          shrinkWrap: true,
          itemCount: _cdnLines.length,
          separatorBuilder: (_, __) => const Divider(height: 1),
          itemBuilder: (_, idx) {
            final (label, latency) = _cdnLines[idx];
            return ListTile(
              title: Text(label),
              trailing: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(latency, style: Theme.of(ctx).textTheme.bodySmall),
                  if (idx == _selectedLineIndex) ...[
                    const SizedBox(width: 8),
                    const Icon(
                      CupertinoIcons.check_mark,
                      color: AppleHigTheme.accentBlue,
                      size: 18,
                    ),
                  ],
                ],
              ),
              onTap: () {
                setState(() => _selectedLineIndex = idx);
                _controller.showFeedbackToast('已切换至线路 ${idx + 1}');
                Navigator.of(ctx).pop();
              },
            );
          },
        ),
      ),
    ).whenComplete(() => _controller.dispatch(PlayerAction.closeSheet));
  }
}

class _SliderRow extends StatelessWidget {
  const _SliderRow({
    required this.label,
    required this.valueLabel,
    required this.value,
    required this.min,
    required this.max,
    required this.onChanged,
  });

  final String label;
  final String valueLabel;
  final double value;
  final double min;
  final double max;
  final ValueChanged<double> onChanged;

  @override
  Widget build(BuildContext context) {
    return Row(
      children: [
        SizedBox(
          width: 72,
          child: Text(label, style: Theme.of(context).textTheme.bodyMedium),
        ),
        Expanded(
          child: Slider.adaptive(
            value: value,
            min: min,
            max: max,
            activeColor: AppleHigTheme.accentBlue,
            onChanged: onChanged,
          ),
        ),
        SizedBox(
          width: 48,
          child: Text(
            valueLabel,
            textAlign: TextAlign.end,
            style: Theme.of(context).textTheme.bodySmall,
          ),
        ),
      ],
    );
  }
}

class _FrostedPill extends StatelessWidget {
  const _FrostedPill({
    required this.child,
    this.padding = EdgeInsets.zero,
  });

  final Widget child;
  final EdgeInsetsGeometry padding;

  @override
  Widget build(BuildContext context) {
    return ClipRRect(
      borderRadius: BorderRadius.circular(20),
      child: BackdropFilter(
        filter: ImageFilter.blur(sigmaX: 16, sigmaY: 16),
        child: Container(
          padding: padding,
          decoration: BoxDecoration(
            color: const Color(0xA61C1C1E),
            borderRadius: BorderRadius.circular(20),
            border: Border.all(color: Colors.white.withValues(alpha: 0.14)),
          ),
          child: child,
        ),
      ),
    );
  }
}
