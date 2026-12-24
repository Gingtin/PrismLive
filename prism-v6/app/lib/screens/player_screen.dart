import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../models/prism_models.dart';
import '../player/prism_video_engine.dart';
import '../state/multiview_controller.dart';
import '../state/player_interaction_controller.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import '../widgets/cinema_stage_artwork.dart';
import '../widgets/danmaku_canvas_overlay.dart';
import 'multiview_screen.dart';

enum StageLayoutMode {
  cinema('横屏舞台'),
  vertical('竖屏无界'),
  director('1+2 导播');

  const StageLayoutMode(this.label);
  final String label;
}

enum PlayerSceneMode {
  cleanStage('洁净舞台', 0.24, 0.72, false),
  esportsDanmaku('赛事弹幕', 0.56, 0.90, false),
  musicHifi('音乐 Hi-Fi', 0.16, 0.65, true),
  pureImmersion('慢直播纯享', 0.0, 0.0, true);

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

/// Three-mode immersive live stage supporting both embedded overlay (for 0ms
/// collapse into the docked Dynamic-Island Mini-Player) and standalone route push.
class PlayerScreen extends StatefulWidget {
  const PlayerScreen({
    super.key,
    required this.item,
    this.videoEngine,
    this.initialMode,
    this.queue = const [],
    this.multiViewController,
    this.onCollapseToMiniPlayer,
    this.onToggleFollow,
    this.onPlayAudioOnlyCollapse,
    this.onNotify,
    this.animateArtwork = true,
  });

  final LiveCardItem item;
  final PrismVideoEngine? videoEngine;
  final StageLayoutMode? initialMode;
  final List<LiveCardItem> queue;
  final MultiViewController? multiViewController;
  final VoidCallback? onCollapseToMiniPlayer;
  final ValueChanged<LiveCardItem>? onToggleFollow;
  final ValueChanged<LiveCardItem>? onPlayAudioOnlyCollapse;
  final ValueChanged<String>? onNotify;
  final bool animateArtwork;

  @override
  State<PlayerScreen> createState() => _PlayerScreenState();
}

class _PlayerScreenState extends State<PlayerScreen> {
  late final PlayerInteractionController _controller;
  late final PrismVideoEngine _videoEngine;
  late final bool _ownsVideoEngine;
  late final MultiViewController _multiView;
  late final bool _ownsMultiView;
  late final ValueNotifier<DanmakuRenderConfig> _danmakuConfig;
  late StageLayoutMode _mode;
  late PlayerSceneMode _sceneMode;
  Timer? _demoDanmakuTimer;
  final List<DanmakuItem> _pendingDanmaku = <DanmakuItem>[];
  int _dmSeq = 1;
  int _selectedLine = 0;

  static const _cdnLines = [
    ('主线路 · 低延迟 HLS', '22 ms'),
    ('备用 CDN A · 原画', '34 ms'),
    ('备用 CDN B · 弱网保底', '51 ms'),
  ];

  static const _sampleDanmakuLines = [
    '暗曜无界界面质感太舒服了',
    '黑白高对比胶囊把颜色完全还给画面',
    '120Hz 弹性切台完全没有跳帧',
    '点左上角灵动小窗直接吸附底栏',
    '零拷贝直录码率很稳',
  ];

  @override
  void initState() {
    super.initState();
    _ownsVideoEngine = widget.videoEngine == null;
    _videoEngine = widget.videoEngine ?? StubPrismVideoEngine();
    _ownsMultiView = widget.multiViewController == null;
    _multiView = widget.multiViewController ??
        MultiViewController(
          initialSlots: widget.queue.isEmpty
              ? [widget.item]
              : widget.queue.take(3).toList(),
        );
    _mode = widget.initialMode ??
        (widget.item.aspect == AspectProfile.portrait9x16
            ? StageLayoutMode.vertical
            : StageLayoutMode.cinema);
    _sceneMode = _initialScene(widget.item.domain);
    _controller = PlayerInteractionController(
      initialDanmakuEnabled: _sceneMode != PlayerSceneMode.pureImmersion,
      autoHideOnStart: false,
    );
    _danmakuConfig = ValueNotifier<DanmakuRenderConfig>(
      _configFor(_sceneMode, enabled: _controller.danmakuEnabled),
    );
    _seedInitialDanmaku();
  }

