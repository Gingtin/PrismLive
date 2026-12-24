import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../bridge/ffi_prism_core_client.dart';
import '../bridge/platform_bridge.dart';
import '../bridge/prism_core_client.dart';
import '../models/prism_models.dart';
import '../player/decoder_policy.dart';
import '../player/media_kit_video_engine.dart';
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
/// Wired end-to-end to `FfiPrismCoreClient` (lease + loopback relay + failover +
/// live danmaku + zero-copy recording + watch history) and `MediaKitVideoEngine`.
class PlayerScreen extends StatefulWidget {
  const PlayerScreen({
    super.key,
    required this.item,
    this.client,
    this.appFilesDir,
    this.videoEngine,
    this.initialMode,
    this.queue = const [],
    this.multiViewController,
    this.includePrivate = false,
    this.isTvMode = false,
    this.isCollapsed = false,
    this.isBackgroundPaused = false,
    this.onCollapseToMiniPlayer,
    this.onToggleFollow,
    this.onPlayAudioOnlyCollapse,
    this.onRecordingChanged,
    this.onNotify,
    this.animateArtwork = true,
  });

  final LiveCardItem item;
  final PrismCoreClient? client;
  final String? appFilesDir;
  final PrismVideoEngine? videoEngine;
  final StageLayoutMode? initialMode;
  final List<LiveCardItem> queue;
  final MultiViewController? multiViewController;
  final bool includePrivate;
  final bool isTvMode;
  final bool isCollapsed;
  final bool isBackgroundPaused;
  final VoidCallback? onCollapseToMiniPlayer;
  final ValueChanged<LiveCardItem>? onToggleFollow;
  final ValueChanged<LiveCardItem>? onPlayAudioOnlyCollapse;
  final VoidCallback? onRecordingChanged;
  final ValueChanged<String>? onNotify;
  final bool animateArtwork;

  @override
  State<PlayerScreen> createState() => _PlayerScreenState();
}

class _PlayerScreenState extends State<PlayerScreen> {
  late final PlayerInteractionController _controller;
  late PrismVideoEngine _videoEngine;
  bool _ownsVideoEngine = true;
  late final MultiViewController _multiView;
  late final bool _ownsMultiView;
  late final ValueNotifier<DanmakuRenderConfig> _danmakuConfig;
  late StageLayoutMode _mode;
  late PlayerSceneMode _sceneMode;

  Timer? _demoDanmakuTimer;
  Timer? _statsTimer;
  Timer? _frameWatchdog;
  final List<DanmakuItem> _pendingDanmaku = <DanmakuItem>[];
  final List<({String user, String text})> _liveChatFeed = [];
  int _dmSeq = 1;
  int _selectedLine = 0;
  int _connectEpoch = 0;

  // Live backend session state
  bool _connecting = false;
  bool _liveVideoActive = false;
  bool _firstFrameReady = false;
  bool _softFallbackAttempted = false;
  bool _fullscreen = false;
  bool _filterGiftSpam = true;
  bool _currentIsFlv = true;
  bool _inPip = false;
  String? _statusLabel;
  String? _playbackError;
  List<PlayLineDto> _resolvedLines = const [];
  int? _leaseHandleId;
  int? _danmakuSessionId;
  String? _relaySessionId;
  RelayStatsDto? _relayStats;

  MediaKitVideoEngine? _boundEngine;
  VoidCallback? _videoSizeListener;
  VoidCallback? _errorListener;
  VoidCallback? _decoderFailureListener;

  static const _fallbackCdnLines = [
    ('主线路 · 低延迟 HLS', '自动'),
    ('备用 CDN A · 原画', '自动'),
    ('备用 CDN B · 弱网保底', '自动'),
  ];

  static const _sampleDanmakuLines = [
    '暗曜无界界面质感太舒服了',
    '黑白高对比胶囊把颜色完全还给画面',
    '120Hz 弹性切台完全没有跳帧',
    '点左上角灵动小窗直接吸附底栏',
    '零拷贝直录码率很稳',
  ];

  bool get _useLiveBackend =>
      widget.client is FfiPrismCoreClient &&
      widget.videoEngine == null &&
      widget.item.platformId != 'vault';

  void _onPipChanged() {
    if (!mounted) return;
    setState(() => _inPip = PrismPlatformBridge.inPipMode.value);
  }

  @override
  void initState() {
    super.initState();
    PrismPlatformBridge.inPipMode.addListener(_onPipChanged);
    _inPip = PrismPlatformBridge.inPipMode.value;
    _ownsVideoEngine = widget.videoEngine == null;
    _videoEngine = widget.videoEngine ?? StubPrismVideoEngine();
    _ownsMultiView = widget.multiViewController == null;
    _multiView =
        widget.multiViewController ??
        MultiViewController(
          initialSlots: widget.queue.isEmpty
              ? [widget.item]
              : widget.queue.take(3).toList(),
        );
    _mode =
        widget.initialMode ??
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

    if (_useLiveBackend) {
      if (!widget.isCollapsed) {
        unawaited(PrismPlatformBridge.setKeepScreenOn(true));
      }
      _connectLiveSession();
    } else {
      _seedPreviewDanmaku();
    }
  }

  void _unbindEngineListeners() {
    final prev = _boundEngine;
    if (prev != null) {
      if (_videoSizeListener != null) {
        prev.videoSize.removeListener(_videoSizeListener!);
      }
      if (_errorListener != null) {
        prev.lastError.removeListener(_errorListener!);
      }
      if (_decoderFailureListener != null) {
        prev.decoderFailure.removeListener(_decoderFailureListener!);
      }
    }
    _boundEngine = null;
    _videoSizeListener = null;
    _errorListener = null;
    _decoderFailureListener = null;
  }

  void _bindEngineListeners(MediaKitVideoEngine engine, int epoch) {
    _unbindEngineListeners();
    void onVideoSize() {
      if (!mounted || epoch != _connectEpoch) return;
      if (engine.videoSize.value != null && !_firstFrameReady) {
        _frameWatchdog?.cancel();
        setState(() {
          _firstFrameReady = true;
          _connecting = false;
          _playbackError = null;
          _statusLabel = null;
        });
      }
    }

    void onDecoderFailure() {
      if (!mounted || epoch != _connectEpoch) return;
      if (engine.decoderFailure.value != null && !_firstFrameReady) {
        unawaited(_triggerSoftwareFallback(engine, epoch));
      }
    }

    void onError() {
      if (!mounted || epoch != _connectEpoch) return;
      final err = engine.lastError.value;
      if (err == null || _firstFrameReady) return;
      if (!engine.isUsingSoftwareDecoder && !_softFallbackAttempted) {
        unawaited(_triggerSoftwareFallback(engine, epoch));
      } else {
        _frameWatchdog?.cancel();
        setState(() {
          _connecting = false;
          _statusLabel = null;
          _playbackError = '播放出错，请重试或切换线路';
        });
      }
    }

    _boundEngine = engine;
    _videoSizeListener = onVideoSize;
    _errorListener = onError;
    _decoderFailureListener = onDecoderFailure;
    engine.videoSize.addListener(onVideoSize);
    engine.lastError.addListener(onError);
    engine.decoderFailure.addListener(onDecoderFailure);
  }

  void _startFrameWatchdog(MediaKitVideoEngine engine, int epoch) {
    _frameWatchdog?.cancel();
    final timeout = engine.isUsingSoftwareDecoder
        ? const Duration(seconds: 7)
        : const Duration(seconds: 5);
    _frameWatchdog = Timer(timeout, () {
      if (!mounted || epoch != _connectEpoch || _firstFrameReady) return;
      if (!engine.isUsingSoftwareDecoder && !_softFallbackAttempted) {
        unawaited(_triggerSoftwareFallback(engine, epoch));
      } else {
        setState(() {
          _connecting = false;
          _statusLabel = null;
          _playbackError = '首帧解码超时，请重试或切换线路';
        });
      }
    });
  }

  Future<void> _triggerSoftwareFallback(
    MediaKitVideoEngine engine,
    int epoch,
  ) async {
    if (!mounted ||
        epoch != _connectEpoch ||
        _softFallbackAttempted ||
        engine.isUsingSoftwareDecoder) {
      return;
    }
    _softFallbackAttempted = true;
    _frameWatchdog?.cancel();
    setState(() {
      _connecting = true;
      _playbackError = null;
      _statusLabel = '正在切换兼容软解模式…';
    });
    final switched = await engine.fallbackToSoftwareAndReopen();
    if (!mounted || epoch != _connectEpoch) return;
    if (switched) {
      _startFrameWatchdog(engine, epoch);
    } else {
      setState(() {
        _connecting = false;
        _statusLabel = null;
        _playbackError = '首帧解码失败，请重试或切换线路';
      });
    }
  }

  List<String> _sameFormatBackups(PlayLineDto primary) {
    final targetFmt = primary.format.toLowerCase();
    return _resolvedLines
        .where(
          (l) => l.url != primary.url && l.format.toLowerCase() == targetFmt,
        )
        .map((l) => l.url)
        .toList();
  }