  void _seedInitialDanmaku() {
    _pendingDanmaku.addAll(const [
      DanmakuItem(id: 1, text: '暗曜棱镜质感上线'),
      DanmakuItem(id: 2, text: '60fps 原画直连 · 零拷贝中继稳如磐石'),
    ]);
    if (widget.animateArtwork) {
      _demoDanmakuTimer =
          Timer.periodic(const Duration(seconds: 2), (timer) {
        if (!mounted || !_controller.danmakuEnabled) return;
        final text = _sampleDanmakuLines[_dmSeq % _sampleDanmakuLines.length];
        _dmSeq++;
        _pendingDanmaku.add(DanmakuItem(id: _dmSeq, text: text));
        if (_pendingDanmaku.length > 24) {
          _pendingDanmaku.removeAt(0);
        }
      });
    }
  }

  PlayerSceneMode _initialScene(ContentDomainKind domain) {
    switch (domain) {
      case ContentDomainKind.gamingEsports:
        return PlayerSceneMode.esportsDanmaku;
      case ContentDomainKind.musicPerformance:
        return PlayerSceneMode.musicHifi;
      case ContentDomainKind.slowLive:
      case ContentDomainKind.liveTv:
        return PlayerSceneMode.pureImmersion;
      default:
        return PlayerSceneMode.cleanStage;
    }
  }

  DanmakuRenderConfig _configFor(
    PlayerSceneMode mode, {
    required bool enabled,
  }) {
    final active = enabled && mode.danmakuArea > 0;
    return DanmakuRenderConfig(
      enabled: active,
      opacity: mode.danmakuOpacity > 0 ? mode.danmakuOpacity : 0.72,
      areaFraction: mode.danmakuArea > 0 ? mode.danmakuArea : 0.28,
      priorityOnly: mode.priorityOnly,
    );
  }

  List<DanmakuItem> _drainDanmaku(int maxBatch) {
    if (_pendingDanmaku.isEmpty) return const [];
    final take =
        _pendingDanmaku.length < maxBatch ? _pendingDanmaku.length : maxBatch;
    final batch = _pendingDanmaku.sublist(0, take);
    _pendingDanmaku.removeRange(0, take);
    return batch;
  }

  @override
  void didUpdateWidget(covariant PlayerScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (widget.initialMode != null && widget.initialMode != _mode) {
      _mode = widget.initialMode!;
    }
  }

  @override
  void dispose() {
    _demoDanmakuTimer?.cancel();
    if (_ownsVideoEngine) _videoEngine.dispose();
    if (_ownsMultiView) _multiView.dispose();
    _controller.dispose();
    _danmakuConfig.dispose();
    super.dispose();
  }

  void _collapse() {
    HapticFeedback.selectionClick();
    if (widget.onCollapseToMiniPlayer != null) {
      widget.onCollapseToMiniPlayer!();
    } else {
      Navigator.of(context).maybePop();
    }
  }