  Future<void> _connectLiveSession({bool isRetry = false}) async {
    final epoch = ++_connectEpoch;
    final c = widget.client!;
    final item = widget.item;
    _frameWatchdog?.cancel();
    _statsTimer?.cancel();
    if (isRetry) {
      if (_danmakuSessionId != null) {
        unawaited(c.closeDanmakuSession(_danmakuSessionId!));
        _danmakuSessionId = null;
      }
      if (_relaySessionId != null && !_controller.isRecording) {
        unawaited(c.relayUnregisterSession(_relaySessionId!));
        _relaySessionId = null;
      }
      if (_leaseHandleId != null) {
        unawaited(c.closeStreamSession(_leaseHandleId!));
        _leaseHandleId = null;
      }
      _selectedLine = 0;
    }
    setState(() {
      _connecting = true;
      _firstFrameReady = false;
      _softFallbackAttempted = false;
      _playbackError = null;
      _statusLabel = '正在解析 ${item.displayPlatform} 原画流…';
    });

    try {
      String loopbackUrl;
      final relayId = 'relay_${item.platformId}_${item.roomId}';

      if (item.platformId == 'iptv' && item.streamUrl != null) {
        final isFlv = item.streamUrl!.toLowerCase().contains('.flv');
        _currentIsFlv = isFlv;
        loopbackUrl = await c.registerRelaySession(
          sessionId: relayId,
          upstreamUrl: item.streamUrl!,
          site: 'iptv',
          isFlv: isFlv,
        );
        _resolvedLines = [
          PlayLineDto(
            lineId: 'iptv_primary',
            url: item.streamUrl!,
            format: isFlv ? 'flv' : 'hls',
          ),
        ];
      } else {
        final lease = await c.openStreamSession(
          item.platformId,
          item.roomId,
          includePrivate: widget.includePrivate,
          isTvMode: widget.isTvMode,
        );
        if (!mounted || epoch != _connectEpoch) {
          if (lease.handleId != null) {
            await c.closeStreamSession(lease.handleId!);
          }
          return;
        }
        _leaseHandleId = lease.handleId;
        _resolvedLines = lease.resolution.lines;
        if (_resolvedLines.isEmpty) {
          setState(() {
            _connecting = false;
            _statusLabel = null;
            _playbackError = '当前未开播或暂无可用线路';
          });
          return;
        }

        if (!isRetry && _selectedLine == 0) {
          _selectedLine = selectPreferredLineIndex([
            for (final l in _resolvedLines)
              (format: l.format, codec: l.codec ?? ''),
          ]);
        }
        final primary =
            _resolvedLines[_selectedLine.clamp(0, _resolvedLines.length - 1)];
        final backups = _sameFormatBackups(primary);
        final isFlv = primary.format.toLowerCase() == 'flv';
        _currentIsFlv = isFlv;

        if (lease.handleId != null) {
          loopbackUrl = await c.registerRelayForLease(
            sessionId: relayId,
            leaseHandleId: lease.handleId!,
            upstreamUrl: primary.url,
            backupUrls: backups,
            site: item.platformId,
            headers: primary.headers,
            isFlv: isFlv,
          );
        } else {
          loopbackUrl = await c.registerRelayWithConfig(
            RelayRegisterRequestDto(
              sessionId: relayId,
              upstreamUrl: primary.url,
              backupUrls: backups,
              site: item.platformId,
              headers: primary.headers,
              isFlv: isFlv,
              stallTimeoutMs: 6000,
            ),
          );
        }
      }
      if (!mounted || epoch != _connectEpoch) return;
      _relaySessionId = relayId;

      try {
        final engine = await MediaKitVideoEngine.forDomain(item.domain);
        if (!mounted || epoch != _connectEpoch) {
          await engine.dispose();
          return;
        }
        _unbindEngineListeners();
        if (_ownsVideoEngine) await _videoEngine.dispose();
        _videoEngine = engine;
        _ownsVideoEngine = true;
        _bindEngineListeners(engine, epoch);
        // Mount Video widget BEFORE player.open() so SurfaceProducer attaches
        // a valid Surface/WID before libmpv negotiates the video output.
        setState(() {
          _liveVideoActive = true;
          _firstFrameReady = false;
          _statusLabel = '正在缓冲首帧…';
        });
        await WidgetsBinding.instance.endOfFrame;
        if (!mounted || epoch != _connectEpoch) return;
        await engine.open(loopbackUrl, isHls: !_currentIsFlv);
        if (!mounted || epoch != _connectEpoch) return;
        _startFrameWatchdog(engine, epoch);
      } on Object catch (e) {
        debugPrint('MediaKitVideoEngine init warning: $e');
        if (!mounted || epoch != _connectEpoch) return;
        setState(() {
          _connecting = false;
          _statusLabel = null;
          _playbackError = '播放器初始化失败：$e';
        });
      }

      // Connect live danmaku (reuse seat lease when available, e.g., niconico)
      if (item.platformId != 'iptv') {
        try {
          final dmSid = _leaseHandleId != null && item.platformId == 'niconico'
              ? await c.connectDanmakuFromLease(_leaseHandleId!)
              : await c.connectLiveDanmaku(item.platformId, item.roomId);
          if (mounted && epoch == _connectEpoch) _danmakuSessionId = dmSid;
        } on Object catch (e) {
          debugPrint('Danmaku connect note: $e');
        }
      }

      // Persist watch history
      unawaited(
        c.recordHistory(
          WatchHistoryEntryDto(
            id: 'hist_${item.platformId}_${item.roomId}_${DateTime.now().millisecondsSinceEpoch}',
            platformId: item.platformId,
            roomId: item.roomId,
            title: item.title,
            creatorName: item.creatorName,
            watchedAtMs: DateTime.now().millisecondsSinceEpoch,
          ),
        ),
      );

      _statsTimer?.cancel();
      _statsTimer = Timer.periodic(const Duration(seconds: 2), (_) async {
        final rid = _relaySessionId;
        if (!mounted || epoch != _connectEpoch || rid == null) return;
        try {
          final s = await c.getRelayStats(rid);
          if (!mounted || epoch != _connectEpoch || s == null) return;
          setState(() {
            _relayStats = s;
            if (!_firstFrameReady &&
                s.bytesTransferred == 0 &&
                (s.lastError?.isNotEmpty ?? false)) {
              _connecting = false;
              _statusLabel = null;
              _playbackError = '上游流连接异常：${s.lastError}';
            }
          });
        } on Object {
          // Transient poll skip.
        }
      });
    } on AppErrorDto catch (e) {
      if (!mounted || epoch != _connectEpoch) return;
      setState(() {
        _connecting = false;
        _statusLabel = null;
        _playbackError = e.requiresAuth
            ? '需要站点通行证验证 · 请前往片库登录'
            : '解析失败：${e.detail}';
      });
    } on Object catch (e) {
      if (!mounted || epoch != _connectEpoch) return;
      setState(() {
        _connecting = false;
        _statusLabel = null;
        _playbackError = '连接失败：$e';
      });
    }
  }

  Future<void> _switchCdnLine(int idx) async {
    setState(() => _selectedLine = idx);
    if (!_useLiveBackend || _resolvedLines.isEmpty) {
      _controller.showFeedbackToast(
        '已切换：${_fallbackCdnLines[idx % _fallbackCdnLines.length].$1}',
      );
      return;
    }
    final epoch = _connectEpoch;
    final c = widget.client!;
    final item = widget.item;
    final line = _resolvedLines[idx.clamp(0, _resolvedLines.length - 1)];
    final backups = _sameFormatBackups(line);
    final relayId =
        _relaySessionId ?? 'relay_${item.platformId}_${item.roomId}';
    try {
      setState(() {
        _connecting = true;
        _firstFrameReady = false;
        _playbackError = null;
        _statusLabel = '正在切换线路…';
      });
      final isFlv = line.format.toLowerCase() == 'flv';
      _currentIsFlv = isFlv;
      final url = await c.registerRelayWithConfig(
        RelayRegisterRequestDto(
          sessionId: relayId,
          leaseHandleId: _leaseHandleId,
          upstreamUrl: line.url,
          backupUrls: backups,
          site: item.platformId,
          headers: line.headers,
          isFlv: isFlv,
          stallTimeoutMs: 6000,
        ),
      );
      if (!mounted || epoch != _connectEpoch) return;
      _relaySessionId = relayId;
      if (_liveVideoActive) {
        final eng = _boundEngine;
        if (eng != null) {
          await eng.open(url, isHls: !isFlv);
          _startFrameWatchdog(eng, epoch);
        } else {
          await _videoEngine.open(url);
        }
      }
      _controller.showFeedbackToast('已切换线路：${line.lineId}');
    } on Object catch (e) {
      if (!mounted || epoch != _connectEpoch) return;
      setState(() {
        _connecting = false;
        _statusLabel = null;
        _playbackError = '切线失败：$e';
      });
      _controller.showFeedbackToast('切线失败：$e');
    }
  }

  Future<void> _toggleRealRecording() async {
    final c = widget.client;
    final rid = _relaySessionId;
    if (!_useLiveBackend || c == null || rid == null) {
      _controller.dispatch(PlayerAction.toggleRecording);
      return;
    }

    if (_controller.isRecording) {
      await c.stopZeroCopyRecord(rid);
      _controller.dispatch(PlayerAction.toggleRecording);
      widget.onRecordingChanged?.call();
      widget.onNotify?.call('已停止零拷贝录制');
    } else {
      final baseDir = widget.appFilesDir ?? Directory.systemTemp.path;
      final outDir = '$baseDir${Platform.pathSeparator}recordings';
      final ok = await c.startZeroCopyRecord(
        sessionId: rid,
        outputDir: outDir,
        filePrefix: '${widget.item.platformId}_${widget.item.roomId}',
      );
      if (ok) {
        _controller.dispatch(PlayerAction.toggleRecording);
        widget.onRecordingChanged?.call();
        widget.onNotify?.call('零拷贝直录已开始');
      } else {
        widget.onNotify?.call('当前流尚未就绪，暂无法启动录制');
      }
    }
  }

  void _seedPreviewDanmaku() {
    _pendingDanmaku.addAll(const [
      DanmakuItem(id: 1, text: '暗曜棱镜质感上线'),
      DanmakuItem(id: 2, text: '60fps 原画直连 · 零拷贝中继稳如磐石'),
    ]);
    if (widget.animateArtwork) {
      _demoDanmakuTimer = Timer.periodic(const Duration(seconds: 2), (timer) {
        if (!mounted || !_controller.danmakuEnabled) return;
        final text = _sampleDanmakuLines[_dmSeq % _sampleDanmakuLines.length];
        _dmSeq++;
        _pendingDanmaku.add(DanmakuItem(id: _dmSeq, text: text));
        if (_pendingDanmaku.length > 24) _pendingDanmaku.removeAt(0);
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

  static bool _isGiftSpamText(String text) {
    final t = text.trim();
    if (t.isEmpty) return true;
    return t.contains('虎粮') ||
        t.contains('小心心') ||
        t.contains('赠送了') ||
        t.contains('粉丝灯牌') ||
        RegExp(r'^.+?\s*[×x]\s*\d+$').hasMatch(t);
  }

  Future<void> _setFullscreen(bool enter) async {
    if (_fullscreen == enter) return;
    setState(() => _fullscreen = enter);
    try {
      if (enter) {
        await SystemChrome.setEnabledSystemUIMode(SystemUiMode.immersiveSticky);
        await SystemChrome.setPreferredOrientations([
          DeviceOrientation.landscapeLeft,
          DeviceOrientation.landscapeRight,
        ]);
      } else {
        await SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge);
        await SystemChrome.setPreferredOrientations([
          DeviceOrientation.portraitUp,
        ]);
      }
    } on Object {
      // Ignore orientation errors in headless widget tests.
    }
  }

  List<DanmakuItem> _drainDanmaku(int maxBatch) {
    final dmSid = _danmakuSessionId;
    if (_useLiveBackend && dmSid != null && widget.client != null) {
      final rawBatch = widget.client!.drainDanmakuFrame(
        dmSid,
        maxBatch: maxBatch,
      );
      final batch = _filterGiftSpam
          ? rawBatch.where((b) => !_isGiftSpamText(b.text)).toList()
          : rawBatch;
      if (batch.isNotEmpty) {
        for (final b in batch) {
          _liveChatFeed.insert(0, (user: '实时', text: b.text));
        }
        if (_liveChatFeed.length > 40) {
          _liveChatFeed.removeRange(40, _liveChatFeed.length);
        }
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) setState(() {});
        });
      }
      return batch;
    }
    if (_pendingDanmaku.isEmpty) return const [];
    final take = _pendingDanmaku.length < maxBatch
        ? _pendingDanmaku.length
        : maxBatch;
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
    if (oldWidget.isCollapsed != widget.isCollapsed && _useLiveBackend) {
      if (widget.isCollapsed) {
        unawaited(PrismPlatformBridge.setKeepScreenOn(false));
        unawaited(PrismPlatformBridge.resetScreenBrightness());
        final eng = _boundEngine;
        if (eng != null) {
          unawaited(eng.setAudioOnly(true));
        }
      } else {
        unawaited(PrismPlatformBridge.setKeepScreenOn(true));
        final eng = _boundEngine;
        if (eng != null) {
          unawaited(eng.setAudioOnly(false));
        }
      }
    }
    if (oldWidget.isBackgroundPaused != widget.isBackgroundPaused &&
        _liveVideoActive) {
      unawaited(_videoEngine.setPlaying(!widget.isBackgroundPaused));
    }
  }