  void _openLineAndRecordSheet() {
    showModalBottomSheet<void>(
      context: context,
      backgroundColor: Colors.transparent,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setSheet) => SafeArea(
          child: Padding(
            padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
            child: PrismOpticalSurface(
              color: const Color(0xFF14141A),
              radius: PrismTheme.sheetRadius,
              elevatedShadow: true,
              padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Center(
                    child: Container(
                      width: 38,
                      height: 4,
                      decoration: BoxDecoration(
                        color: Colors.white24,
                        borderRadius: BorderRadius.circular(99),
                      ),
                    ),
                  ),
                  const SizedBox(height: 14),
                  const Text(
                    '线路与零拷贝直录',
                    style: TextStyle(
                      color: Colors.white,
                      fontSize: 17,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 12),
                  for (var i = 0; i < _cdnLines.length; i++) ...[
                    ExpressivePressable(
                      pressedScale: 0.98,
                      onTap: () {
                        setState(() => _selectedLine = i);
                        setSheet(() {});
                        _controller
                            .showFeedbackToast('已切换：${_cdnLines[i].$1}');
                      },
                      child: Container(
                        margin: const EdgeInsets.only(bottom: 8),
                        padding: const EdgeInsets.symmetric(
                          horizontal: 14,
                          vertical: 11,
                        ),
                        decoration: BoxDecoration(
                          color: _selectedLine == i
                              ? Colors.white.withValues(alpha: 0.14)
                              : Colors.white.withValues(alpha: 0.06),
                          borderRadius: BorderRadius.circular(16),
                        ),
                        child: Row(
                          mainAxisAlignment: MainAxisAlignment.spaceBetween,
                          children: [
                            Text(
                              _cdnLines[i].$1,
                              style: const TextStyle(
                                color: Colors.white,
                                fontSize: 13,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                            Text(
                              _cdnLines[i].$2,
                              style: const TextStyle(
                                color: Color(0xA8FFFFFF),
                                fontSize: 12,
                                fontFeatures: PrismTheme.tabularFeatures,
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ],
                  const SizedBox(height: 8),
                  ListenableBuilder(
                    listenable: _controller,
                    builder: (_, __) => ExpressivePressable(
                      onTap: () {
                        _controller.dispatch(PlayerAction.toggleRecording);
                        setSheet(() {});
                      },
                      child: Container(
                        height: 44,
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: _controller.isRecording
                              ? const Color(0xFFFF2D55)
                              : Colors.white,
                          borderRadius:
                              BorderRadius.circular(PrismTheme.pillRadius),
                        ),
                        child: Text(
                          _controller.isRecording
                              ? '停止录制 · ${_controller.formattedRecordingElapsed}'
                              : '开始 ${_controller.recordingFormat.label} 零拷贝录制',
                          style: TextStyle(
                            color: _controller.isRecording
                                ? Colors.white
                                : Colors.black,
                            fontSize: 13.5,
                            fontWeight: FontWeight.w700,
                            fontFeatures: PrismTheme.tabularFeatures,
                          ),
                        ),
                      ),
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

  @override
  Widget build(BuildContext context) {
    final topPad = MediaQuery.paddingOf(context).top;

    return PopScope(
      canPop: widget.onCollapseToMiniPlayer == null,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) _collapse();
      },
      child: Material(
        color: const Color(0xFF050507),
        child: Column(
          children: [
            // Floating glass top control bar
            Container(
              padding: EdgeInsets.fromLTRB(14, topPad + 8, 14, 10),
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: [
                    Colors.black.withValues(alpha: 0.85),
                    Colors.transparent,
                  ],
                ),
              ),
              child: Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  ExpressivePressable(
                    pressedScale: 0.92,
                    onTap: _collapse,
                    child: Container(
                      height: 34,
                      padding: const EdgeInsets.symmetric(horizontal: 12),
                      decoration: BoxDecoration(
                        color: const Color(0xB8181820),
                        borderRadius:
                            BorderRadius.circular(PrismTheme.pillRadius),
                        border: Border.all(
                          color: Colors.white.withValues(alpha: 0.14),
                        ),
                      ),
                      child: const Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Icon(
                            Icons.keyboard_arrow_down_rounded,
                            size: 18,
                            color: Colors.white,
                          ),
                          SizedBox(width: 2),
                          Text(
                            '灵动小窗',
                            style: TextStyle(
                              color: Colors.white,
                              fontSize: 12,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                  Container(
                    padding: const EdgeInsets.all(3),
                    decoration: BoxDecoration(
                      color: const Color(0xC4181820),
                      borderRadius:
                          BorderRadius.circular(PrismTheme.pillRadius),
                      border: Border.all(
                        color: Colors.white.withValues(alpha: 0.12),
                      ),
                    ),
                    child: Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        for (final m in StageLayoutMode.values)
                          GestureDetector(
                            onTap: () {
                              HapticFeedback.selectionClick();
                              setState(() => _mode = m);
                            },
                            child: AnimatedContainer(
                              duration: const Duration(milliseconds: 180),
                              padding: const EdgeInsets.symmetric(
                                horizontal: 10,
                                vertical: 5,
                              ),
                              decoration: BoxDecoration(
                                color: _mode == m
                                    ? Colors.white
                                    : Colors.transparent,
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
                              ),
                              child: Text(
                                m.label,
                                style: TextStyle(
                                  color: _mode == m
                                      ? Colors.black
                                      : const Color(0xC0FFFFFF),
                                  fontSize: 11.5,
                                  fontWeight: _mode == m
                                      ? FontWeight.w700
                                      : FontWeight.w500,
                                ),
                              ),
                            ),
                          ),
                      ],
                    ),
                  ),
                ],
              ),
            ),

            // Dynamic Stage Content
            Expanded(
              child: switch (_mode) {
                StageLayoutMode.cinema => _buildCinemaStage(context),
                StageLayoutMode.vertical => _buildVerticalStage(context),
                StageLayoutMode.director => MultiViewDirectorBody(
                    controller: _multiView,
                    availableRooms: widget.queue,
                    animateArtwork: widget.animateArtwork,
                    onPromoteNotify: (msg) =>
                        widget.onNotify?.call(msg),
                  ),
              },
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildCinemaStage(BuildContext context) {
    final item = widget.item;
    final accent = Color(item.accentColorValue);

    return Column(
      children: [
        // Pure-black 16:9 Video Surface + 120Hz Danmaku + Top Gesture Capsule
        SizedBox(
          height: 224,
          width: double.infinity,
          child: Stack(
            fit: StackFit.expand,
            children: [
              // Layer 0: Artwork / Video Surface
              CinemaStageArtwork(
                scene: item.resolvedScene,
                animate: widget.animateArtwork,
              ),
              if (widget.videoEngine != null)
                widget.videoEngine!.buildVideoView(
                  context,
                  item: item,
                  activeLineLabel: _cdnLines[_selectedLine].$1,
                ),
              // Layer 1: Independent 120Hz Danmaku Canvas
              DanmakuCanvasOverlay(
                configListenable: _danmakuConfig,
                drainFrameBatch: _drainDanmaku,
              ),
              // Layer 2: Gesture Catcher (Left Brightness / Right Volume / Double-Tap)
              GestureDetector(
                behavior: HitTestBehavior.translucent,
                onDoubleTap: () =>
                    _controller.dispatch(PlayerAction.doubleTapCanvas),
                onVerticalDragUpdate: (details) {
                  final half = MediaQuery.sizeOf(context).width / 2;
                  final delta = -details.delta.dy / 220;
                  if (details.localPosition.dx < half) {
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
                onTap: () => _controller.dispatch(PlayerAction.tapCanvas),
              ),
              // Top-center Transient Gesture Feedback Capsule (Never blocks center crosshair!)
              ListenableBuilder(
                listenable: _controller,
                builder: (_, __) {
                  final fb = _controller.gestureFeedback;
                  if (fb == null) return const SizedBox.shrink();
                  return Positioned(
                    top: 12,
                    left: 0,
                    right: 0,
                    child: Center(
                      child: Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 14,
                          vertical: 6,
                        ),
                        decoration: BoxDecoration(
                          color: const Color(0xCC121218),
                          borderRadius:
                              BorderRadius.circular(PrismTheme.pillRadius),
                          border: Border.all(
                            color: Colors.white.withValues(alpha: 0.16),
                          ),
                        ),
                        child: Text(
                          fb.label,
                          style: const TextStyle(
                            color: Colors.white,
                            fontSize: 12,
                            fontWeight: FontWeight.w600,
                            fontFeatures: PrismTheme.tabularFeatures,
                          ),
                        ),
                      ),
                    ),
                  );
                },
              ),
              // Bottom telemetry badges
              Positioned(
                left: 14,
                right: 14,
                bottom: 12,
                child: Row(
                  mainAxisAlignment: MainAxisAlignment.spaceBetween,
                  children: [
                    Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 10,
                        vertical: 4,
                      ),
                      decoration: BoxDecoration(
                        color: Colors.black.withValues(alpha: 0.56),
                        borderRadius:
                            BorderRadius.circular(PrismTheme.pillRadius),
                      ),
                      child: Text(
                        '${item.specBadge} · ${_cdnLines[_selectedLine].$2}',
                        style: const TextStyle(
                          color: Colors.white,
                          fontSize: 11.5,
                          fontWeight: FontWeight.w600,
                          fontFeatures: PrismTheme.tabularFeatures,
                        ),
                      ),
                    ),
                    ListenableBuilder(
                      listenable: _controller,
                      builder: (_, __) => ExpressivePressable(
                        onTap: () =>
                            _controller.dispatch(PlayerAction.toggleRecording),
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 10,
                            vertical: 4,
                          ),
                          decoration: BoxDecoration(
                            color: _controller.isRecording
                                ? const Color(0xFFFF2D55)
                                : Colors.black.withValues(alpha: 0.56),
                            borderRadius:
                                BorderRadius.circular(PrismTheme.pillRadius),
                          ),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              Container(
                                width: 6,
                                height: 6,
                                decoration: BoxDecoration(
                                  color: _controller.isRecording
                                      ? Colors.white
                                      : const Color(0xFFFF2D55),
                                  shape: BoxShape.circle,
                                ),
                              ),
                              const SizedBox(width: 5),
                              Text(
                                _controller.isRecording
                                    ? 'REC ${_controller.formattedRecordingElapsed}'
                                    : '直录',
                                style: const TextStyle(
                                  color: Colors.white,
                                  fontSize: 11.5,
                                  fontWeight: FontWeight.w700,
                                  fontFeatures: PrismTheme.tabularFeatures,
                                ),
                              ),
                            ],
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),

        // 14% Ambient Accent Bleed Streamer Header (zero blur cost!)
        Container(
          width: double.infinity,
          padding: const EdgeInsets.fromLTRB(16, 16, 16, 14),
          decoration: BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topCenter,
              end: Alignment.bottomCenter,
              colors: [
                accent.withValues(alpha: 0.16),
                const Color(0xFF050507),
              ],
            ),
            border: const Border(
              bottom: BorderSide(color: Color(0x18FFFFFF)),
            ),
          ),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          item.title,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(
                            color: Colors.white,
                            fontSize: 16,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                        const SizedBox(height: 3),
                        Text(
                          '${item.creatorName} · ${item.displayPlatform} · ${item.viewerLabel}在看',
                          style: const TextStyle(
                            color: Color(0xA6FFFFFF),
                            fontSize: 12,
                            fontFeatures: PrismTheme.tabularFeatures,
                          ),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(width: 10),
                  ExpressivePressable(
                    pressedScale: 0.92,
                    onTap: () => widget.onToggleFollow?.call(item),
                    child: Container(
                      height: 34,
                      padding: const EdgeInsets.symmetric(horizontal: 14),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: item.isFollowed
                            ? Colors.white
                            : Colors.white.withValues(alpha: 0.14),
                        borderRadius:
                            BorderRadius.circular(PrismTheme.pillRadius),
                      ),
                      child: Text(
                        item.isFollowed ? '已关注' : '关注',
                        style: TextStyle(
                          color: item.isFollowed ? Colors.black : Colors.white,
                          fontSize: 12.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              SingleChildScrollView(
                scrollDirection: Axis.horizontal,
                child: Row(
                  children: [
                    for (final sc in PlayerSceneMode.values.take(2)) ...[
                      ExpressivePressable(
                        pressedScale: 0.94,
                        onTap: () {
                          setState(() => _sceneMode = sc);
                          _controller.syncDanmakuEnabled(sc.danmakuArea > 0);
                          _danmakuConfig.value = _configFor(
                            sc,
                            enabled: sc.danmakuArea > 0,
                          );
                        },
                        child: Container(
                          height: 30,
                          padding: const EdgeInsets.symmetric(horizontal: 12),
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: _sceneMode == sc
                                ? Colors.white
                                : Colors.white.withValues(alpha: 0.10),
                            borderRadius:
                                BorderRadius.circular(PrismTheme.pillRadius),
                          ),
                          child: Text(
                            sc.label,
                            style: TextStyle(
                              color: _sceneMode == sc
                                  ? Colors.black
                                  : const Color(0xD0FFFFFF),
                              fontSize: 12,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                      ),
                      const SizedBox(width: 8),
                    ],
                    ExpressivePressable(
                      pressedScale: 0.94,
                      onTap: () {
                        if (widget.onPlayAudioOnlyCollapse != null) {
                          widget.onPlayAudioOnlyCollapse!(item);
                        } else {
                          _collapse();
                        }
                      },
                      child: Container(
                        height: 30,
                        padding: const EdgeInsets.symmetric(horizontal: 12),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: Colors.white.withValues(alpha: 0.10),
                          borderRadius:
                              BorderRadius.circular(PrismTheme.pillRadius),
                        ),
                        child: const Text(
                          '纯音频收起',
                          style: TextStyle(
                            color: Color(0xD0FFFFFF),
                            fontSize: 12,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    ExpressivePressable(
                      pressedScale: 0.94,
                      onTap: _openLineAndRecordSheet,
                      child: Container(
                        height: 30,
                        padding: const EdgeInsets.symmetric(horizontal: 12),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: Colors.white.withValues(alpha: 0.10),
                          borderRadius:
                              BorderRadius.circular(PrismTheme.pillRadius),
                        ),
                        child: const Text(
                          '线路与直录',
                          style: TextStyle(
                            color: Color(0xD0FFFFFF),
                            fontSize: 12,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),

        // Clean editorial live chat feed (no rainbow bubble clutter)
        Expanded(
          child: ListView(
            padding: const EdgeInsets.fromLTRB(16, 14, 16, 32),
            children: [
              Container(
                padding: const EdgeInsets.all(13),
                decoration: BoxDecoration(
                  color: Colors.white.withValues(alpha: 0.06),
                  borderRadius: BorderRadius.circular(18),
                  border: Border.all(
                    color: Colors.white.withValues(alpha: 0.12),
                  ),
                ),
                child: const Text(
                  '置顶提示 · 左半屏上下滑动调亮度，右半屏调音量；反馈仅显示在画面顶部极简胶囊中，不遮挡视野。',
                  style: TextStyle(
                    color: Color(0xD6FFFFFF),
                    fontSize: 12.5,
                    height: 1.45,
                  ),
                ),
              ),
              const SizedBox(height: 14),
              const _EditorialChatLine(
                user: '林间风',
                message: '去掉廉价彩色角标之后整个直播间高级感直接拉满了。',
              ),
              const _EditorialChatLine(
                user: 'K90Pro',
                message: '点左上角收起，画面直接吸附到底部悬浮胶囊上面。',
              ),
              const _EditorialChatLine(
                user: '夜航者',
                message: '1+2 导播同屏在手机竖屏上终于能看清主舞台细节了。',
              ),
              const _EditorialChatLine(
                user: '流光',
                message: 'Rust 零拷贝中继配合备用线路自动切换非常稳。',
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildVerticalStage(BuildContext context) {
    final verticalPool = widget.queue.isEmpty
        ? [widget.item]
        : widget.queue;
    return PageView.builder(
      scrollDirection: Axis.vertical,
      itemCount: verticalPool.length,
      itemBuilder: (context, idx) {
        final vItem = verticalPool[idx];
        return Stack(
          fit: StackFit.expand,
          children: [
            CinemaStageArtwork(
              scene: vItem.resolvedScene,
              animate: widget.animateArtwork,
            ),
            DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  stops: const [0.0, 0.48, 1.0],
                  colors: [
                    Colors.black.withValues(alpha: 0.16),
                    Colors.transparent,
                    Colors.black.withValues(alpha: 0.84),
                  ],
                ),
              ),
            ),
            Positioned(
              left: 16,
              top: 14,
              child: Container(
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 6,
                ),
                decoration: BoxDecoration(
                  color: Colors.black.withValues(alpha: 0.48),
                  borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
                  border: Border.all(
                    color: Colors.white.withValues(alpha: 0.14),
                  ),
                ),
                child: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    Container(
                      width: 6,
                      height: 6,
                      decoration: const BoxDecoration(
                        color: Color(0xFFFF2D55),
                        shape: BoxShape.circle,
                      ),
                    ),
                    const SizedBox(width: 7),
                    Text(
                      '${vItem.creatorName} · ${vItem.viewerLabel}',
                      style: const TextStyle(
                        color: Colors.white,
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                        fontFeatures: PrismTheme.tabularFeatures,
                      ),
                    ),
                  ],
                ),
              ),
            ),
            Positioned(
              right: 16,
              top: 14,
              child: Container(
                padding: const EdgeInsets.symmetric(
                  horizontal: 12,
                  vertical: 6,
                ),
                decoration: BoxDecoration(
                  color: Colors.black.withValues(alpha: 0.48),
                  borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
                  border: Border.all(
                    color: Colors.white.withValues(alpha: 0.14),
                  ),
                ),
                child: const Text(
                  '上下滑切台',
                  style: TextStyle(
                    color: Colors.white,
                    fontSize: 12,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
            ),
            Positioned(
              left: 16,
              right: 78,
              bottom: 36,
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 11,
                      vertical: 5,
                    ),
                    margin: const EdgeInsets.only(bottom: 7),
                    decoration: BoxDecoration(
                      color: Colors.black.withValues(alpha: 0.42),
                      borderRadius: BorderRadius.circular(14),
                    ),
                    child: const Text(
                      '观演席：9:16 满屏无黑边非常通透',
                      style: TextStyle(color: Colors.white, fontSize: 12),
                    ),
                  ),
                  Text(
                    vItem.title,
                    style: const TextStyle(
                      color: Colors.white,
                      fontSize: 18,
                      fontWeight: FontWeight.w700,
                      height: 1.25,
                    ),
                  ),
                  const SizedBox(height: 4),
                  Text(
                    '${vItem.displayPlatform} · ${vItem.specBadge}',
                    style: const TextStyle(
                      color: Color(0xB8FFFFFF),
                      fontSize: 12,
                    ),
                  ),
                ],
              ),
            ),
            Positioned(
              right: 16,
              bottom: 36,
              child: Column(
                mainAxisSize: MainAxisSize.min,
                children: [
                  _StageRoundAction(
                    icon: Icons.favorite_rounded,
                    color: const Color(0xFFFF2D55),
                    onTap: () => widget.onToggleFollow?.call(vItem),
                  ),
                  const SizedBox(height: 12),
                  _StageRoundAction(
                    icon: Icons.grid_view_rounded,
                    onTap: () => setState(() => _mode = StageLayoutMode.director),
                  ),
                  const SizedBox(height: 12),
                  _StageRoundAction(
                    icon: Icons.tune_rounded,
                    onTap: _openLineAndRecordSheet,
                  ),
                ],
              ),
            ),
          ],
        );
      },
    );
  }
}

class _EditorialChatLine extends StatelessWidget {
  const _EditorialChatLine({required this.user, required this.message});

  final String user;
  final String message;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: RichText(
        text: TextSpan(
          style: const TextStyle(fontSize: 13.5, height: 1.42),
          children: [
            TextSpan(
              text: '$user  ',
              style: const TextStyle(
                color: Color(0x88FFFFFF),
                fontWeight: FontWeight.w600,
              ),
            ),
            TextSpan(
              text: message,
              style: const TextStyle(color: Color(0xE8FFFFFF)),
            ),
          ],
        ),
      ),
    );
  }
}

class _StageRoundAction extends StatelessWidget {
  const _StageRoundAction({
    required this.icon,
    required this.onTap,
    this.color = Colors.white,
  });

  final IconData icon;
  final Color color;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return ExpressivePressable(
      pressedScale: 0.90,
      onTap: onTap,
      child: Container(
        width: 44,
        height: 44,
        alignment: Alignment.center,
        decoration: BoxDecoration(
          color: Colors.black.withValues(alpha: 0.50),
          shape: BoxShape.circle,
          border: Border.all(color: Colors.white.withValues(alpha: 0.16)),
        ),
        child: Icon(icon, size: 20, color: color),
      ),
    );
  }
}