  @override
  void dispose() {
    PrismPlatformBridge.inPipMode.removeListener(_onPipChanged);
    _connectEpoch++;
    _demoDanmakuTimer?.cancel();
    _statsTimer?.cancel();
    _frameWatchdog?.cancel();
    _unbindEngineListeners();
    if (_useLiveBackend) {
      unawaited(PrismPlatformBridge.setKeepScreenOn(false));
      unawaited(PrismPlatformBridge.resetScreenBrightness());
    }
    if (_fullscreen) {
      unawaited(SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge));
      unawaited(
        SystemChrome.setPreferredOrientations([DeviceOrientation.portraitUp]),
      );
    }
    final c = widget.client;
    if (c != null) {
      if (_danmakuSessionId != null) {
        unawaited(c.closeDanmakuSession(_danmakuSessionId!));
      }
      if (_relaySessionId != null && !_controller.isRecording) {
        unawaited(c.relayUnregisterSession(_relaySessionId!));
      }
      if (_leaseHandleId != null) {
        unawaited(c.closeStreamSession(_leaseHandleId!));
      }
    }
    if (_ownsVideoEngine) unawaited(_videoEngine.dispose());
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

  String _formatBytes(int bytes) {
    if (bytes >= 1024 * 1024) {
      return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
    }
    if (bytes >= 1024) {
      return '${(bytes / 1024).toStringAsFixed(0)} KB';
    }
    return '$bytes B';
  }

  void _openLineAndRecordSheet() {
    final lineLabels = _resolvedLines.isNotEmpty
        ? [for (final l in _resolvedLines) (l.lineId, l.format.toUpperCase())]
        : _fallbackCdnLines;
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
                  if (_relayStats != null) ...[
                    const SizedBox(height: 4),
                    Text(
                      '已传输 ${_formatBytes(_relayStats!.bytesTransferred)} · 当前线路 ${_relayStats!.activeLineId} · 切线 ${_relayStats!.failoverCount} 次',
                      style: const TextStyle(
                        color: Color(0xA8FFFFFF),
                        fontSize: 12,
                        fontFeatures: PrismTheme.tabularFeatures,
                      ),
                    ),
                  ],
                  const SizedBox(height: 12),
                  for (var i = 0; i < lineLabels.length; i++) ...[
                    ExpressivePressable(
                      pressedScale: 0.98,
                      onTap: () async {
                        await _switchCdnLine(i);
                        setSheet(() {});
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
                            Expanded(
                              child: Text(
                                lineLabels[i].$1,
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: const TextStyle(
                                  color: Colors.white,
                                  fontSize: 13,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                            ),
                            Text(
                              lineLabels[i].$2,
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
                      onTap: () async {
                        await _toggleRealRecording();
                        setSheet(() {});
                      },
                      child: Container(
                        height: 44,
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: _controller.isRecording
                              ? const Color(0xFFFF2D55)
                              : Colors.white,
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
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

    if (_inPip) {
      final item = widget.item;
      final lineFormat = _resolvedLines.isNotEmpty
          ? _resolvedLines[_selectedLine.clamp(0, _resolvedLines.length - 1)]
                .format
                .toUpperCase()
          : item.specBadge;
      return ColoredBox(
        color: Colors.black,
        child: _buildVideoSurfaceLayer(item, lineFormat),
      );
    }

    if (_fullscreen && _mode == StageLayoutMode.cinema) {
      final item = widget.item;
      final lineFormat = _resolvedLines.isNotEmpty
          ? _resolvedLines[_selectedLine.clamp(0, _resolvedLines.length - 1)]
                .format
                .toUpperCase()
          : item.specBadge;
      return PopScope(
        canPop: false,
        onPopInvokedWithResult: (didPop, _) {
          if (!didPop) unawaited(_setFullscreen(false));
        },
        child: Material(
          color: Colors.black,
          child: Stack(
            fit: StackFit.expand,
            children: [
              _buildVideoSurfaceLayer(item, lineFormat),
              _buildStatusOverlay(),
              DanmakuCanvasOverlay(
                configListenable: _danmakuConfig,
                drainFrameBatch: _drainDanmaku,
              ),
              GestureDetector(
                behavior: HitTestBehavior.translucent,
                onDoubleTap: () {
                  _controller.dispatch(PlayerAction.doubleTapCanvas);
                  unawaited(_videoEngine.setPlaying(_controller.isPlaying));
                },
                onVerticalDragUpdate: (details) {
                  final half = MediaQuery.sizeOf(context).width / 2;
                  final delta = -details.delta.dy / 220;
                  if (details.localPosition.dx < half) {
                    _controller.dispatch(
                      PlayerAction.adjustBrightness,
                      delta: delta,
                    );
                    unawaited(
                      PrismPlatformBridge.setScreenBrightness(
                        _controller.brightness,
                      ),
                    );
                  } else {
                    _controller.dispatch(
                      PlayerAction.adjustVolume,
                      delta: delta,
                    );
                    unawaited(_videoEngine.setVolume(_controller.volume));
                  }
                },
                onTap: () => _controller.dispatch(PlayerAction.tapCanvas),
              ),
              ListenableBuilder(
                listenable: _controller,
                builder: (_, __) {
                  if (_controller.overlayState != PlayerOverlayState.visible) {
                    return const SizedBox.shrink();
                  }
                  return Positioned(
                    top: 16,
                    left: 16,
                    child: SafeArea(
                      child: ExpressivePressable(
                        pressedScale: 0.92,
                        onTap: () => unawaited(_setFullscreen(false)),
                        child: Container(
                          width: 38,
                          height: 38,
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: Colors.black.withValues(alpha: 0.56),
                            shape: BoxShape.circle,
                            border: Border.all(
                              color: Colors.white.withValues(alpha: 0.16),
                            ),
                          ),
                          child: const Icon(
                            Icons.fullscreen_exit_rounded,
                            size: 20,
                            color: Colors.white,
                          ),
                        ),
                      ),
                    ),
                  );
                },
              ),
              ListenableBuilder(
                listenable: _controller,
                builder: (_, __) {
                  final fb = _controller.gestureFeedback;
                  if (fb == null) return const SizedBox.shrink();
                  return Positioned(
                    top: 18,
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
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
                        ),
                        child: Text(
                          fb.label,
                          style: const TextStyle(
                            color: Colors.white,
                            fontSize: 12,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                    ),
                  );
                },
              ),
            ],
          ),
        ),
      );
    }

    return PopScope(
      canPop: widget.onCollapseToMiniPlayer == null,
      onPopInvokedWithResult: (didPop, _) {
        if (!didPop) _collapse();
      },
      child: Material(
        color: const Color(0xFF050507),
        child: Column(
          children: [
            // Unified Stage Top Chrome
            Padding(
              padding: EdgeInsets.fromLTRB(14, topPad + 8, 14, 10),
              child: Row(
                children: [
                  ExpressivePressable(
                    pressedScale: 0.92,
                    onTap: _collapse,
                    child: Container(
                      height: 34,
                      padding: const EdgeInsets.symmetric(horizontal: 12),
                      decoration: BoxDecoration(
                        color: Colors.white.withValues(alpha: 0.12),
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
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
                          SizedBox(width: 4),
                          Text(
                            '灵动小窗',
                            style: TextStyle(
                              color: Colors.white,
                              fontSize: 12.5,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                  const Spacer(),
                  Container(
                    padding: const EdgeInsets.all(3),
                    decoration: BoxDecoration(
                      color: Colors.white.withValues(alpha: 0.10),
                      borderRadius: BorderRadius.circular(
                        PrismTheme.pillRadius,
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
                                      : const Color(0xB8FFFFFF),
                                  fontSize: 11.5,
                                  fontWeight: FontWeight.w700,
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

            // Body switched by 3 flagship modes
            Expanded(
              child: switch (_mode) {
                StageLayoutMode.cinema => _buildCinemaStage(context),
                StageLayoutMode.vertical => _buildVerticalStage(context),
                StageLayoutMode.director => MultiViewDirectorBody(
                  controller: _multiView,
                  availableRooms: widget.queue,
                  animateArtwork: widget.animateArtwork,
                  onPromoteNotify: widget.onNotify,
                ),
              },
            ),
          ],
        ),
      ),
    );
  }

  Widget _buildVideoSurfaceLayer(LiveCardItem item, String lineFormat) {
    return Stack(
      fit: StackFit.expand,
      children: [
        if (_liveVideoActive)
          _videoEngine.buildVideoView(
            context,
            item: item,
            activeLineLabel: lineFormat,
          ),
        // Keep artwork visible above the mounted Video SurfaceProducer until
        // decoded video dimensions arrive so users never see a bare black box.
        IgnorePointer(
          ignoring: _liveVideoActive && _firstFrameReady,
          child: AnimatedOpacity(
            opacity: (_liveVideoActive && _firstFrameReady) ? 0.0 : 1.0,
            duration: const Duration(milliseconds: 220),
            curve: Curves.easeOutCubic,
            child: CinemaStageArtwork(
              scene: item.resolvedScene,
              animate: widget.animateArtwork,
            ),
          ),
        ),
      ],
    );
  }

  Widget _buildStatusOverlay() {
    if (!_connecting && _statusLabel == null && _playbackError == null) {
      return const SizedBox.shrink();
    }
    final isError = _playbackError != null;
    final label = _playbackError ?? _statusLabel ?? '正在连接…';
    return Center(
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 20),
        child: Container(
          padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 10),
          decoration: BoxDecoration(
            color: const Color(0xD9121218),
            borderRadius: BorderRadius.circular(18),
            border: Border.all(color: Colors.white.withValues(alpha: 0.16)),
          ),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  if (_connecting && !isError) ...[
                    const SizedBox(
                      width: 14,
                      height: 14,
                      child: CircularProgressIndicator(
                        strokeWidth: 2,
                        color: Colors.white,
                      ),
                    ),
                    const SizedBox(width: 8),
                  ] else if (isError) ...[
                    const Icon(
                      Icons.error_outline_rounded,
                      size: 16,
                      color: Color(0xFFFF8A8A),
                    ),
                    const SizedBox(width: 6),
                  ],
                  Flexible(
                    child: Text(
                      label,
                      maxLines: 2,
                      overflow: TextOverflow.ellipsis,
                      textAlign: TextAlign.center,
                      style: const TextStyle(
                        color: Colors.white,
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                  ),
                ],
              ),
              if (isError && _useLiveBackend) ...[
                const SizedBox(height: 10),
                Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    ExpressivePressable(
                      pressedScale: 0.94,
                      onTap: () =>
                          unawaited(_connectLiveSession(isRetry: true)),
                      child: Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 12,
                          vertical: 5,
                        ),
                        decoration: BoxDecoration(
                          color: Colors.white,
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
                        ),
                        child: const Text(
                          '重试',
                          style: TextStyle(
                            color: Colors.black,
                            fontSize: 12,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                      ),
                    ),
                    if (_resolvedLines.length > 1) ...[
                      const SizedBox(width: 8),
                      ExpressivePressable(
                        pressedScale: 0.94,
                        onTap: _openLineAndRecordSheet,
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 12,
                            vertical: 5,
                          ),
                          decoration: BoxDecoration(
                            color: Colors.white.withValues(alpha: 0.14),
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: const Text(
                            '切线',
                            style: TextStyle(
                              color: Colors.white,
                              fontSize: 12,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                      ),
                    ],
                  ],
                ),
              ],
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildCinemaStage(BuildContext context) {
    final item = widget.item;
    final accent = Color(item.accentColorValue);
    final lineFormat = _resolvedLines.isNotEmpty
        ? _resolvedLines[_selectedLine.clamp(0, _resolvedLines.length - 1)]
              .format
              .toUpperCase()
        : item.specBadge;
    final statsBadge = _relayStats != null
        ? '$lineFormat · ${_formatBytes(_relayStats!.bytesTransferred)}'
        : lineFormat;

    return Column(
      children: [
        // 16:9 Pure Cinema Frame
        AspectRatio(
          aspectRatio: 16 / 9,
          child: Stack(
            fit: StackFit.expand,
            children: [
              _buildVideoSurfaceLayer(item, lineFormat),
              _buildStatusOverlay(),
              // Layer 1: Independent 120Hz Danmaku Canvas
              DanmakuCanvasOverlay(
                configListenable: _danmakuConfig,
                drainFrameBatch: _drainDanmaku,
              ),
              // Layer 2: Gesture Catcher
              GestureDetector(
                behavior: HitTestBehavior.translucent,
                onDoubleTap: () {
                  _controller.dispatch(PlayerAction.doubleTapCanvas);
                  unawaited(_videoEngine.setPlaying(_controller.isPlaying));
                },
                onVerticalDragUpdate: (details) {
                  final half = MediaQuery.sizeOf(context).width / 2;
                  final delta = -details.delta.dy / 220;
                  if (details.localPosition.dx < half) {
                    _controller.dispatch(
                      PlayerAction.adjustBrightness,
                      delta: delta,
                    );
                    unawaited(
                      PrismPlatformBridge.setScreenBrightness(
                        _controller.brightness,
                      ),
                    );
                  } else {
                    _controller.dispatch(
                      PlayerAction.adjustVolume,
                      delta: delta,
                    );
                    unawaited(_videoEngine.setVolume(_controller.volume));
                  }
                },
                onTap: () => _controller.dispatch(PlayerAction.tapCanvas),
              ),
              // Top-center Transient Gesture Feedback Capsule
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
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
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
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: Text(
                        statsBadge,
                        style: const TextStyle(
                          color: Colors.white,
                          fontSize: 11.5,
                          fontWeight: FontWeight.w600,
                          fontFeatures: PrismTheme.tabularFeatures,
                        ),
                      ),
                    ),
                    Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        ListenableBuilder(
                          listenable: _controller,
                          builder: (_, __) => ExpressivePressable(
                            onTap: _toggleRealRecording,
                            child: Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 10,
                                vertical: 4,
                              ),
                              decoration: BoxDecoration(
                                color: _controller.isRecording
                                    ? const Color(0xFFFF2D55)
                                    : Colors.black.withValues(alpha: 0.56),
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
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
                        const SizedBox(width: 6),
                        ExpressivePressable(
                          pressedScale: 0.90,
                          onTap: () async {
                            final sz = _boundEngine?.videoSize.value;
                            final ok = await PrismPlatformBridge.enterPipMode(
                              width: sz?.width ?? 16,
                              height: sz?.height ?? 9,
                            );
                            if (!ok && mounted) {
                              _controller.showFeedbackToast('当前设备暂不支持画中画');
                            }
                          },
                          child: Container(
                            width: 28,
                            height: 28,
                            alignment: Alignment.center,
                            decoration: BoxDecoration(
                              color: Colors.black.withValues(alpha: 0.56),
                              shape: BoxShape.circle,
                            ),
                            child: const Icon(
                              Icons.picture_in_picture_alt_rounded,
                              size: 15,
                              color: Colors.white,
                            ),
                          ),
                        ),
                        const SizedBox(width: 6),
                        ExpressivePressable(
                          pressedScale: 0.90,
                          onTap: () => unawaited(_setFullscreen(true)),
                          child: Container(
                            width: 28,
                            height: 28,
                            alignment: Alignment.center,
                            decoration: BoxDecoration(
                              color: Colors.black.withValues(alpha: 0.56),
                              shape: BoxShape.circle,
                            ),
                            child: const Icon(
                              Icons.fullscreen_rounded,
                              size: 17,
                              color: Colors.white,
                            ),
                          ),
                        ),
                      ],
                    ),
                  ],
                ),
              ),
            ],
          ),
        ),

        // 14% Ambient Accent Bleed Streamer Header
        Container(
          width: double.infinity,
          padding: const EdgeInsets.fromLTRB(16, 16, 16, 14),
          decoration: BoxDecoration(
            gradient: LinearGradient(
              begin: Alignment.topCenter,
              end: Alignment.bottomCenter,
              colors: [accent.withValues(alpha: 0.16), const Color(0xFF050507)],
            ),
            border: const Border(bottom: BorderSide(color: Color(0x18FFFFFF))),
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
                          [
                            item.creatorName,
                            item.displayPlatform,
                            if (item.viewerLabel.isNotEmpty) item.viewerLabel,
                          ].join(' · '),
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
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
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
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  for (final sc in PlayerSceneMode.values.take(2))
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
                        padding: const EdgeInsets.symmetric(horizontal: 10),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: _sceneMode == sc
                              ? Colors.white
                              : Colors.white.withValues(alpha: 0.10),
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
                        ),
                        child: Text(
                          sc == PlayerSceneMode.cleanStage ? '洁净' : '弹幕',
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
                      padding: const EdgeInsets.symmetric(horizontal: 10),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: Colors.white.withValues(alpha: 0.10),
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: const Text(
                        '听播',
                        style: TextStyle(
                          color: Color(0xD0FFFFFF),
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  ),
                  ExpressivePressable(
                    pressedScale: 0.94,
                    onTap: () {
                      setState(() => _filterGiftSpam = !_filterGiftSpam);
                      _controller.showFeedbackToast(
                        _filterGiftSpam ? '已开启礼物弹幕过滤' : '已显示全部弹幕',
                      );
                    },
                    child: Container(
                      height: 30,
                      padding: const EdgeInsets.symmetric(horizontal: 10),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: _filterGiftSpam
                            ? Colors.white.withValues(alpha: 0.22)
                            : Colors.white.withValues(alpha: 0.10),
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: Text(
                        _filterGiftSpam ? '已滤礼' : '滤礼',
                        style: const TextStyle(
                          color: Color(0xD0FFFFFF),
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ),
                  ),
                  ExpressivePressable(
                    pressedScale: 0.94,
                    onTap: _openLineAndRecordSheet,
                    child: Container(
                      height: 30,
                      padding: const EdgeInsets.symmetric(horizontal: 11),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: Colors.white.withValues(alpha: 0.10),
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: const Text(
                        '线路/直录',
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
            ],
          ),
        ),

        // Editorial live chat feed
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
              if (_liveChatFeed.isNotEmpty)
                for (final line in _liveChatFeed)
                  _EditorialChatLine(user: line.user, message: line.text)
              else if (_useLiveBackend)
                const Text(
                  '弹幕通道已连接，等待观众发言…',
                  style: TextStyle(color: Color(0x88FFFFFF), fontSize: 13),
                )
              else ...[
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
              ],
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildVerticalStage(BuildContext context) {
    final verticalPool = widget.queue.isEmpty ? [widget.item] : widget.queue;
    return PageView.builder(
      scrollDirection: Axis.vertical,
      itemCount: verticalPool.length,
      itemBuilder: (context, idx) {
        final vItem = verticalPool[idx];
        final isActiveRoom =
            vItem.platformId == widget.item.platformId &&
            vItem.roomId == widget.item.roomId;
        final vLineFormat = _resolvedLines.isNotEmpty
            ? _resolvedLines[_selectedLine.clamp(0, _resolvedLines.length - 1)]
                  .format
                  .toUpperCase()
            : vItem.specBadge;
        return Stack(
          fit: StackFit.expand,
          children: [
            if (isActiveRoom && _liveVideoActive)
              _buildVideoSurfaceLayer(vItem, vLineFormat)
            else
              CinemaStageArtwork(
                scene: vItem.resolvedScene,
                animate: widget.animateArtwork,
              ),
            if (isActiveRoom) _buildStatusOverlay(),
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
                    onTap: () =>
                        setState(() => _mode = StageLayoutMode.director),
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
