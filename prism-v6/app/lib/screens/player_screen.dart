import 'dart:async';
import 'dart:io';
import 'dart:ui' show ImageFilter;

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../bridge/ffi_prism_core_client.dart';
import '../bridge/platform_bridge.dart';
import '../bridge/prism_core_client.dart';
import '../models/prism_models.dart';
import '../models/prism_preferences.dart';
import '../player/decoder_policy.dart';
import '../player/media_kit_video_engine.dart';
import '../player/prism_video_engine.dart';
import '../services/live_translation_service.dart';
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

enum _DanmakuConnState { idle, connecting, connected, unsupported, failed }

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
/// Wired end-to-end to `PrismCoreClient` (lease + quality/CDN line switching +
/// loopback relay + failover + live danmaku + zero-copy sliced recording +
/// watch history with elapsed duration + vertical swipe channel switching).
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
    this.enablePreviewSeed = false,
    this.isCollapsed = false,
    this.audioOnly = false,
    this.autoStartRecording = false,
    this.isBackgroundPaused = false,
    this.uiPreferences = const PrismUiPreferences(),
    this.onUiPreferencesChanged,
    this.onCollapseToMiniPlayer,
    this.onActiveRoomChanged,
    this.onRoomHydrated,
    this.onToggleFollow,
    this.onPlayAudioOnlyCollapse,
    this.onRecordingChanged,
    this.onNotify,
    this.animateArtwork = true,
    this.translationService,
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
  final bool enablePreviewSeed;
  final bool isCollapsed;
  final bool audioOnly;
  final bool autoStartRecording;
  final bool isBackgroundPaused;
  final PrismUiPreferences uiPreferences;
  final ValueChanged<PrismUiPreferences>? onUiPreferencesChanged;
  final VoidCallback? onCollapseToMiniPlayer;
  final ValueChanged<LiveCardItem>? onActiveRoomChanged;
  final ValueChanged<LiveCardItem>? onRoomHydrated;
  final ValueChanged<LiveCardItem>? onToggleFollow;
  final ValueChanged<LiveCardItem>? onPlayAudioOnlyCollapse;
  final VoidCallback? onRecordingChanged;
  final ValueChanged<String>? onNotify;
  final bool animateArtwork;
  final LiveTranslationService? translationService;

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
  late LiveCardItem _currentItem;
  late StageLayoutMode _mode;
  late PlayerSceneMode _sceneMode;
  PageController? _verticalPageController;
  bool _syncingVerticalPage = false;

  Timer? _demoDanmakuTimer;
  Timer? _statsTimer;
  Timer? _frameWatchdog;
  late final LiveTranslationService _translator;
  late final bool _ownsTranslator;
  int _chatSeq = 1;
  final Set<int> _translatingSeqs = <int>{};
  int _transportRecoveryAttempts = 0;
  DateTime? _lastTransportRecoveryAt;
  bool _missingPackHintShown = false;

  final List<DanmakuItem> _pendingDanmaku = <DanmakuItem>[];
  final ValueNotifier<
    List<
      ({int seq, String user, String text, String? translated, bool isPriority})
    >
  >
  _liveChatFeedNotifier =
      ValueNotifier<
        List<
          ({
            int seq,
            String user,
            String text,
            String? translated,
            bool isPriority,
          })
        >
      >(const []);
  final ValueNotifier<
    List<({int seq, DanmakuItem item, String? translated, int expiresAtMs})>
  >
  _pinnedSuperChatsNotifier =
      ValueNotifier<
        List<({int seq, DanmakuItem item, String? translated, int expiresAtMs})>
      >(const []);
  bool _holdingCleanPeek = false;
  int _dmSeq = 1;
  int _selectedLine = 0;
  int _connectEpoch = 0;

  // Watch history duration tracking
  String? _activeHistoryId;
  int? _watchStartedAtMs;

  // Live backend session state
  bool _connecting = false;
  bool _liveVideoActive = false;
  bool _firstFrameReady = false;
  bool _softFallbackAttempted = false;
  bool _softReopenAttempted = false;
  bool _fullscreen = false;
  bool _filterGiftSpam = true;
  bool _currentIsFlv = true;
  bool _inPip = false;
  String? _statusLabel;
  String? _playbackError;
  String _appliedQualityId = '';
  List<PlayQualityDto> _resolvedQualities = const [];
  List<PlayLineDto> _resolvedLines = const [];
  LiveBufferProfile _bufferProfile = LiveBufferProfile.balanced;
  int? _leaseHandleId;
  int? _danmakuSessionId;
  _DanmakuConnState _danmakuState = _DanmakuConnState.idle;
  String? _danmakuError;
  String? _relaySessionId;
  RelayStatsDto? _relayStats;
  int _lineSwitchEpoch = 0;

  MediaKitVideoEngine? _boundEngine;
  VoidCallback? _videoSizeListener;
  VoidCallback? _audioReadyListener;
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
      _currentItem.platformId != 'vault';

  bool get _effectiveAudioOnly => widget.audioOnly;

  bool get _isDirectorActive =>
      _mode == StageLayoutMode.director && !widget.isCollapsed && !_inPip;

  void _syncMainEngineForDirector({required bool wasDirector}) {
    if (!_liveVideoActive) return;
    final isDirector = _isDirectorActive;
    if (!wasDirector && isDirector) {
      unawaited(_videoEngine.setMuted(true));
      unawaited(_videoEngine.setPlaying(false));
    } else if (wasDirector && !isDirector) {
      unawaited(_videoEngine.setMuted(_controller.isMuted));
      unawaited(
        _videoEngine.setPlaying(
          _controller.isPlaying && !widget.isBackgroundPaused,
        ),
      );
    }
  }

  List<LiveCardItem> get _verticalPool {
    if (widget.queue.isEmpty) return [_currentItem];
    if (widget.queue.any((r) => r.roomKey == _currentItem.roomKey)) {
      return widget.queue;
    }
    return [_currentItem, ...widget.queue];
  }

  int _indexInVerticalPool(LiveCardItem target) {
    final pool = _verticalPool;
    final idx = pool.indexWhere((r) => r.roomKey == target.roomKey);
    return idx >= 0 ? idx : 0;
  }

  void _onPipChanged() {
    if (!mounted) return;
    final wasDirector = _isDirectorActive;
    setState(() => _inPip = PrismPlatformBridge.inPipMode.value);
    _syncMainEngineForDirector(wasDirector: wasDirector);
  }

  @override
  void initState() {
    super.initState();
    PrismPlatformBridge.inPipMode.addListener(_onPipChanged);
    _inPip = PrismPlatformBridge.inPipMode.value;
    _currentItem = widget.item;
    _ownsTranslator = widget.translationService == null;
    _translator = widget.translationService ?? LiveTranslationService();
    _bufferProfile = DecoderPolicyConfig.forDomain(
      _currentItem.domain,
      platform: decoderPlatformOf(defaultTargetPlatform),
    ).bufferProfile;
    _ownsVideoEngine = widget.videoEngine == null;
    _videoEngine = widget.videoEngine ?? StubPrismVideoEngine();
    _ownsMultiView = widget.multiViewController == null;
    _multiView =
        widget.multiViewController ??
        MultiViewController(
          initialSlots: widget.queue.isEmpty
              ? [_currentItem]
              : widget.queue.take(3).toList(),
        );
    _mode =
        widget.initialMode ??
        (_currentItem.aspect == AspectProfile.portrait9x16
            ? StageLayoutMode.vertical
            : StageLayoutMode.cinema);
    _verticalPageController = PageController(
      initialPage: _indexInVerticalPool(_currentItem),
    );
    _sceneMode = _initialScene(_currentItem.domain);
    _controller = PlayerInteractionController(
      initialDanmakuEnabled: _sceneMode != PlayerSceneMode.pureImmersion,
      autoHideOnStart: false,
    );
    _danmakuConfig = ValueNotifier<DanmakuRenderConfig>(
      _configFor(_sceneMode, enabled: _controller.danmakuEnabled),
    );

    _startHistoryVisit(_currentItem);
    unawaited(_hydrateRoomMetadata(_currentItem, _connectEpoch));
    if (widget.uiPreferences.translation.enabled) {
      unawaited(
        _translator.warmUpForPlatform(
          _currentItem.platformId,
          widget.uiPreferences.translation,
        ),
      );
    }

    if (_useLiveBackend) {
      if (!widget.audioOnly && !widget.isCollapsed) {
        unawaited(PrismPlatformBridge.setKeepScreenOn(true));
      }
      unawaited(
        _connectLiveSession(autoRecordOnReady: widget.autoStartRecording),
      );
    } else if (widget.enablePreviewSeed) {
      _seedPreviewDanmaku();
      if (widget.autoStartRecording && !_controller.isRecording) {
        unawaited(_toggleRealRecording());
      }
    } else {
      if (widget.client != null) {
        unawaited(_connectDanmakuForItem(_currentItem, _connectEpoch));
      }
      if (widget.autoStartRecording && !_controller.isRecording) {
        unawaited(_toggleRealRecording());
      }
    }
  }

  void _startHistoryVisit(LiveCardItem item) {
    final c = widget.client;
    if (c == null ||
        item.platformId == 'vault' ||
        item.platformId == 'local_recording') {
      return;
    }
    final now = DateTime.now().millisecondsSinceEpoch;
    final hid = 'hist_${item.platformId}_${item.roomId}';
    _activeHistoryId = hid;
    _watchStartedAtMs = now;
    unawaited(
      c.recordHistory(
        WatchHistoryEntryDto(
          id: hid,
          platformId: item.platformId,
          roomId: item.roomId,
          title: item.title,
          creatorName: item.creatorName,
          watchedAtMs: now,
          durationSecs: 0,
        ),
      ),
    );
  }

  void _flushHistoryDuration() {
    final c = widget.client;
    final hid = _activeHistoryId;
    final started = _watchStartedAtMs;
    if (c == null || hid == null || started == null) return;
    final elapsedSecs =
        ((DateTime.now().millisecondsSinceEpoch - started) / 1000)
            .round()
            .clamp(1, 86400 * 7);
    final snapItem = _currentItem;
    _activeHistoryId = null;
    _watchStartedAtMs = null;
    unawaited(
      c.recordHistory(
        WatchHistoryEntryDto(
          id: hid,
          platformId: snapItem.platformId,
          roomId: snapItem.roomId,
          title: snapItem.title,
          creatorName: snapItem.creatorName,
          watchedAtMs: started,
          durationSecs: elapsedSecs,
        ),
      ),
    );
  }

  Future<void> _hydrateRoomMetadata(LiveCardItem item, int epoch) async {
    final c = widget.client;
    if (c == null ||
        c is StubPrismCoreClient ||
        item.platformId == 'iptv' ||
        item.platformId == 'local_recording' ||
        item.platformId == 'vault') {
      return;
    }
    try {
      final detail = await c.fetchRoomDetail(
        item.platformId,
        item.roomId,
        includePrivate: widget.includePrivate,
        isTvMode: widget.isTvMode,
        requestId: 'player_detail_${item.platformId}_${item.roomId}',
      );
      if (!mounted ||
          epoch != _connectEpoch ||
          _currentItem.roomKey != item.roomKey) {
        return;
      }
      final vStr = formatViewerCount(detail.viewerCount);
      final updated = _currentItem.copyWith(
        title: detail.title.isNotEmpty ? detail.title : _currentItem.title,
        creatorName: detail.creatorName.isNotEmpty
            ? detail.creatorName
            : _currentItem.creatorName,
        isLive: detail.isLive,
        viewerLabel: vStr.isNotEmpty ? vStr : _currentItem.viewerLabel,
        coverUrl: detail.coverUrl ?? _currentItem.coverUrl,
        domain: detail.domain != ContentDomainKind.custom
            ? detail.domain
            : _currentItem.domain,
        aspect: detail.aspect != AspectProfile.auto
            ? detail.aspect
            : _currentItem.aspect,
      );
      setState(() => _currentItem = updated);
      widget.onRoomHydrated?.call(updated);
    } on Object {
      // Non-fatal metadata enrichment.
    }
  }

  void _unbindEngineListeners() {
    final prev = _boundEngine;
    if (prev != null) {
      if (_videoSizeListener != null) {
        prev.firstFrameRendered.removeListener(_videoSizeListener!);
      }
      if (_audioReadyListener != null) {
        prev.hasAudio.removeListener(_audioReadyListener!);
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
    _audioReadyListener = null;
    _errorListener = null;
    _decoderFailureListener = null;
  }

  void _bindEngineListeners(MediaKitVideoEngine engine, int epoch) {
    _unbindEngineListeners();
    void onFirstFrame() {
      if (!mounted || epoch != _connectEpoch) return;
      if (engine.firstFrameRendered.value && !_firstFrameReady) {
        _frameWatchdog?.cancel();
        _transportRecoveryAttempts = 0;
        setState(() {
          _firstFrameReady = true;
          _connecting = false;
          _playbackError = null;
          _statusLabel = null;
        });
      }
    }

    void onAudioReady() {
      if (!mounted || epoch != _connectEpoch) return;
      if (_effectiveAudioOnly && engine.hasAudio.value && !_firstFrameReady) {
        _frameWatchdog?.cancel();
        _transportRecoveryAttempts = 0;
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
      if (err == null) return;
      if (isTransportOrHttpErrorLog(err) &&
          !isHardwareDecoderFailureLog(err) &&
          _currentItem.platformId != 'local_recording' &&
          _useLiveBackend) {
        final now = DateTime.now();
        if (_firstFrameReady &&
            _lastTransportRecoveryAt != null &&
            now.difference(_lastTransportRecoveryAt!) >=
                const Duration(seconds: 30)) {
          _transportRecoveryAttempts = 0;
        }
        if (_transportRecoveryAttempts < 2) {
          final wasPlaying = _firstFrameReady;
          _transportRecoveryAttempts++;
          _lastTransportRecoveryAt = now;
          engine.clearLastError();
          _frameWatchdog?.cancel();
          setState(() {
            _connecting = true;
            _playbackError = null;
            _statusLabel = wasPlaying
                ? '播放中断或签名过期，正在自动续签重连…'
                : '流链接失效或网络波动，正在刷新签名线路…';
          });
          unawaited(
            _connectLiveSession(
              isRetry: true,
              qualityIdOverride: _appliedQualityId.isNotEmpty
                  ? _appliedQualityId
                  : null,
            ),
          );
          return;
        }
        if (_firstFrameReady) {
          _frameWatchdog?.cancel();
          setState(() {
            _connecting = false;
            _statusLabel = null;
            _playbackError = '流连接已断开，请点击重试或切换线路';
          });
          return;
        }
      }
      if (_firstFrameReady) return;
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
    _videoSizeListener = onFirstFrame;
    _audioReadyListener = onAudioReady;
    _errorListener = onError;
    _decoderFailureListener = onDecoderFailure;
    engine.firstFrameRendered.addListener(onFirstFrame);
    engine.hasAudio.addListener(onAudioReady);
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
      if (_effectiveAudioOnly && engine.hasAudio.value) {
        setState(() {
          _firstFrameReady = true;
          _connecting = false;
          _statusLabel = null;
        });
        return;
      }
      if (!engine.isUsingSoftwareDecoder &&
          !_softFallbackAttempted &&
          !_effectiveAudioOnly) {
        unawaited(_triggerSoftwareFallback(engine, epoch));
      } else if (engine.isUsingSoftwareDecoder &&
          engine.videoSize.value != null &&
          !_softReopenAttempted &&
          !_effectiveAudioOnly &&
          _useLiveBackend) {
        _softReopenAttempted = true;
        setState(() {
          _connecting = true;
          _playbackError = null;
          _statusLabel = '正在重建视频纹理…';
        });
        unawaited(
          _connectLiveSession(
            isRetry: true,
            qualityIdOverride: _appliedQualityId.isNotEmpty
                ? _appliedQualityId
                : null,
          ),
        );
      } else {
        setState(() {
          _connecting = false;
          _statusLabel = null;
          _playbackError = _effectiveAudioOnly
              ? '音频流握手超时，请重试或切换线路'
              : '首帧渲染超时，请重试或切换线路';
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

  void _startStatsWatchdogTimer(PrismCoreClient c, int epoch) {
    _statsTimer?.cancel();
    _statsTimer = Timer.periodic(const Duration(seconds: 2), (_) async {
      final rid =
          _relaySessionId ??
          'relay_${_currentItem.platformId}_${_currentItem.roomId}';
      if (!mounted || epoch != _connectEpoch) return;
      try {
        final s = await c.getRelayStats(rid);
        if (!mounted || epoch != _connectEpoch || s == null) return;
        if (_controller.isRecording &&
            (s.recordingError?.isNotEmpty ?? false)) {
          _controller.dispatch(PlayerAction.toggleRecording);
          widget.onRecordingChanged?.call();
          final errText = '录制写入中断：${s.recordingError}';
          _controller.showFeedbackToast(errText);
          widget.onNotify?.call(errText);
        }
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
  }

  Future<void> _teardownActiveBackendHandles({
    bool preserveActiveRecording = true,
  }) async {
    _frameWatchdog?.cancel();
    _statsTimer?.cancel();
    final c = widget.client;
    if (c == null) return;
    if (_danmakuSessionId != null) {
      final sid = _danmakuSessionId!;
      _danmakuSessionId = null;
      unawaited(c.closeDanmakuSession(sid));
    }
    if (_relaySessionId != null) {
      final rid = _relaySessionId!;
      final keepRec = preserveActiveRecording && _controller.isRecording;
      _relaySessionId = null;
      if (!keepRec) {
        unawaited(c.relayUnregisterSession(rid));
      }
    }
    if (_leaseHandleId != null) {
      final hid = _leaseHandleId!;
      _leaseHandleId = null;
      unawaited(c.closeStreamSession(hid));
    }
  }

  Future<void> _connectLiveSession({
    bool isRetry = false,
    String? qualityIdOverride,
    bool autoRecordOnReady = false,
  }) async {
    final epoch = ++_connectEpoch;
    final c = widget.client!;
    final item = _currentItem;
    await _teardownActiveBackendHandles(preserveActiveRecording: !isRetry);
    if (isRetry || qualityIdOverride != null) {
      _selectedLine = 0;
    }
    if (!isRetry) {
      _transportRecoveryAttempts = 0;
      _softReopenAttempted = false;
    }

    setState(() {
      _connecting = true;
      _firstFrameReady = false;
      _liveVideoActive = false;
      _softFallbackAttempted = false;
      _playbackError = null;
      _relayStats = null;
      _statusLabel = qualityIdOverride != null
          ? '正在切换画质…'
          : '正在解析 ${item.displayPlatform} 原画流…';
    });

    try {
      String loopbackUrl;
      final relayId = 'relay_${item.platformId}_${item.roomId}';

      if (item.platformId == 'local_recording' && item.streamUrl != null) {
        _currentIsFlv = false;
        _resolvedQualities = const [];
        _appliedQualityId = 'local';
        _resolvedLines = [
          PlayLineDto(lineId: '本地零拷贝录像', url: item.streamUrl!, format: 'LOCAL'),
        ];
        if (mounted && epoch == _connectEpoch) {
          setState(() {
            _danmakuState = _DanmakuConnState.unsupported;
            _danmakuError = null;
          });
        }
        try {
          final engine = await MediaKitVideoEngine.forDomain(
            item.domain,
            audioOnly: _effectiveAudioOnly,
          );
          if (!mounted || epoch != _connectEpoch) {
            await engine.dispose();
            return;
          }
          await engine.setBufferProfile(_bufferProfile);
          _unbindEngineListeners();
          if (_ownsVideoEngine) await _videoEngine.dispose();
          _videoEngine = engine;
          _ownsVideoEngine = true;
          _bindEngineListeners(engine, epoch);
          setState(() {
            _liveVideoActive = true;
            _firstFrameReady = false;
            _statusLabel = '正在打开本地录制文件…';
          });
          await WidgetsBinding.instance.endOfFrame;
          if (!mounted || epoch != _connectEpoch) return;
          await engine.open(item.streamUrl!, isHls: false);
          if (_isDirectorActive) {
            await engine.setMuted(true);
            await engine.setPlaying(false);
          } else if (widget.isBackgroundPaused) {
            await engine.setPlaying(false);
          }
          if (!mounted || epoch != _connectEpoch) return;
          if (!_isDirectorActive && !widget.isBackgroundPaused) {
            _startFrameWatchdog(engine, epoch);
          }
        } on Object catch (e) {
          if (!mounted || epoch != _connectEpoch) return;
          setState(() {
            _connecting = false;
            _statusLabel = null;
            _playbackError = '本地录制文件打开失败：$e';
          });
        }
        return;
      }

      if (item.platformId == 'iptv' && item.streamUrl != null) {
        final rawStream = item.streamUrl!.trim();
        final lowStream = rawStream.toLowerCase();
        final isFlv = lowStream.contains('.flv');
        final isHttp =
            lowStream.startsWith('http://') || lowStream.startsWith('https://');
        _currentIsFlv = isFlv;
        if (isHttp) {
          loopbackUrl = await c.registerRelaySession(
            sessionId: relayId,
            upstreamUrl: rawStream,
            site: 'iptv',
            isFlv: isFlv,
          );
        } else {
          loopbackUrl = rawStream;
        }
        _resolvedQualities = const [];
        _appliedQualityId = 'default';
        final schemeTag =
            Uri.tryParse(rawStream)?.scheme.toUpperCase() ?? 'DIRECT';
        _resolvedLines = [
          PlayLineDto(
            lineId: isHttp ? 'iptv_primary' : 'iptv_${schemeTag.toLowerCase()}',
            url: rawStream,
            format: isHttp ? (isFlv ? 'flv' : 'hls') : schemeTag.toLowerCase(),
          ),
        ];
      } else {
        final lease = await c.openStreamSession(
          item.platformId,
          item.roomId,
          qualityId: qualityIdOverride,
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
        _resolvedQualities = lease.resolution.qualities;
        _appliedQualityId = lease.resolution.appliedQualityId;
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
      if (!mounted || epoch != _connectEpoch) {
        unawaited(c.relayUnregisterSession(relayId));
        return;
      }
      _relaySessionId = relayId;

      try {
        final engine = await MediaKitVideoEngine.forDomain(
          item.domain,
          audioOnly: _effectiveAudioOnly,
        );
        if (!mounted || epoch != _connectEpoch) {
          await engine.dispose();
          return;
        }
        await engine.setBufferProfile(_bufferProfile);
        _unbindEngineListeners();
        if (_ownsVideoEngine) await _videoEngine.dispose();
        _videoEngine = engine;
        _ownsVideoEngine = true;
        _bindEngineListeners(engine, epoch);
        setState(() {
          _liveVideoActive = true;
          _firstFrameReady = false;
          _statusLabel = _effectiveAudioOnly ? '正在连接纯音频流…' : '正在缓冲首帧…';
        });
        await WidgetsBinding.instance.endOfFrame;
        if (!mounted || epoch != _connectEpoch) return;
        await engine.open(loopbackUrl, isHls: !_currentIsFlv);
        if (_isDirectorActive) {
          await engine.setMuted(true);
          await engine.setPlaying(false);
        } else if (widget.isBackgroundPaused) {
          await engine.setPlaying(false);
        }
        if (!mounted || epoch != _connectEpoch) return;
        if (!_isDirectorActive && !widget.isBackgroundPaused) {
          _startFrameWatchdog(engine, epoch);
        }
      } on Object catch (e) {
        debugPrint('MediaKitVideoEngine init warning: $e');
        if (!mounted || epoch != _connectEpoch) return;
        setState(() {
          _connecting = false;
          _statusLabel = null;
          _playbackError = '播放器初始化失败：$e';
        });
      }

      if (autoRecordOnReady && !_controller.isRecording) {
        await _toggleRealRecording();
      }

      // Connect live danmaku (reuse seat lease when available, e.g., niconico)
      await _connectDanmakuForItem(item, epoch);

      _startStatsWatchdogTimer(c, epoch);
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

  Future<void> _connectDanmakuForItem(LiveCardItem item, int epoch) async {
    final c = widget.client;
    if (c == null ||
        item.platformId == 'iptv' ||
        item.platformId == 'local_recording' ||
        item.platformId == 'vault') {
      if (mounted && epoch == _connectEpoch) {
        setState(() {
          _danmakuState = _DanmakuConnState.unsupported;
          _danmakuError = null;
        });
      }
      return;
    }
    if (mounted && epoch == _connectEpoch) {
      setState(() {
        _danmakuState = _DanmakuConnState.connecting;
        _danmakuError = null;
      });
    }
    try {
      final dmSid = _leaseHandleId != null && item.platformId == 'niconico'
          ? await c.connectDanmakuFromLease(_leaseHandleId!)
          : await c.connectLiveDanmaku(item.platformId, item.roomId);
      if (mounted && epoch == _connectEpoch) {
        setState(() {
          _danmakuSessionId = dmSid;
          _danmakuState = _DanmakuConnState.connected;
          _danmakuError = null;
        });
      } else {
        unawaited(c.closeDanmakuSession(dmSid));
      }
    } on AppErrorDto catch (e) {
      if (!mounted || epoch != _connectEpoch) return;
      final unsupported =
          e.code == 'unimplemented' || e.code == 'not_supported';
      setState(() {
        _danmakuState = unsupported
            ? _DanmakuConnState.unsupported
            : _DanmakuConnState.failed;
        _danmakuError = unsupported ? null : e.detail;
      });
    } on Object catch (e) {
      if (!mounted || epoch != _connectEpoch) return;
      setState(() {
        _danmakuState = _DanmakuConnState.failed;
        _danmakuError = '$e';
      });
    }
  }

  Future<void> _reconnectDanmaku() async {
    final c = widget.client;
    if (c == null) return;
    if (_danmakuSessionId != null) {
      final sid = _danmakuSessionId!;
      _danmakuSessionId = null;
      unawaited(c.closeDanmakuSession(sid));
    }
    await _connectDanmakuForItem(_currentItem, _connectEpoch);
  }

  Future<void> _switchToRoomInternal(
    LiveCardItem nextRoom, {
    required bool fromVerticalSwipe,
    bool autoRecord = false,
  }) async {
    if (_currentItem.roomKey == nextRoom.roomKey) return;
    _flushHistoryDuration();
    if (_controller.isRecording) {
      final oldRid =
          _relaySessionId ??
          'relay_${_currentItem.platformId}_${_currentItem.roomId}';
      _controller.dispatch(PlayerAction.toggleRecording);
      if (widget.client != null) {
        try {
          await widget.client!.stopZeroCopyRecord(oldRid);
        } on Object {
          // Best-effort stop on room transition.
        }
      }
      widget.onRecordingChanged?.call();
      widget.onNotify?.call('切换直播间，已保存并结束上一场录制');
    }

    setState(() {
      _currentItem = nextRoom;
      _selectedLine = 0;
      _resolvedQualities = const [];
      _resolvedLines = const [];
      _appliedQualityId = '';
      _liveChatFeedNotifier.value = const [];
      _pinnedSuperChatsNotifier.value = const [];
      _translatingSeqs.clear();
      _transportRecoveryAttempts = 0;
      _lastTransportRecoveryAt = null;
      _missingPackHintShown = false;
      _firstFrameReady = false;
      _liveVideoActive = false;
      _connecting = _useLiveBackend;
      _statusLabel = _useLiveBackend ? '正在切换直播间…' : null;
      _danmakuState = _DanmakuConnState.idle;
      _danmakuError = null;
      _playbackError = null;
      _relayStats = null;
      _bufferProfile = DecoderPolicyConfig.forDomain(
        nextRoom.domain,
        platform: decoderPlatformOf(defaultTargetPlatform),
      ).bufferProfile;
    });

    if (!fromVerticalSwipe &&
        _verticalPageController != null &&
        _verticalPageController!.hasClients) {
      final targetIdx = _indexInVerticalPool(nextRoom);
      _syncingVerticalPage = true;
      _verticalPageController!.jumpToPage(targetIdx);
      _syncingVerticalPage = false;
    }

    _startHistoryVisit(nextRoom);
    if (widget.uiPreferences.translation.enabled) {
      unawaited(
        _translator.warmUpForPlatform(
          nextRoom.platformId,
          widget.uiPreferences.translation,
        ),
      );
    }
    if (fromVerticalSwipe) {
      HapticFeedback.selectionClick();
      widget.onActiveRoomChanged?.call(nextRoom);
    }
    unawaited(_hydrateRoomMetadata(nextRoom, _connectEpoch + 1));

    if (_useLiveBackend) {
      await _connectLiveSession(autoRecordOnReady: autoRecord);
    } else {
      if (!widget.enablePreviewSeed && widget.client != null) {
        if (_danmakuSessionId != null) {
          final sid = _danmakuSessionId!;
          _danmakuSessionId = null;
          unawaited(widget.client!.closeDanmakuSession(sid));
        }
        unawaited(_connectDanmakuForItem(nextRoom, _connectEpoch));
      }
      if (autoRecord && !_controller.isRecording) {
        await _toggleRealRecording();
      }
    }
  }

  void _handleVerticalPageChanged(int pageIdx) {
    if (_syncingVerticalPage) return;
    final pool = _verticalPool;
    if (pageIdx < 0 || pageIdx >= pool.length) return;
    final nextRoom = pool[pageIdx];
    unawaited(_switchToRoomInternal(nextRoom, fromVerticalSwipe: true));
  }

  Future<void> _switchQuality(String qualityId) async {
    if (qualityId.isEmpty || qualityId == _appliedQualityId) return;
    setState(() => _appliedQualityId = qualityId);
    if (!_useLiveBackend) {
      _controller.showFeedbackToast('已切换画质：$qualityId');
      return;
    }
    await _connectLiveSession(qualityIdOverride: qualityId);
  }

  Future<void> _switchBufferProfile(LiveBufferProfile profile) async {
    setState(() => _bufferProfile = profile);
    final eng = _boundEngine;
    if (eng != null) {
      await eng.setBufferProfile(profile);
    }
    final label = switch (profile) {
      LiveBufferProfile.ultraLow => '极速低延 (3s)',
      LiveBufferProfile.balanced => '均衡防抖 (8s)',
      LiveBufferProfile.antiStall => '弱网稳流 (20s)',
    };
    _controller.showFeedbackToast('缓冲策略：$label');
  }

  Future<void> _switchCdnLine(int idx) async {
    final prevLine = _selectedLine;
    final prevIsFlv = _currentIsFlv;
    final switchSeq = ++_lineSwitchEpoch;
    setState(() => _selectedLine = idx);
    if (!_useLiveBackend || _resolvedLines.isEmpty) {
      _controller.showFeedbackToast(
        '已切换：${_fallbackCdnLines[idx % _fallbackCdnLines.length].$1}',
      );
      return;
    }
    final epoch = _connectEpoch;
    final c = widget.client!;
    final item = _currentItem;
    final line = _resolvedLines[idx.clamp(0, _resolvedLines.length - 1)];
    final backups = _sameFormatBackups(line);
    final isFlv = line.format.toLowerCase() == 'flv';
    final relayId =
        _relaySessionId ?? 'relay_${item.platformId}_${item.roomId}';

    // Fast path: hot-swap upstream route inside Rust relay without tearing down
    // the local loopback socket or interrupting an active zero-copy recording!
    if (_relaySessionId != null && isFlv == prevIsFlv) {
      try {
        final switched = await c.switchRelayRoute(
          sessionId: relayId,
          upstreamUrl: line.url,
          backupUrls: backups,
          headers: line.headers,
          expiresAtMs: line.expiresAtMs,
        );
        if (!mounted ||
            epoch != _connectEpoch ||
            switchSeq != _lineSwitchEpoch) {
          return;
        }
        if (switched) {
          _controller.showFeedbackToast('已无感热切线路：${line.lineId}');
          return;
        }
      } on Object {
        // Fall through to full relay re-registration if hot-switch unavailable.
      }
    }

    try {
      setState(() {
        _connecting = true;
        _firstFrameReady = false;
        _playbackError = null;
        _statusLabel = '正在切换线路…';
      });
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
      if (!mounted || epoch != _connectEpoch || switchSeq != _lineSwitchEpoch) {
        return;
      }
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
      if (!mounted || epoch != _connectEpoch || switchSeq != _lineSwitchEpoch) {
        return;
      }
      setState(() {
        _selectedLine = prevLine;
        _currentIsFlv = prevIsFlv;
        _connecting = false;
        _statusLabel = null;
        _playbackError = '切线失败：$e';
      });
      _controller.showFeedbackToast('切线失败：$e');
    }
  }

  Future<void> _toggleRealRecording() async {
    if (_controller.isLocked) {
      _controller.showFeedbackToast('屏幕已锁定，请先解锁');
      return;
    }
    final epoch = _connectEpoch;
    final c = widget.client;
    final rid = _relaySessionId;
    if (!_useLiveBackend || c == null || rid == null) {
      final simId = 'relay_${_currentItem.platformId}_${_currentItem.roomId}';
      if (c != null) {
        if (_controller.isRecording) {
          await c.stopZeroCopyRecord(simId);
          if (!mounted || epoch != _connectEpoch) return;
          _controller.dispatch(PlayerAction.toggleRecording);
          widget.onRecordingChanged?.call();
          return;
        } else {
          final baseDir = widget.appFilesDir ?? Directory.systemTemp.path;
          final ok = await c.startZeroCopyRecord(
            sessionId: simId,
            outputDir: '$baseDir${Platform.pathSeparator}recordings',
            filePrefix: '${_currentItem.platformId}_${_currentItem.roomId}',
            maxSliceDurationSecs: _controller.recordingSplitMinutes * 60,
          );
          if (!mounted || epoch != _connectEpoch) {
            if (ok) unawaited(c.stopZeroCopyRecord(simId));
            return;
          }
          if (!ok) {
            _controller.showFeedbackToast('当前流尚未就绪，暂无法启动录制');
            return;
          }
          _relaySessionId ??= simId;
          _controller.dispatch(PlayerAction.toggleRecording);
          if (_statsTimer == null || !_statsTimer!.isActive) {
            _startStatsWatchdogTimer(c, epoch);
          }
          widget.onRecordingChanged?.call();
          return;
        }
      }
      _controller.dispatch(PlayerAction.toggleRecording);
      widget.onRecordingChanged?.call();
      return;
    }

    if (_controller.isRecording) {
      await c.stopZeroCopyRecord(rid);
      if (!mounted || epoch != _connectEpoch) return;
      _controller.dispatch(PlayerAction.toggleRecording);
      widget.onRecordingChanged?.call();
      widget.onNotify?.call('已停止零拷贝录制');
    } else {
      final baseDir = widget.appFilesDir ?? Directory.systemTemp.path;
      final outDir = '$baseDir${Platform.pathSeparator}recordings';
      try {
        final ok = await c.startZeroCopyRecord(
          sessionId: rid,
          outputDir: outDir,
          filePrefix: '${_currentItem.platformId}_${_currentItem.roomId}',
          maxSliceDurationSecs: _controller.recordingSplitMinutes * 60,
        );
        if (!mounted || epoch != _connectEpoch) {
          if (ok) unawaited(c.stopZeroCopyRecord(rid));
          return;
        }
        if (ok) {
          _controller.dispatch(PlayerAction.toggleRecording);
          widget.onRecordingChanged?.call();
          widget.onNotify?.call('零拷贝直录已开始');
        } else {
          const msg = '当前流尚未就绪，暂无法启动录制';
          _controller.showFeedbackToast(msg);
          widget.onNotify?.call(msg);
        }
      } on Object catch (e) {
        if (!mounted || epoch != _connectEpoch) return;
        final msg = '启动录制失败：${e is AppErrorDto ? e.detail : e}';
        _controller.showFeedbackToast(msg);
        widget.onNotify?.call(msg);
      }
    }
  }

  void _seedPreviewDanmaku() {
    _pendingDanmaku.addAll(const [
      DanmakuItem(id: 1, sender: '林间风', text: '暗曜棱镜质感上线'),
      DanmakuItem(id: 2, sender: 'K90Pro', text: '60fps 原画直连 · 零拷贝中继稳如磐石'),
    ]);
    if (widget.animateArtwork) {
      _demoDanmakuTimer = Timer.periodic(const Duration(seconds: 2), (timer) {
        if (!mounted || !_controller.danmakuEnabled) return;
        final text = _sampleDanmakuLines[_dmSeq % _sampleDanmakuLines.length];
        _dmSeq++;
        _pendingDanmaku.add(
          DanmakuItem(id: _dmSeq, sender: '观众$_dmSeq', text: text),
        );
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
    final dmPrefs = widget.uiPreferences.danmaku;
    final active = enabled && mode.danmakuArea > 0 && !_holdingCleanPeek;
    final effArea = mode == PlayerSceneMode.cleanStage
        ? (dmPrefs.areaFraction * 0.6).clamp(0.20, 1.0)
        : dmPrefs.areaFraction;
    return DanmakuRenderConfig(
      enabled: active,
      fontSize: dmPrefs.fontSize,
      opacity: dmPrefs.opacity,
      areaFraction: mode.danmakuArea > 0 ? effArea : 0.25,
      scrollDurationSeconds: dmPrefs.scrollDurationSeconds,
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
    if (_controller.isLocked || _fullscreen == enter) return;
    if (_controller.isFullscreen != enter) {
      _controller.dispatch(PlayerAction.toggleFullscreen);
    }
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

  String _proxyRouteLabel() {
    final routing = widget.uiPreferences.proxyRoutingMode;
    final hasProxy =
        widget.uiPreferences.effectiveProxyUrl()?.isNotEmpty ?? false;
    if (routing == 'direct' || !hasProxy) return '直连';
    if (routing == 'global_proxy') return '全局代理';
    return LiveTranslationService.isDomesticSite(_currentItem.platformId)
        ? '国内直连'
        : '海外代理';
  }

  Widget _buildProxyRoutePill({bool darkGlass = true}) {
    final label = _proxyRouteLabel();
    final isProxied = label == '海外代理' || label == '全局代理';
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(
        color: isProxied
            ? const Color(0x3334C759)
            : (darkGlass
                  ? Colors.black.withValues(alpha: 0.56)
                  : Colors.white.withValues(alpha: 0.12)),
        borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
        border: Border.all(
          color: isProxied
              ? const Color(0x8034C759)
              : Colors.white.withValues(alpha: 0.16),
        ),
      ),
      child: Text(
        label,
        style: TextStyle(
          color: isProxied ? const Color(0xFF7CEB9E) : Colors.white70,
          fontSize: 10.5,
          fontWeight: FontWeight.w600,
        ),
      ),
    );
  }

  Widget _buildTranslateTogglePill({bool compact = false}) {
    final tr = widget.uiPreferences.translation;
    return ValueListenableBuilder<TranslationTelemetry>(
      valueListenable: _translator.telemetry,
      builder: (_, tel, __) {
        final label = tr.enabled && tel.lastLatencyMs > 0 && !compact
            ? '译 · ${tel.lastLatencyMs}ms'
            : '译';
        return ExpressivePressable(
          pressedScale: 0.92,
          onTap: () {
            final next = tr.copyWith(enabled: !tr.enabled);
            if (next.enabled) {
              _missingPackHintShown = false;
            }
            widget.onUiPreferencesChanged?.call(
              widget.uiPreferences.copyWith(translation: next),
            );
            _controller.showFeedbackToast(next.enabled ? '已开启实时翻译' : '已关闭实时翻译');
          },
          onLongPress: () {
            final next = tr.copyWith(targetOnTop: !tr.targetOnTop);
            widget.onUiPreferencesChanged?.call(
              widget.uiPreferences.copyWith(translation: next),
            );
            _controller.showFeedbackToast(
              next.targetOnTop ? '双语顺序：译文在上' : '双语顺序：原文在上',
            );
          },
          child: Container(
            height: compact ? 32 : 30,
            padding: const EdgeInsets.symmetric(horizontal: 10),
            alignment: Alignment.center,
            decoration: BoxDecoration(
              color: tr.enabled
                  ? Colors.white
                  : Colors.black.withValues(alpha: compact ? 0.60 : 0.0),
              borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
              border: Border.all(
                color: tr.enabled
                    ? Colors.white
                    : Colors.white.withValues(alpha: 0.14),
              ),
            ),
            child: Text(
              label,
              style: TextStyle(
                color: tr.enabled ? Colors.black : const Color(0xD0FFFFFF),
                fontSize: compact ? 11.5 : 12,
                fontWeight: FontWeight.w700,
                fontFeatures: PrismTheme.tabularFeatures,
              ),
            ),
          ),
        );
      },
    );
  }

  Future<void> _translateEntryAsync({
    required int seq,
    required String text,
    required bool isPriority,
    required TranslationPreferences trPrefs,
    required String platformId,
    required int epoch,
  }) async {
    if (_translatingSeqs.length > 64 || !_translatingSeqs.add(seq)) return;
    try {
      final res = await _translator.translate(
        text,
        prefs: trPrefs,
        platformId: platformId,
        proxyUrl: widget.uiPreferences.effectiveProxyUrl(),
      );
      if (!mounted || epoch != _connectEpoch) return;
      if (res == null) {
        final errMsg = _translator.telemetry.value.lastError ?? '';
        if (!_missingPackHintShown &&
            (errMsg.contains('MODEL_MISSING') || errMsg.contains('语言包'))) {
          _missingPackHintShown = true;
          _controller.showFeedbackToast('未安装离线语言包 · 请前往设置下载或配置云端 BYOK');
        }
        return;
      }
      final curFeed = _liveChatFeedNotifier.value;
      final feedIdx = curFeed.indexWhere((e) => e.seq == seq);
      if (feedIdx >= 0) {
        final nextFeed = [...curFeed];
        final prev = nextFeed[feedIdx];
        nextFeed[feedIdx] = (
          seq: prev.seq,
          user: prev.user,
          text: prev.text,
          translated: res.translated,
          isPriority: prev.isPriority,
        );
        _liveChatFeedNotifier.value = nextFeed;
      }
      if (isPriority) {
        final curPinned = _pinnedSuperChatsNotifier.value;
        final pinIdx = curPinned.indexWhere((e) => e.seq == seq);
        if (pinIdx >= 0) {
          final nextPinned = [...curPinned];
          final prev = nextPinned[pinIdx];
          nextPinned[pinIdx] = (
            seq: prev.seq,
            item: prev.item,
            translated: res.translated,
            expiresAtMs: prev.expiresAtMs,
          );
          _pinnedSuperChatsNotifier.value = nextPinned;
        }
      }
    } finally {
      _translatingSeqs.remove(seq);
    }
  }

  List<DanmakuItem> _drainDanmaku(int maxBatch) {
    final dmPrefs = widget.uiPreferences.danmaku;
    final trPrefs = widget.uiPreferences.translation;
    final nowMs = DateTime.now().millisecondsSinceEpoch;
    final curPinned = _pinnedSuperChatsNotifier.value;
    if (curPinned.isNotEmpty &&
        curPinned.any((entry) => entry.expiresAtMs <= nowMs)) {
      _pinnedSuperChatsNotifier.value = curPinned
          .where((entry) => entry.expiresAtMs > nowMs)
          .toList();
    }

    final dmSid = _danmakuSessionId;
    if (dmSid != null &&
        widget.client != null &&
        (_useLiveBackend || !widget.enablePreviewSeed)) {
      final rawBatch = widget.client!.drainDanmakuFrame(
        dmSid,
        maxBatch: maxBatch,
      );
      final batch = rawBatch.where((b) {
        if (_filterGiftSpam && _isGiftSpamText(b.text)) return false;
        if (dmPrefs.matchesBlockedKeyword(b.text)) return false;
        return true;
      }).toList();
      if (batch.isNotEmpty) {
        final newFeed =
            <
              ({
                int seq,
                String user,
                String text,
                String? translated,
                bool isPriority,
              })
            >[];
        final newPinned =
            <
              ({int seq, DanmakuItem item, String? translated, int expiresAtMs})
            >[];
        final floatingOut = <DanmakuItem>[];

        for (final b in batch) {
          final seq = _chatSeq++;
          final rawText = b.displayText;
          String? syncHit;
          if (trPrefs.enabled) {
            syncHit = _translator.translateSyncIfCached(rawText, trPrefs);
            if (syncHit == null &&
                !LiveTranslationService.shouldSkipTranslation(
                  rawText,
                  trPrefs.targetLang,
                )) {
              unawaited(
                _translateEntryAsync(
                  seq: seq,
                  text: rawText,
                  isPriority: b.isPriority,
                  trPrefs: trPrefs,
                  platformId: _currentItem.platformId,
                  epoch: _connectEpoch,
                ),
              );
            }
          }
          newFeed.add((
            seq: seq,
            user: b.sender.trim().isNotEmpty ? b.sender.trim() : '观众',
            text: rawText,
            translated: syncHit,
            isPriority: b.isPriority,
          ));
          if (dmPrefs.showSuperChatBar && b.isPriority) {
            newPinned.add((
              seq: seq,
              item: b,
              translated: syncHit,
              expiresAtMs: nowMs + 10000,
            ));
          }
          if (syncHit != null && trPrefs.displayMode == 'target_only') {
            floatingOut.add(
              DanmakuItem(
                id: b.id,
                text: syncHit,
                sender: b.sender,
                kind: b.kind,
                repeatCount: b.repeatCount,
                timestampMs: b.timestampMs,
                color: b.color,
                isPriority: b.isPriority,
              ),
            );
          } else {
            floatingOut.add(b);
          }
        }

        final nextFeed = [...newFeed.reversed, ..._liveChatFeedNotifier.value];
        if (nextFeed.length > 50) {
          nextFeed.removeRange(50, nextFeed.length);
        }
        _liveChatFeedNotifier.value = nextFeed;

        if (newPinned.isNotEmpty) {
          final updatedPinned = [
            ...newPinned,
            ..._pinnedSuperChatsNotifier.value.where(
              (e) => e.expiresAtMs > nowMs,
            ),
          ];
          if (updatedPinned.length > 3) {
            updatedPinned.removeRange(3, updatedPinned.length);
          }
          _pinnedSuperChatsNotifier.value = updatedPinned;
        }
        return floatingOut;
      }
      return batch;
    }
    if (_pendingDanmaku.isEmpty) return const [];
    final take = _pendingDanmaku.length < maxBatch
        ? _pendingDanmaku.length
        : maxBatch;
    final batch = _pendingDanmaku
        .sublist(0, take)
        .where((b) => !dmPrefs.matchesBlockedKeyword(b.text))
        .toList();
    _pendingDanmaku.removeRange(0, take);
    return batch;
  }

  @override
  void didUpdateWidget(covariant PlayerScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    final wasDirector =
        _mode == StageLayoutMode.director && !oldWidget.isCollapsed && !_inPip;
    final roomChanged = widget.item.roomKey != _currentItem.roomKey;
    if (widget.initialMode != null &&
        (widget.initialMode != oldWidget.initialMode || roomChanged) &&
        widget.initialMode != _mode) {
      _mode = widget.initialMode!;
    }

    if (roomChanged) {
      if (_mode == StageLayoutMode.director) {
        _ensureCurrentRoomInDirector(widget.item);
      }
      unawaited(
        _switchToRoomInternal(
          widget.item,
          fromVerticalSwipe: false,
          autoRecord: widget.autoStartRecording,
        ),
      );
    } else {
      if (widget.item.isFollowed != _currentItem.isFollowed) {
        _currentItem = _currentItem.copyWith(
          isFollowed: widget.item.isFollowed,
        );
      }
      if (!oldWidget.autoStartRecording &&
          widget.autoStartRecording &&
          !_controller.isRecording) {
        unawaited(_toggleRealRecording());
      }
    }

    final prevScreenOff = oldWidget.audioOnly || oldWidget.isCollapsed;
    final nextScreenOff = widget.audioOnly || widget.isCollapsed;
    if (prevScreenOff != nextScreenOff && _useLiveBackend) {
      if (nextScreenOff) {
        unawaited(PrismPlatformBridge.setKeepScreenOn(false));
        unawaited(PrismPlatformBridge.resetScreenBrightness());
      } else {
        unawaited(PrismPlatformBridge.setKeepScreenOn(true));
      }
    }
    if (oldWidget.audioOnly != widget.audioOnly && _useLiveBackend) {
      final eng = _boundEngine;
      if (widget.audioOnly) {
        if (eng != null) {
          unawaited(eng.setAudioOnly(true));
        }
      } else {
        if (_firstFrameReady) {
          setState(() => _firstFrameReady = false);
        }
        if (eng != null) {
          unawaited(eng.setAudioOnly(false));
        }
      }
    }
    if (oldWidget.uiPreferences.danmaku != widget.uiPreferences.danmaku) {
      _danmakuConfig.value = _configFor(
        _sceneMode,
        enabled: _controller.danmakuEnabled,
      );
    }
    if (!oldWidget.uiPreferences.translation.enabled &&
        widget.uiPreferences.translation.enabled) {
      unawaited(
        _translator.warmUpForPlatform(
          _currentItem.platformId,
          widget.uiPreferences.translation,
        ),
      );
    }
    if (oldWidget.isBackgroundPaused != widget.isBackgroundPaused) {
      final shouldPlay = !widget.isBackgroundPaused;
      if (_controller.isPlaying != shouldPlay) {
        _controller.dispatch(PlayerAction.togglePlayPause);
      }
      if (_liveVideoActive && !_isDirectorActive) {
        unawaited(_videoEngine.setPlaying(shouldPlay));
      }
    }
    _syncMainEngineForDirector(wasDirector: wasDirector);
  }

  @override
  void dispose() {
    _flushHistoryDuration();
    PrismPlatformBridge.inPipMode.removeListener(_onPipChanged);
    _connectEpoch++;
    _demoDanmakuTimer?.cancel();
    _statsTimer?.cancel();
    _frameWatchdog?.cancel();
    _verticalPageController?.dispose();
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
    if (_controller.isRecording && widget.client != null) {
      final rid =
          _relaySessionId ??
          'relay_${_currentItem.platformId}_${_currentItem.roomId}';
      unawaited(widget.client!.stopZeroCopyRecord(rid));
    }
    unawaited(_teardownActiveBackendHandles(preserveActiveRecording: false));
    if (_ownsVideoEngine) unawaited(_videoEngine.dispose());
    if (_ownsMultiView) _multiView.dispose();
    _liveChatFeedNotifier.dispose();
    _pinnedSuperChatsNotifier.dispose();
    if (_ownsTranslator) _translator.dispose();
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

  String _displayActiveLineLabel() {
    final raw = _relayStats?.activeLineId ?? '';
    if (raw.isNotEmpty && raw != 'primary') return raw;
    if (_resolvedLines.isNotEmpty) {
      final line =
          _resolvedLines[_selectedLine.clamp(0, _resolvedLines.length - 1)];
      if (line.lineId.isNotEmpty) return line.lineId;
    }
    return raw.isEmpty ? '默认线路' : raw;
  }

  void _ensureCurrentRoomInDirector([LiveCardItem? target]) {
    final targetItem = target ?? _currentItem;
    final slots = _multiView.slots;
    final idx = slots.indexWhere((s) => s.roomKey == targetItem.roomKey);
    if (idx == 0) return;
    if (idx > 0) {
      _multiView.promoteToPrimary(idx);
      return;
    }
    if (_multiView.canAddMore) {
      _multiView.addSlot(targetItem);
      final addedIdx = _multiView.slots.indexWhere(
        (s) => s.roomKey == targetItem.roomKey,
      );
      if (addedIdx > 0) _multiView.promoteToPrimary(addedIdx);
    } else {
      _multiView.replaceSlot(0, targetItem);
      _multiView.selectAudioFocus(0);
    }
  }

  void _openLineAndRecordSheet() {
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setSheet) {
          final lineLabels = _resolvedLines.isNotEmpty
              ? [
                  for (final l in _resolvedLines)
                    (
                      l.lineId,
                      [
                        l.format.toUpperCase(),
                        if (l.codec != null && l.codec!.isNotEmpty)
                          l.codec!.toUpperCase(),
                      ].join(' · '),
                    ),
                ]
              : (widget.enablePreviewSeed
                    ? _fallbackCdnLines
                    : const <(String, String)>[]);

          return SafeArea(
            child: Padding(
              padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
              child: PrismOpticalSurface(
                color: const Color(0xFF14141A),
                radius: PrismTheme.sheetRadius,
                elevatedShadow: true,
                padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
                child: SingleChildScrollView(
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
                        '画质、线路与零拷贝直录',
                        style: TextStyle(
                          color: Colors.white,
                          fontSize: 17,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                      if (_relayStats != null) ...[
                        const SizedBox(height: 4),
                        Text(
                          '已传输 ${_formatBytes(_relayStats!.bytesTransferred)} · 当前线路 ${_displayActiveLineLabel()} · 切线 ${_relayStats!.failoverCount} 次',
                          style: const TextStyle(
                            color: Color(0xA8FFFFFF),
                            fontSize: 12,
                            fontFeatures: PrismTheme.tabularFeatures,
                          ),
                        ),
                      ],
                      if (_resolvedQualities.isNotEmpty) ...[
                        const SizedBox(height: 14),
                        const Text(
                          '画质档位',
                          style: TextStyle(
                            color: Color(0xB8FFFFFF),
                            fontSize: 12,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                        const SizedBox(height: 8),
                        Wrap(
                          spacing: 8,
                          runSpacing: 8,
                          children: [
                            for (final q in _resolvedQualities)
                              ExpressivePressable(
                                pressedScale: 0.94,
                                onTap: () async {
                                  await _switchQuality(q.id);
                                  if (ctx.mounted) setSheet(() {});
                                },
                                child: Container(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 13,
                                    vertical: 7,
                                  ),
                                  decoration: BoxDecoration(
                                    color: _appliedQualityId == q.id
                                        ? Colors.white
                                        : Colors.white.withValues(alpha: 0.08),
                                    borderRadius: BorderRadius.circular(
                                      PrismTheme.pillRadius,
                                    ),
                                  ),
                                  child: Text(
                                    q.label,
                                    style: TextStyle(
                                      color: _appliedQualityId == q.id
                                          ? Colors.black
                                          : Colors.white,
                                      fontSize: 12,
                                      fontWeight: FontWeight.w700,
                                    ),
                                  ),
                                ),
                              ),
                          ],
                        ),
                      ],
                      const SizedBox(height: 14),
                      const Text(
                        'CDN 线路选择',
                        style: TextStyle(
                          color: Color(0xB8FFFFFF),
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 8),
                      if (lineLabels.isEmpty)
                        Container(
                          width: double.infinity,
                          margin: const EdgeInsets.only(bottom: 8),
                          padding: const EdgeInsets.symmetric(
                            horizontal: 14,
                            vertical: 11,
                          ),
                          decoration: BoxDecoration(
                            color: Colors.white.withValues(alpha: 0.06),
                            borderRadius: BorderRadius.circular(16),
                          ),
                          child: const Text(
                            '当前暂无可用 CDN 线路',
                            style: TextStyle(
                              color: Color(0xA8FFFFFF),
                              fontSize: 12.5,
                            ),
                          ),
                        )
                      else
                        for (var i = 0; i < lineLabels.length; i++)
                          ExpressivePressable(
                            pressedScale: 0.98,
                            onTap: () async {
                              await _switchCdnLine(i);
                              if (ctx.mounted) setSheet(() {});
                            },
                            child: Container(
                              margin: const EdgeInsets.only(bottom: 8),
                              padding: const EdgeInsets.symmetric(
                                horizontal: 14,
                                vertical: 11,
                              ),
                              decoration: BoxDecoration(
                                color: _selectedLine == i
                                    ? Colors.white
                                    : Colors.white.withValues(alpha: 0.06),
                                borderRadius: BorderRadius.circular(16),
                              ),
                              child: Row(
                                mainAxisAlignment:
                                    MainAxisAlignment.spaceBetween,
                                children: [
                                  Expanded(
                                    child: Text(
                                      lineLabels[i].$1,
                                      maxLines: 1,
                                      overflow: TextOverflow.ellipsis,
                                      style: TextStyle(
                                        color: _selectedLine == i
                                            ? Colors.black
                                            : Colors.white,
                                        fontSize: 13,
                                        fontWeight: FontWeight.w700,
                                      ),
                                    ),
                                  ),
                                  const SizedBox(width: 8),
                                  Text(
                                    lineLabels[i].$2,
                                    style: TextStyle(
                                      color: _selectedLine == i
                                          ? Colors.black87
                                          : const Color(0xA8FFFFFF),
                                      fontSize: 12,
                                      fontFeatures: PrismTheme.tabularFeatures,
                                    ),
                                  ),
                                  if (_selectedLine == i) ...[
                                    const SizedBox(width: 6),
                                    const Icon(
                                      Icons.check_rounded,
                                      size: 16,
                                      color: Colors.black,
                                    ),
                                  ],
                                ],
                              ),
                            ),
                          ),
                      const SizedBox(height: 8),
                      const Text(
                        '直播缓冲策略',
                        style: TextStyle(
                          color: Color(0xB8FFFFFF),
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 8),
                      Row(
                        children: [
                          for (final entry in const [
                            (LiveBufferProfile.ultraLow, '极速 3s'),
                            (LiveBufferProfile.balanced, '均衡 8s'),
                            (LiveBufferProfile.antiStall, '稳流 20s'),
                          ]) ...[
                            Expanded(
                              child: ExpressivePressable(
                                pressedScale: 0.95,
                                onTap: () async {
                                  await _switchBufferProfile(entry.$1);
                                  if (ctx.mounted) setSheet(() {});
                                },
                                child: Container(
                                  height: 34,
                                  alignment: Alignment.center,
                                  decoration: BoxDecoration(
                                    color: _bufferProfile == entry.$1
                                        ? Colors.white
                                        : Colors.white.withValues(alpha: 0.08),
                                    borderRadius: BorderRadius.circular(
                                      PrismTheme.pillRadius,
                                    ),
                                  ),
                                  child: Text(
                                    entry.$2,
                                    style: TextStyle(
                                      color: _bufferProfile == entry.$1
                                          ? Colors.black
                                          : Colors.white,
                                      fontSize: 12,
                                      fontWeight: FontWeight.w700,
                                    ),
                                  ),
                                ),
                              ),
                            ),
                            if (entry.$1 != LiveBufferProfile.antiStall)
                              const SizedBox(width: 8),
                          ],
                        ],
                      ),
                      const SizedBox(height: 12),
                      const Text(
                        '自动录制分片',
                        style: TextStyle(
                          color: Color(0xB8FFFFFF),
                          fontSize: 12,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 8),
                      Row(
                        children: [
                          for (final split in const [
                            (0, '连续单文件'),
                            (30, '30 分钟分片'),
                            (60, '60 分钟分片'),
                          ]) ...[
                            Expanded(
                              child: ExpressivePressable(
                                pressedScale: 0.95,
                                onTap: () {
                                  _controller.configureRecording(
                                    splitMinutes: split.$1,
                                  );
                                  setSheet(() {});
                                },
                                child: Container(
                                  height: 32,
                                  alignment: Alignment.center,
                                  decoration: BoxDecoration(
                                    color:
                                        _controller.recordingSplitMinutes ==
                                            split.$1
                                        ? Colors.white.withValues(alpha: 0.22)
                                        : Colors.white.withValues(alpha: 0.07),
                                    borderRadius: BorderRadius.circular(
                                      PrismTheme.pillRadius,
                                    ),
                                  ),
                                  child: Text(
                                    split.$2,
                                    style: const TextStyle(
                                      color: Colors.white,
                                      fontSize: 11.5,
                                      fontWeight: FontWeight.w600,
                                    ),
                                  ),
                                ),
                              ),
                            ),
                            if (split.$1 != 60) const SizedBox(width: 8),
                          ],
                        ],
                      ),
                      const SizedBox(height: 14),
                      ListenableBuilder(
                        listenable: _controller,
                        builder: (_, __) => ExpressivePressable(
                          onTap: () async {
                            await _toggleRealRecording();
                            if (ctx.mounted) setSheet(() {});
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
          );
        },
      ),
    );
  }

  void _stepQueueChannel(int delta) {
    if (_controller.isLocked) {
      _controller.showFeedbackToast('屏幕已锁定');
      return;
    }
    final pool = _verticalPool;
    if (pool.length <= 1) {
      _controller.showFeedbackToast('当前播放队列仅 1 个频道');
      return;
    }
    final curIdx = _indexInVerticalPool(_currentItem);
    final nextIdx = (curIdx + delta) % pool.length;
    final resolvedIdx = nextIdx < 0 ? nextIdx + pool.length : nextIdx;
    final nextRoom = pool[resolvedIdx];
    widget.onActiveRoomChanged?.call(nextRoom);
    unawaited(_switchToRoomInternal(nextRoom, fromVerticalSwipe: false));
    _controller.showFeedbackToast('已切台：${nextRoom.title}');
  }

  Future<void> _openDanmakuSettingsSheet() async {
    _controller.dispatch(PlayerAction.openSheet);
    void commitDm(DanmakuPreferences next) {
      widget.onUiPreferencesChanged?.call(
        widget.uiPreferences.copyWith(danmaku: next),
      );
      _danmakuConfig.value = _configFor(
        _sceneMode,
        enabled: _controller.danmakuEnabled,
      );
    }

    try {
      await showModalBottomSheet<void>(
        context: context,
        isScrollControlled: true,
        backgroundColor: Colors.transparent,
        builder: (_) => _DanmakuTuningSheet(
          initialDanmaku: widget.uiPreferences.danmaku,
          onChanged: commitDm,
        ),
      );
    } finally {
      if (mounted) {
        _controller.dispatch(PlayerAction.closeSheet);
      }
    }
  }

  Widget _buildPinnedSuperChatBar() {
    final tr = widget.uiPreferences.translation;
    return ValueListenableBuilder<
      List<({int seq, DanmakuItem item, String? translated, int expiresAtMs})>
    >(
      valueListenable: _pinnedSuperChatsNotifier,
      builder: (_, pinned, __) {
        if (pinned.isEmpty || _holdingCleanPeek) {
          return const SizedBox.shrink();
        }
        return Positioned(
          left: 12,
          top: 40,
          right: 68,
          child: IgnorePointer(
            child: Wrap(
              spacing: 6,
              runSpacing: 6,
              children: [
                for (final entry in pinned)
                  Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 10,
                      vertical: 5,
                    ),
                    decoration: BoxDecoration(
                      color: const Color(0xD97C2D12),
                      borderRadius: BorderRadius.circular(12),
                      border: Border.all(
                        color: const Color(0xFFFFB74D).withValues(alpha: 0.65),
                      ),
                    ),
                    child: Builder(
                      builder: (_) {
                        final sender = entry.item.sender.isEmpty
                            ? '醒目留言'
                            : entry.item.sender;
                        final orig = entry.item.displayText;
                        final tx = entry.translated;
                        if (tx == null || tx.isEmpty) {
                          return Text(
                            '★ $sender: $orig',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(
                              color: Colors.white,
                              fontSize: 11.5,
                              fontWeight: FontWeight.w700,
                            ),
                          );
                        }
                        if (tr.displayMode == 'target_only') {
                          return Text(
                            '★ $sender: $tx',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(
                              color: Colors.white,
                              fontSize: 11.5,
                              fontWeight: FontWeight.w700,
                            ),
                          );
                        }
                        final topLine = tr.targetOnTop
                            ? '★ $sender: $tx'
                            : '★ $sender: $orig';
                        final bottomLine = tr.targetOnTop ? orig : tx;
                        return Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            Text(
                              topLine,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: const TextStyle(
                                color: Colors.white,
                                fontSize: 11.5,
                                fontWeight: FontWeight.w700,
                              ),
                            ),
                            Text(
                              bottomLine,
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(
                                color: Colors.white.withValues(alpha: 0.78),
                                fontSize: 10,
                              ),
                            ),
                          ],
                        );
                      },
                    ),
                  ),
              ],
            ),
          ),
        );
      },
    );
  }

  Widget _buildGestureFeedbackPill(GestureFeedbackState fb) {
    final icon = switch (fb.kind) {
      GestureFeedbackKind.brightness => Icons.wb_sunny_rounded,
      GestureFeedbackKind.volume =>
        (fb.value ?? 1.0) <= 0.01
            ? Icons.volume_off_rounded
            : Icons.volume_up_rounded,
      GestureFeedbackKind.statusToast => Icons.tune_rounded,
    };
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 7),
      decoration: BoxDecoration(
        color: const Color(0xD9121218),
        borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
        border: Border.all(color: Colors.white.withValues(alpha: 0.16)),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          Icon(icon, size: 15, color: Colors.white),
          const SizedBox(width: 7),
          Text(
            fb.label,
            style: const TextStyle(
              color: Colors.white,
              fontSize: 12,
              fontWeight: FontWeight.w600,
              fontFeatures: PrismTheme.tabularFeatures,
            ),
          ),
          if (fb.value != null) ...[
            const SizedBox(width: 8),
            SizedBox(
              width: 56,
              child: ClipRRect(
                borderRadius: BorderRadius.circular(99),
                child: LinearProgressIndicator(
                  minHeight: 3.5,
                  value: fb.value!.clamp(0.0, 1.0),
                  backgroundColor: Colors.white24,
                  valueColor: const AlwaysStoppedAnimation<Color>(Colors.white),
                ),
              ),
            ),
          ],
        ],
      ),
    );
  }

  Widget _buildStageGestureLayer(BuildContext context) {
    return MouseRegion(
      onHover: (_) => _controller.dispatch(PlayerAction.pointerHover),
      child: GestureDetector(
        behavior: HitTestBehavior.translucent,
        onDoubleTap: () {
          if (_controller.isLocked) {
            _controller.showFeedbackToast('屏幕已锁定');
            return;
          }
          _controller.dispatch(PlayerAction.doubleTapCanvas);
          unawaited(_videoEngine.setPlaying(_controller.isPlaying));
        },
        onLongPressStart: (_) {
          if (_controller.isLocked) return;
          HapticFeedback.lightImpact();
          setState(() => _holdingCleanPeek = true);
          _danmakuConfig.value = _configFor(
            _sceneMode,
            enabled: _controller.danmakuEnabled,
          );
          _controller.showFeedbackToast('长按沉浸净屏中 · 松手恢复');
        },
        onLongPressEnd: (_) {
          if (!_holdingCleanPeek) return;
          setState(() => _holdingCleanPeek = false);
          _danmakuConfig.value = _configFor(
            _sceneMode,
            enabled: _controller.danmakuEnabled,
          );
        },
        onVerticalDragUpdate: (details) {
          if (_controller.isLocked) return;
          final half = MediaQuery.sizeOf(context).width / 2;
          final delta = -details.delta.dy / 220;
          if (details.localPosition.dx < half) {
            _controller.dispatch(PlayerAction.adjustBrightness, delta: delta);
            unawaited(
              PrismPlatformBridge.setScreenBrightness(_controller.brightness),
            );
          } else {
            _controller.dispatch(PlayerAction.adjustVolume, delta: delta);
            unawaited(_videoEngine.setVolume(_controller.volume));
          }
        },
        onTap: () => _controller.dispatch(PlayerAction.tapCanvas),
      ),
    );
  }

  Widget _wrapStageKeyboardShortcuts(Widget child) {
    if (widget.isCollapsed) return child;
    return CallbackShortcuts(
      bindings: <ShortcutActivator, VoidCallback>{
        const SingleActivator(LogicalKeyboardKey.space): () {
          if (_controller.isLocked) {
            _controller.showFeedbackToast('屏幕已锁定');
            return;
          }
          _controller.dispatch(PlayerAction.togglePlayPause);
          unawaited(_videoEngine.setPlaying(_controller.isPlaying));
        },
        const SingleActivator(LogicalKeyboardKey.keyM): () {
          if (_controller.isLocked) return;
          _controller.dispatch(PlayerAction.toggleMute);
          unawaited(_videoEngine.setMuted(_controller.isMuted));
        },
        const SingleActivator(LogicalKeyboardKey.keyF): () {
          if (_controller.isLocked) return;
          unawaited(_setFullscreen(!_fullscreen));
        },
        const SingleActivator(LogicalKeyboardKey.keyD): () {
          if (_controller.isLocked) return;
          _controller.dispatch(PlayerAction.toggleDanmaku);
          _danmakuConfig.value = _configFor(
            _sceneMode,
            enabled: _controller.danmakuEnabled,
          );
        },
        const SingleActivator(LogicalKeyboardKey.keyR): () {
          if (_controller.isLocked) {
            _controller.showFeedbackToast('屏幕已锁定');
            return;
          }
          unawaited(_toggleRealRecording());
        },
        const SingleActivator(LogicalKeyboardKey.arrowUp): () =>
            _stepQueueChannel(-1),
        const SingleActivator(LogicalKeyboardKey.arrowDown): () =>
            _stepQueueChannel(1),
        const SingleActivator(LogicalKeyboardKey.escape): () {
          if (_controller.isLocked) {
            _controller.showFeedbackToast('请先轻点右侧锁图标解锁');
            return;
          }
          if (_fullscreen) {
            unawaited(_setFullscreen(false));
          } else {
            _collapse();
          }
        },
      },
      child: Focus(autofocus: !widget.isCollapsed, child: child),
    );
  }

  @override
  Widget build(BuildContext context) {
    final topPad = MediaQuery.paddingOf(context).top;
    final item = _currentItem;

    if (_inPip) {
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
      final lineFormat = _resolvedLines.isNotEmpty
          ? _resolvedLines[_selectedLine.clamp(0, _resolvedLines.length - 1)]
                .format
                .toUpperCase()
          : item.specBadge;
      final statsBadge = _relayStats != null
          ? '$lineFormat · ${_formatBytes(_relayStats!.bytesTransferred)}'
          : lineFormat;
      return _wrapStageKeyboardShortcuts(
        PopScope(
          canPop: false,
          onPopInvokedWithResult: (didPop, _) {
            if (!didPop) {
              if (_controller.isLocked) {
                _controller.showFeedbackToast('请先轻点右侧锁图标解锁');
              } else {
                unawaited(_setFullscreen(false));
              }
            }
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
                _buildPinnedSuperChatBar(),
                _buildStageGestureLayer(context),
                ListenableBuilder(
                  listenable: _controller,
                  builder: (_, __) {
                    final hudVisible =
                        !_holdingCleanPeek &&
                        (_controller.overlayState ==
                                PlayerOverlayState.visible ||
                            _controller.overlayState ==
                                PlayerOverlayState.sheetOpen);
                    return Stack(
                      children: [
                        if (hudVisible)
                          Positioned(
                            top: 12,
                            left: 16,
                            right: 68,
                            child: SafeArea(
                              child: Row(
                                children: [
                                  ExpressivePressable(
                                    pressedScale: 0.92,
                                    onTap: () =>
                                        unawaited(_setFullscreen(false)),
                                    child: Container(
                                      width: 38,
                                      height: 38,
                                      alignment: Alignment.center,
                                      decoration: BoxDecoration(
                                        color: Colors.black.withValues(
                                          alpha: 0.60,
                                        ),
                                        shape: BoxShape.circle,
                                        border: Border.all(
                                          color: Colors.white.withValues(
                                            alpha: 0.16,
                                          ),
                                        ),
                                      ),
                                      child: const Icon(
                                        Icons.fullscreen_exit_rounded,
                                        size: 20,
                                        color: Colors.white,
                                      ),
                                    ),
                                  ),
                                  const SizedBox(width: 10),
                                  Expanded(
                                    child: Column(
                                      crossAxisAlignment:
                                          CrossAxisAlignment.start,
                                      mainAxisSize: MainAxisSize.min,
                                      children: [
                                        Text(
                                          item.title,
                                          maxLines: 1,
                                          overflow: TextOverflow.ellipsis,
                                          style: const TextStyle(
                                            color: Colors.white,
                                            fontSize: 14,
                                            fontWeight: FontWeight.w700,
                                          ),
                                        ),
                                        Text(
                                          '${item.creatorName} · ${item.displayPlatform} · $statsBadge',
                                          maxLines: 1,
                                          overflow: TextOverflow.ellipsis,
                                          style: const TextStyle(
                                            color: Colors.white70,
                                            fontSize: 11.5,
                                            fontFeatures:
                                                PrismTheme.tabularFeatures,
                                          ),
                                        ),
                                      ],
                                    ),
                                  ),
                                  const SizedBox(width: 8),
                                  _buildProxyRoutePill(),
                                  const SizedBox(width: 6),
                                  _buildTranslateTogglePill(compact: true),
                                  const SizedBox(width: 6),
                                  ExpressivePressable(
                                    pressedScale: 0.93,
                                    onTap: () =>
                                        unawaited(_openDanmakuSettingsSheet()),
                                    child: Container(
                                      height: 32,
                                      padding: const EdgeInsets.symmetric(
                                        horizontal: 11,
                                      ),
                                      alignment: Alignment.center,
                                      decoration: BoxDecoration(
                                        color: Colors.black.withValues(
                                          alpha: 0.60,
                                        ),
                                        borderRadius: BorderRadius.circular(
                                          PrismTheme.pillRadius,
                                        ),
                                      ),
                                      child: const Text(
                                        '弹幕调优',
                                        style: TextStyle(
                                          color: Colors.white,
                                          fontSize: 11.5,
                                          fontWeight: FontWeight.w600,
                                        ),
                                      ),
                                    ),
                                  ),
                                  const SizedBox(width: 6),
                                  ExpressivePressable(
                                    pressedScale: 0.93,
                                    onTap: _openLineAndRecordSheet,
                                    child: Container(
                                      height: 32,
                                      padding: const EdgeInsets.symmetric(
                                        horizontal: 11,
                                      ),
                                      alignment: Alignment.center,
                                      decoration: BoxDecoration(
                                        color: Colors.black.withValues(
                                          alpha: 0.60,
                                        ),
                                        borderRadius: BorderRadius.circular(
                                          PrismTheme.pillRadius,
                                        ),
                                      ),
                                      child: const Text(
                                        '画质/线路',
                                        style: TextStyle(
                                          color: Colors.white,
                                          fontSize: 11.5,
                                          fontWeight: FontWeight.w600,
                                        ),
                                      ),
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          ),
                        if (!_holdingCleanPeek &&
                            _controller.overlayState !=
                                PlayerOverlayState.hidden)
                          Positioned(
                            right: 16,
                            top: 12,
                            child: SafeArea(
                              child: ExpressivePressable(
                                pressedScale: 0.92,
                                onTap: () => _controller.dispatch(
                                  PlayerAction.toggleLock,
                                ),
                                child: Container(
                                  width: 38,
                                  height: 38,
                                  alignment: Alignment.center,
                                  decoration: BoxDecoration(
                                    color: _controller.isLocked
                                        ? Colors.white
                                        : Colors.black.withValues(alpha: 0.60),
                                    shape: BoxShape.circle,
                                  ),
                                  child: Icon(
                                    _controller.isLocked
                                        ? Icons.lock_rounded
                                        : Icons.lock_open_rounded,
                                    size: 18,
                                    color: _controller.isLocked
                                        ? Colors.black
                                        : Colors.white,
                                  ),
                                ),
                              ),
                            ),
                          ),
                        if (hudVisible)
                          Positioned(
                            left: 16,
                            right: 16,
                            bottom: 14,
                            child: SafeArea(
                              top: false,
                              child: Row(
                                mainAxisAlignment:
                                    MainAxisAlignment.spaceBetween,
                                children: [
                                  Row(
                                    mainAxisSize: MainAxisSize.min,
                                    children: [
                                      ExpressivePressable(
                                        pressedScale: 0.92,
                                        onTap: () {
                                          _controller.dispatch(
                                            PlayerAction.togglePlayPause,
                                          );
                                          unawaited(
                                            _videoEngine.setPlaying(
                                              _controller.isPlaying,
                                            ),
                                          );
                                        },
                                        child: Container(
                                          width: 36,
                                          height: 36,
                                          alignment: Alignment.center,
                                          decoration: BoxDecoration(
                                            color: Colors.black.withValues(
                                              alpha: 0.62,
                                            ),
                                            shape: BoxShape.circle,
                                          ),
                                          child: Icon(
                                            _controller.isPlaying
                                                ? Icons.pause_rounded
                                                : Icons.play_arrow_rounded,
                                            color: Colors.white,
                                            size: 19,
                                          ),
                                        ),
                                      ),
                                      const SizedBox(width: 8),
                                      ExpressivePressable(
                                        pressedScale: 0.92,
                                        onTap: () {
                                          _controller.dispatch(
                                            PlayerAction.toggleMute,
                                          );
                                          unawaited(
                                            _videoEngine.setMuted(
                                              _controller.isMuted,
                                            ),
                                          );
                                        },
                                        child: Container(
                                          width: 36,
                                          height: 36,
                                          alignment: Alignment.center,
                                          decoration: BoxDecoration(
                                            color: Colors.black.withValues(
                                              alpha: 0.62,
                                            ),
                                            shape: BoxShape.circle,
                                          ),
                                          child: Icon(
                                            _controller.isMuted
                                                ? Icons.volume_off_rounded
                                                : Icons.volume_up_rounded,
                                            color: Colors.white,
                                            size: 18,
                                          ),
                                        ),
                                      ),
                                      if (_verticalPool.length > 1) ...[
                                        const SizedBox(width: 8),
                                        ExpressivePressable(
                                          pressedScale: 0.92,
                                          onTap: () => _stepQueueChannel(-1),
                                          child: Container(
                                            height: 32,
                                            padding: const EdgeInsets.symmetric(
                                              horizontal: 10,
                                            ),
                                            alignment: Alignment.center,
                                            decoration: BoxDecoration(
                                              color: Colors.black.withValues(
                                                alpha: 0.62,
                                              ),
                                              borderRadius:
                                                  BorderRadius.circular(
                                                    PrismTheme.pillRadius,
                                                  ),
                                            ),
                                            child: const Text(
                                              '上一台',
                                              style: TextStyle(
                                                color: Colors.white,
                                                fontSize: 11.5,
                                                fontWeight: FontWeight.w600,
                                              ),
                                            ),
                                          ),
                                        ),
                                        const SizedBox(width: 6),
                                        ExpressivePressable(
                                          pressedScale: 0.92,
                                          onTap: () => _stepQueueChannel(1),
                                          child: Container(
                                            height: 32,
                                            padding: const EdgeInsets.symmetric(
                                              horizontal: 10,
                                            ),
                                            alignment: Alignment.center,
                                            decoration: BoxDecoration(
                                              color: Colors.black.withValues(
                                                alpha: 0.62,
                                              ),
                                              borderRadius:
                                                  BorderRadius.circular(
                                                    PrismTheme.pillRadius,
                                                  ),
                                            ),
                                            child: const Text(
                                              '下一台',
                                              style: TextStyle(
                                                color: Colors.white,
                                                fontSize: 11.5,
                                                fontWeight: FontWeight.w600,
                                              ),
                                            ),
                                          ),
                                        ),
                                      ],
                                    ],
                                  ),
                                  Row(
                                    mainAxisSize: MainAxisSize.min,
                                    children: [
                                      for (final entry in const [
                                        (PlayerSceneMode.pureImmersion, '纯享'),
                                        (PlayerSceneMode.cleanStage, '洁净'),
                                        (PlayerSceneMode.esportsDanmaku, '弹幕'),
                                      ]) ...[
                                        ExpressivePressable(
                                          pressedScale: 0.94,
                                          onTap: () {
                                            final sc = entry.$1;
                                            setState(() => _sceneMode = sc);
                                            final enableDm = sc.danmakuArea > 0;
                                            _controller.syncDanmakuEnabled(
                                              enableDm,
                                            );
                                            _danmakuConfig.value = _configFor(
                                              sc,
                                              enabled: enableDm,
                                            );
                                          },
                                          child: Container(
                                            height: 30,
                                            padding: const EdgeInsets.symmetric(
                                              horizontal: 10,
                                            ),
                                            alignment: Alignment.center,
                                            decoration: BoxDecoration(
                                              color: _sceneMode == entry.$1
                                                  ? Colors.white
                                                  : Colors.black.withValues(
                                                      alpha: 0.60,
                                                    ),
                                              borderRadius:
                                                  BorderRadius.circular(
                                                    PrismTheme.pillRadius,
                                                  ),
                                            ),
                                            child: Text(
                                              entry.$2,
                                              style: TextStyle(
                                                color: _sceneMode == entry.$1
                                                    ? Colors.black
                                                    : Colors.white,
                                                fontSize: 11.5,
                                                fontWeight: FontWeight.w700,
                                              ),
                                            ),
                                          ),
                                        ),
                                        const SizedBox(width: 6),
                                      ],
                                      ExpressivePressable(
                                        onTap: _toggleRealRecording,
                                        child: Container(
                                          height: 32,
                                          padding: const EdgeInsets.symmetric(
                                            horizontal: 11,
                                          ),
                                          alignment: Alignment.center,
                                          decoration: BoxDecoration(
                                            color: _controller.isRecording
                                                ? const Color(0xFFFF2D55)
                                                : Colors.black.withValues(
                                                    alpha: 0.62,
                                                  ),
                                            borderRadius: BorderRadius.circular(
                                              PrismTheme.pillRadius,
                                            ),
                                          ),
                                          child: Text(
                                            _controller.isRecording
                                                ? '● ${_controller.formattedRecordingElapsed}'
                                                : '直录',
                                            style: const TextStyle(
                                              color: Colors.white,
                                              fontSize: 11.5,
                                              fontWeight: FontWeight.w700,
                                              fontFeatures:
                                                  PrismTheme.tabularFeatures,
                                            ),
                                          ),
                                        ),
                                      ),
                                    ],
                                  ),
                                ],
                              ),
                            ),
                          ),
                      ],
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
                      child: Center(child: _buildGestureFeedbackPill(fb)),
                    );
                  },
                ),
              ],
            ),
          ),
        ),
      );
    }

    return _wrapStageKeyboardShortcuts(
      ListenableBuilder(
        listenable: _controller,
        builder: (context, child) => PopScope(
          canPop:
              widget.isCollapsed ||
              (widget.onCollapseToMiniPlayer == null && !_controller.isLocked),
          onPopInvokedWithResult: (didPop, _) {
            if (didPop || widget.isCollapsed) return;
            if (_controller.isLocked) {
              _controller.showFeedbackToast('请先轻点锁图标解锁');
            } else {
              _collapse();
            }
          },
          child: child!,
        ),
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
                                final wasDirector = _isDirectorActive;
                                if (m == StageLayoutMode.director) {
                                  _ensureCurrentRoomInDirector();
                                }
                                setState(() {
                                  _mode = m;
                                  if (m == StageLayoutMode.vertical) {
                                    _verticalPageController?.dispose();
                                    _verticalPageController = PageController(
                                      initialPage: _indexInVerticalPool(
                                        _currentItem,
                                      ),
                                    );
                                  }
                                });
                                _syncMainEngineForDirector(
                                  wasDirector: wasDirector,
                                );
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
                    client: widget.client,
                    includePrivate: widget.includePrivate,
                    isTvMode: widget.isTvMode,
                    isSuspended: widget.isCollapsed || _inPip,
                    availableRooms: widget.queue,
                    uiPreferences: widget.uiPreferences,
                    onUiPreferencesChanged: widget.onUiPreferencesChanged,
                    animateArtwork: widget.animateArtwork,
                    onPromoteNotify: widget.onNotify,
                  ),
                },
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _buildVideoSurfaceLayer(
    LiveCardItem item,
    String lineFormat, {
    Color videoFill = Colors.black,
  }) {
    final cover = item.resolvedCoverUrl;
    final eng = _videoEngine;
    return Stack(
      fit: StackFit.expand,
      children: [
        if (_liveVideoActive)
          eng is MediaKitVideoEngine
              ? eng.buildVideoView(
                  context,
                  item: item,
                  activeLineLabel: lineFormat,
                  fill: videoFill,
                )
              : eng.buildVideoView(
                  context,
                  item: item,
                  activeLineLabel: lineFormat,
                ),
        // Keep cover/artwork visible above the mounted Video SurfaceProducer until
        // BOTH decoded video dimensions AND a valid texture surface are ready.
        IgnorePointer(
          ignoring:
              _liveVideoActive && _firstFrameReady && !_effectiveAudioOnly,
          child: AnimatedOpacity(
            opacity:
                (_liveVideoActive && _firstFrameReady && !_effectiveAudioOnly)
                ? 0.0
                : 1.0,
            duration: const Duration(milliseconds: 220),
            curve: Curves.easeOutCubic,
            child: (cover != null && item.contentRating != ContentRating.nsfw)
                ? Image.network(
                    cover,
                    headers: coverHeadersFor(item.platformId, cover),
                    gaplessPlayback: true,
                    fit: BoxFit.cover,
                    errorBuilder: (_, __, ___) => CinemaStageArtwork(
                      scene: item.resolvedScene,
                      animate: widget.animateArtwork,
                    ),
                  )
                : CinemaStageArtwork(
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
    final item = _currentItem;
    final accent = Color(item.accentColorValue);
    final lineFormat = _resolvedLines.isNotEmpty
        ? _resolvedLines[_selectedLine.clamp(0, _resolvedLines.length - 1)]
              .format
              .toUpperCase()
        : item.specBadge;
    final activeQualityLabel = _resolvedQualities
        .where((q) => q.id == _appliedQualityId)
        .map((q) => q.label)
        .firstOrNull;
    final statsBadge = [
      if (activeQualityLabel != null && activeQualityLabel.isNotEmpty)
        activeQualityLabel,
      lineFormat,
      if (_relayStats != null) _formatBytes(_relayStats!.bytesTransferred),
    ].join(' · ');

    final screenWidth = MediaQuery.sizeOf(context).width;
    final maxStageHeight = (MediaQuery.sizeOf(context).height * 0.54).clamp(
      180.0,
      720.0,
    );
    final naturalStageHeight = screenWidth / (16 / 9);
    final stageStack = Stack(
      fit: StackFit.expand,
      children: [
        _buildVideoSurfaceLayer(item, lineFormat),
        _buildStatusOverlay(),
        DanmakuCanvasOverlay(
          configListenable: _danmakuConfig,
          drainFrameBatch: _drainDanmaku,
        ),
        _buildPinnedSuperChatBar(),
        _buildStageGestureLayer(context),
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
              child: Center(child: _buildGestureFeedbackPill(fb)),
            );
          },
        ),
        // Bottom telemetry & HUD controls (auto-hides on single-tap; lock button stays accessible when locked)
        Positioned(
          left: 14,
          right: 14,
          bottom: 12,
          child: ListenableBuilder(
            listenable: _controller,
            builder: (_, __) {
              final hudShown =
                  _controller.overlayState == PlayerOverlayState.visible ||
                  _controller.overlayState == PlayerOverlayState.sheetOpen;
              final locked = _controller.isLocked;
              return Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  IgnorePointer(
                    ignoring: !hudShown || locked,
                    child: AnimatedOpacity(
                      opacity: hudShown && !locked ? 1.0 : 0.0,
                      duration: const Duration(milliseconds: 180),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          ExpressivePressable(
                            pressedScale: 0.90,
                            onTap: () {
                              _controller.dispatch(
                                PlayerAction.togglePlayPause,
                              );
                              unawaited(
                                _videoEngine.setPlaying(_controller.isPlaying),
                              );
                            },
                            child: Semantics(
                              button: true,
                              label: _controller.isPlaying ? '暂停播放' : '恢复播放',
                              child: Container(
                                width: 28,
                                height: 28,
                                alignment: Alignment.center,
                                decoration: BoxDecoration(
                                  color: Colors.black.withValues(alpha: 0.56),
                                  shape: BoxShape.circle,
                                ),
                                child: Icon(
                                  _controller.isPlaying
                                      ? Icons.pause_rounded
                                      : Icons.play_arrow_rounded,
                                  size: 16,
                                  color: Colors.white,
                                ),
                              ),
                            ),
                          ),
                          const SizedBox(width: 6),
                          ExpressivePressable(
                            pressedScale: 0.94,
                            onTap: _openLineAndRecordSheet,
                            child: Container(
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
                          ),
                        ],
                      ),
                    ),
                  ),
                  Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      IgnorePointer(
                        ignoring: !hudShown || locked,
                        child: AnimatedOpacity(
                          opacity: hudShown && !locked ? 1.0 : 0.0,
                          duration: const Duration(milliseconds: 180),
                          child: ExpressivePressable(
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
                      ),
                      const SizedBox(width: 6),
                      IgnorePointer(
                        ignoring: !hudShown && !locked,
                        child: AnimatedOpacity(
                          opacity: hudShown || locked ? 1.0 : 0.0,
                          duration: const Duration(milliseconds: 180),
                          child: ExpressivePressable(
                            pressedScale: 0.90,
                            onTap: () =>
                                _controller.dispatch(PlayerAction.toggleLock),
                            child: Semantics(
                              button: true,
                              label: locked ? '解锁屏幕' : '锁定屏幕',
                              child: Container(
                                width: 28,
                                height: 28,
                                alignment: Alignment.center,
                                decoration: BoxDecoration(
                                  color: locked
                                      ? Colors.white
                                      : Colors.black.withValues(alpha: 0.56),
                                  shape: BoxShape.circle,
                                ),
                                child: Icon(
                                  locked
                                      ? Icons.lock_rounded
                                      : Icons.lock_open_rounded,
                                  size: 14,
                                  color: locked ? Colors.black : Colors.white,
                                ),
                              ),
                            ),
                          ),
                        ),
                      ),
                      const SizedBox(width: 6),
                      IgnorePointer(
                        ignoring: !hudShown || locked,
                        child: AnimatedOpacity(
                          opacity: hudShown && !locked ? 1.0 : 0.0,
                          duration: const Duration(milliseconds: 180),
                          child: Row(
                            mainAxisSize: MainAxisSize.min,
                            children: [
                              ExpressivePressable(
                                pressedScale: 0.90,
                                onTap: () async {
                                  final sz = _boundEngine?.videoSize.value;
                                  final ok =
                                      await PrismPlatformBridge.enterPipMode(
                                        width: sz?.width ?? 16,
                                        height: sz?.height ?? 9,
                                      );
                                  if (!ok && mounted) {
                                    _controller.showFeedbackToast(
                                      '当前设备暂不支持画中画',
                                    );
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
                        ),
                      ),
                    ],
                  ),
                ],
              );
            },
          ),
        ),
      ],
    );
    return Column(
      children: [
        // 16:9 Pure Cinema Frame: hug natural 16:9 height on portrait phones (zero dead letterbox bars!)
        ColoredBox(
          color: Colors.black,
          child: naturalStageHeight <= maxStageHeight
              ? AspectRatio(aspectRatio: 16 / 9, child: stageStack)
              : SizedBox(
                  height: maxStageHeight,
                  width: double.infinity,
                  child: Center(
                    child: AspectRatio(aspectRatio: 16 / 9, child: stageStack),
                  ),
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
                        Row(
                          children: [
                            Flexible(
                              child: Text(
                                [
                                  item.creatorName,
                                  item.displayPlatform,
                                  if (item.viewerLabel.isNotEmpty)
                                    item.viewerLabel,
                                ].join(' · '),
                                maxLines: 1,
                                overflow: TextOverflow.ellipsis,
                                style: const TextStyle(
                                  color: Color(0xA6FFFFFF),
                                  fontSize: 12,
                                  fontFeatures: PrismTheme.tabularFeatures,
                                ),
                              ),
                            ),
                            const SizedBox(width: 6),
                            _buildProxyRoutePill(darkGlass: false),
                          ],
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(width: 10),
                  ExpressivePressable(
                    pressedScale: 0.92,
                    onTap: () {
                      final nextFollowed = !item.isFollowed;
                      setState(() {
                        _currentItem = item.copyWith(isFollowed: nextFollowed);
                      });
                      widget.onToggleFollow?.call(item);
                    },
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
              Stack(
                children: [
                  SingleChildScrollView(
                    scrollDirection: Axis.horizontal,
                    padding: const EdgeInsets.only(right: 22),
                    child: Row(
                      children: [
                        for (final entry in const [
                          (PlayerSceneMode.pureImmersion, '纯享'),
                          (PlayerSceneMode.cleanStage, '洁净'),
                          (PlayerSceneMode.esportsDanmaku, '弹幕'),
                        ]) ...[
                          ExpressivePressable(
                            pressedScale: 0.94,
                            onTap: () {
                              final sc = entry.$1;
                              setState(() => _sceneMode = sc);
                              final enableDm = sc.danmakuArea > 0;
                              _controller.syncDanmakuEnabled(enableDm);
                              _danmakuConfig.value = _configFor(
                                sc,
                                enabled: enableDm,
                              );
                            },
                            child: Container(
                              height: 30,
                              padding: const EdgeInsets.symmetric(horizontal: 10),
                              alignment: Alignment.center,
                              decoration: BoxDecoration(
                                color: _sceneMode == entry.$1
                                    ? Colors.white
                                    : Colors.white.withValues(alpha: 0.10),
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
                              ),
                              child: Text(
                                entry.$2,
                                style: TextStyle(
                                  color: _sceneMode == entry.$1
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
                        _buildTranslateTogglePill(),
                        const SizedBox(width: 8),
                        ExpressivePressable(
                          pressedScale: 0.94,
                          onTap: _openLineAndRecordSheet,
                          child: Container(
                            height: 30,
                            padding: const EdgeInsets.symmetric(horizontal: 10),
                            alignment: Alignment.center,
                            decoration: BoxDecoration(
                              color: Colors.white.withValues(alpha: 0.14),
                              borderRadius: BorderRadius.circular(
                                PrismTheme.pillRadius,
                              ),
                            ),
                            child: const Text(
                              '画质/线路',
                              style: TextStyle(
                                color: Colors.white,
                                fontSize: 12,
                                fontWeight: FontWeight.w600,
                              ),
                            ),
                          ),
                        ),
                        const SizedBox(width: 8),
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
                        const SizedBox(width: 8),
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
                        const SizedBox(width: 8),
                        ExpressivePressable(
                          pressedScale: 0.94,
                          onTap: () => unawaited(_openDanmakuSettingsSheet()),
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
                              '弹幕调优',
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
                  Positioned(
                    right: 0,
                    top: 0,
                    bottom: 0,
                    width: 24,
                    child: IgnorePointer(
                      child: DecoratedBox(
                        decoration: BoxDecoration(
                          gradient: LinearGradient(
                            begin: Alignment.centerLeft,
                            end: Alignment.centerRight,
                            colors: [
                              const Color(0xFF050507).withValues(alpha: 0.0),
                              const Color(0xFF050507).withValues(alpha: 0.92),
                            ],
                          ),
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
                  '置顶提示 · 左半屏上下滑动调亮度，右半屏调音量；双击暂停/恢复，锁屏键可防止手持误触。',
                  style: TextStyle(
                    color: Color(0xD6FFFFFF),
                    fontSize: 12.5,
                    height: 1.45,
                  ),
                ),
              ),
              const SizedBox(height: 14),
              ValueListenableBuilder<
                List<
                  ({
                    int seq,
                    String user,
                    String text,
                    String? translated,
                    bool isPriority,
                  })
                >
              >(
                valueListenable: _liveChatFeedNotifier,
                builder: (_, chatFeed, __) {
                  final tr = widget.uiPreferences.translation;
                  if (chatFeed.isNotEmpty) {
                    return Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        for (final line in chatFeed)
                          _EditorialChatLine(
                            user: line.isPriority
                                ? '★ ${line.user}'
                                : line.user,
                            message: line.text,
                            translated: line.translated,
                            displayMode: tr.displayMode,
                            targetOnTop: tr.targetOnTop,
                          ),
                      ],
                    );
                  }
                  if (!widget.enablePreviewSeed) {
                    return _buildEmptyDanmakuState();
                  }
                  return const Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      _EditorialChatLine(
                        user: '林间风',
                        message: '去掉廉价彩色角标之后整个直播间高级感直接拉满了。',
                      ),
                      _EditorialChatLine(
                        user: 'K90Pro',
                        message: '点左上角收起，画面直接吸附到底部悬浮胶囊上面。',
                      ),
                      _EditorialChatLine(
                        user: '夜航者',
                        message: '1+2 导播同屏在手机竖屏上终于能看清主舞台细节了。',
                      ),
                    ],
                  );
                },
              ),
            ],
          ),
        ),
      ],
    );
  }

  Widget _buildEmptyDanmakuState() {
    return switch (_danmakuState) {
      _DanmakuConnState.connecting => const Text(
        '正在连接实时弹幕通道…',
        style: TextStyle(color: Color(0x88FFFFFF), fontSize: 13),
      ),
      _DanmakuConnState.connected => const Text(
        '弹幕通道已连接，等待观众实时发言…',
        style: TextStyle(color: Color(0x88FFFFFF), fontSize: 13),
      ),
      _DanmakuConnState.unsupported => const Text(
        '当前信号源不支持实时弹幕（IPTV / 本地录制 / 扩展源）',
        style: TextStyle(color: Color(0x88FFFFFF), fontSize: 13),
      ),
      _DanmakuConnState.failed => Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            '弹幕连接失败：${_danmakuError ?? '连接异常'}',
            style: const TextStyle(color: Color(0xFFFF8A80), fontSize: 13),
          ),
          const SizedBox(height: 10),
          ExpressivePressable(
            pressedScale: 0.94,
            onTap: () => unawaited(_reconnectDanmaku()),
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 7),
              decoration: BoxDecoration(
                color: Colors.white.withValues(alpha: 0.14),
                borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
              ),
              child: const Text(
                '重连弹幕',
                style: TextStyle(
                  color: Colors.white,
                  fontSize: 12.5,
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
          ),
        ],
      ),
      _DanmakuConnState.idle => const Text(
        '等待实时弹幕通道就绪…',
        style: TextStyle(color: Color(0x88FFFFFF), fontSize: 13),
      ),
    };
  }

  Widget _buildVerticalStage(BuildContext context) {
    final verticalPool = _verticalPool;
    return PageView.builder(
      controller: _verticalPageController,
      scrollDirection: Axis.vertical,
      onPageChanged: _handleVerticalPageChanged,
      itemCount: verticalPool.length,
      itemBuilder: (context, idx) {
        final baseItem = verticalPool[idx];
        final isActiveRoom = baseItem.roomKey == _currentItem.roomKey;
        final vItem = isActiveRoom ? _currentItem : baseItem;
        final vLineFormat = _resolvedLines.isNotEmpty
            ? _resolvedLines[_selectedLine.clamp(0, _resolvedLines.length - 1)]
                  .format
                  .toUpperCase()
            : vItem.specBadge;
        final vCover = vItem.resolvedCoverUrl;

        return Stack(
          fit: StackFit.expand,
          children: [
            // Ambient blurred cover backdrop so 16:9 streams in 9:16 vertical stage have lush framing.
            if (vCover != null && vItem.contentRating != ContentRating.nsfw)
              Positioned.fill(
                child: ImageFiltered(
                  imageFilter: ImageFilter.blur(sigmaX: 28, sigmaY: 28),
                  child: ColorFiltered(
                    colorFilter: ColorFilter.mode(
                      Colors.black.withValues(alpha: 0.52),
                      BlendMode.darken,
                    ),
                    child: Image.network(
                      vCover,
                      headers: coverHeadersFor(vItem.platformId, vCover),
                      gaplessPlayback: true,
                      fit: BoxFit.cover,
                      errorBuilder: (_, __, ___) => CinemaStageArtwork(
                        scene: vItem.resolvedScene,
                        animate: widget.animateArtwork,
                      ),
                    ),
                  ),
                ),
              )
            else
              Positioned.fill(
                child: CinemaStageArtwork(
                  scene: vItem.resolvedScene,
                  animate: widget.animateArtwork,
                ),
              ),
            if (isActiveRoom && _liveVideoActive)
              KeyedSubtree(
                key: ValueKey('vstage_${vItem.roomKey}'),
                child: _buildVideoSurfaceLayer(
                  vItem,
                  vLineFormat,
                  videoFill: Colors.transparent,
                ),
              )
            else if (vCover != null &&
                vItem.contentRating != ContentRating.nsfw)
              Image.network(
                vCover,
                headers: coverHeadersFor(vItem.platformId, vCover),
                gaplessPlayback: true,
                fit: BoxFit.contain,
                errorBuilder: (_, __, ___) => CinemaStageArtwork(
                  scene: vItem.resolvedScene,
                  animate: widget.animateArtwork,
                ),
              ),
            if (isActiveRoom) ...[
              _buildStatusOverlay(),
              DanmakuCanvasOverlay(
                configListenable: _danmakuConfig,
                drainFrameBatch: _drainDanmaku,
              ),
            ],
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
                      vItem.viewerLabel.isEmpty
                          ? vItem.creatorName
                          : '${vItem.creatorName} · ${vItem.viewerLabel}',
                      style: const TextStyle(
                        color: Colors.white,
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                        fontFeatures: PrismTheme.tabularFeatures,
                      ),
                    ),
                    const SizedBox(width: 7),
                    _buildProxyRoutePill(darkGlass: false),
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
                    icon: vItem.isFollowed
                        ? Icons.favorite_rounded
                        : Icons.favorite_border_rounded,
                    color: vItem.isFollowed
                        ? const Color(0xFFFF2D55)
                        : Colors.white,
                    onTap: () {
                      if (isActiveRoom) {
                        setState(() {
                          _currentItem = _currentItem.copyWith(
                            isFollowed: !_currentItem.isFollowed,
                          );
                        });
                      }
                      widget.onToggleFollow?.call(vItem);
                    },
                  ),
                  const SizedBox(height: 12),
                  _StageRoundAction(
                    icon: Icons.grid_view_rounded,
                    onTap: () {
                      _ensureCurrentRoomInDirector();
                      setState(() => _mode = StageLayoutMode.director);
                    },
                  ),
                  const SizedBox(height: 12),
                  ExpressivePressable(
                    pressedScale: 0.90,
                    onTap: () {
                      final tr = widget.uiPreferences.translation;
                      final next = tr.copyWith(enabled: !tr.enabled);
                      if (next.enabled) {
                        _missingPackHintShown = false;
                      }
                      widget.onUiPreferencesChanged?.call(
                        widget.uiPreferences.copyWith(translation: next),
                      );
                      _controller.showFeedbackToast(
                        next.enabled ? '已开启实时翻译' : '已关闭实时翻译',
                      );
                    },
                    onLongPress: () {
                      final tr = widget.uiPreferences.translation;
                      final next = tr.copyWith(targetOnTop: !tr.targetOnTop);
                      widget.onUiPreferencesChanged?.call(
                        widget.uiPreferences.copyWith(translation: next),
                      );
                      _controller.showFeedbackToast(
                        next.targetOnTop ? '双语顺序：译文在上' : '双语顺序：原文在上',
                      );
                    },
                    child: Container(
                      width: 44,
                      height: 44,
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: widget.uiPreferences.translation.enabled
                            ? Colors.white
                            : Colors.black.withValues(alpha: 0.50),
                        shape: BoxShape.circle,
                        border: Border.all(
                          color: Colors.white.withValues(alpha: 0.16),
                        ),
                      ),
                      child: Icon(
                        Icons.translate_rounded,
                        size: 20,
                        color: widget.uiPreferences.translation.enabled
                            ? Colors.black
                            : Colors.white,
                      ),
                    ),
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
  const _EditorialChatLine({
    required this.user,
    required this.message,
    this.translated,
    this.displayMode = 'bilingual',
    this.targetOnTop = true,
  });

  final String user;
  final String message;
  final String? translated;
  final String displayMode;
  final bool targetOnTop;

  @override
  Widget build(BuildContext context) {
    final tx = translated?.trim();
    if (tx == null || tx.isEmpty) {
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
    if (displayMode == 'target_only') {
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
                text: tx,
                style: const TextStyle(color: Color(0xE8FFFFFF)),
              ),
            ],
          ),
        ),
      );
    }
    final primary = targetOnTop ? tx : message;
    final secondary = targetOnTop ? message : tx;
    return Padding(
      padding: const EdgeInsets.only(bottom: 12),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          RichText(
            text: TextSpan(
              style: const TextStyle(fontSize: 13.5, height: 1.38),
              children: [
                TextSpan(
                  text: '$user  ',
                  style: const TextStyle(
                    color: Color(0x88FFFFFF),
                    fontWeight: FontWeight.w600,
                  ),
                ),
                TextSpan(
                  text: primary,
                  style: const TextStyle(color: Color(0xF0FFFFFF)),
                ),
              ],
            ),
          ),
          const SizedBox(height: 2),
          Padding(
            padding: const EdgeInsets.only(left: 2),
            child: Text(
              secondary,
              style: const TextStyle(
                color: Color(0x8AFFFFFF),
                fontSize: 11.5,
                height: 1.3,
              ),
            ),
          ),
        ],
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

class _DanmakuTuningSheet extends StatefulWidget {
  const _DanmakuTuningSheet({
    required this.initialDanmaku,
    required this.onChanged,
  });

  final DanmakuPreferences initialDanmaku;
  final ValueChanged<DanmakuPreferences> onChanged;

  @override
  State<_DanmakuTuningSheet> createState() => _DanmakuTuningSheetState();
}

class _DanmakuTuningSheetState extends State<_DanmakuTuningSheet> {
  final TextEditingController _kwCtrl = TextEditingController();
  late DanmakuPreferences _localDm;

  @override
  void initState() {
    super.initState();
    _localDm = widget.initialDanmaku;
  }

  @override
  void dispose() {
    _kwCtrl.dispose();
    super.dispose();
  }

  void _update(DanmakuPreferences next) {
    setState(() => _localDm = next);
    widget.onChanged(next);
  }

  @override
  Widget build(BuildContext context) {
    return SafeArea(
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          10,
          0,
          10,
          MediaQuery.viewInsetsOf(context).bottom + 10,
        ),
        child: PrismOpticalSurface(
          color: const Color(0xF214141C),
          radius: PrismTheme.sheetRadius,
          borderColor: Colors.white.withValues(alpha: 0.14),
          elevatedShadow: true,
          padding: const EdgeInsets.fromLTRB(20, 14, 20, 20),
          child: ConstrainedBox(
            constraints: BoxConstraints(
              maxHeight: MediaQuery.sizeOf(context).height * 0.72,
            ),
            child: SingleChildScrollView(
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  const Text(
                    '弹幕渲染与关键词屏蔽',
                    style: TextStyle(
                      color: Colors.white,
                      fontSize: 16,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 12),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      const Text(
                        '弹幕字号',
                        style: TextStyle(
                          color: Color(0xD9FFFFFF),
                          fontSize: 12.5,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      Text(
                        '${_localDm.fontSize.toStringAsFixed(0)} pt',
                        style: const TextStyle(
                          color: Color(0xB8FFFFFF),
                          fontSize: 12,
                          fontFeatures: PrismTheme.tabularFeatures,
                        ),
                      ),
                    ],
                  ),
                  Slider(
                    value: _localDm.fontSize,
                    min: 11.0,
                    max: 26.0,
                    divisions: 15,
                    activeColor: Colors.white,
                    onChanged: (v) => _update(_localDm.copyWith(fontSize: v)),
                  ),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      const Text(
                        '不透明度',
                        style: TextStyle(
                          color: Color(0xD9FFFFFF),
                          fontSize: 12.5,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      Text(
                        '${(_localDm.opacity * 100).round()}%',
                        style: const TextStyle(
                          color: Color(0xB8FFFFFF),
                          fontSize: 12,
                          fontFeatures: PrismTheme.tabularFeatures,
                        ),
                      ),
                    ],
                  ),
                  Slider(
                    value: _localDm.opacity,
                    min: 0.20,
                    max: 1.0,
                    divisions: 16,
                    activeColor: Colors.white,
                    onChanged: (v) => _update(_localDm.copyWith(opacity: v)),
                  ),
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      const Text(
                        '滚动速度',
                        style: TextStyle(
                          color: Color(0xD9FFFFFF),
                          fontSize: 12.5,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      Text(
                        '${_localDm.scrollDurationSeconds.toStringAsFixed(1)}s / 屏',
                        style: const TextStyle(
                          color: Color(0xB8FFFFFF),
                          fontSize: 12,
                          fontFeatures: PrismTheme.tabularFeatures,
                        ),
                      ),
                    ],
                  ),
                  Slider(
                    value: _localDm.scrollDurationSeconds,
                    min: 4.0,
                    max: 14.0,
                    divisions: 20,
                    activeColor: Colors.white,
                    onChanged: (v) =>
                        _update(_localDm.copyWith(scrollDurationSeconds: v)),
                  ),
                  const SizedBox(height: 6),
                  const Text(
                    '画面显示区域占比',
                    style: TextStyle(
                      color: Color(0xB8FFFFFF),
                      fontSize: 12,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 8),
                  Row(
                    children: [
                      for (final area in const [
                        (0.25, '1/4 屏'),
                        (0.50, '半屏'),
                        (0.75, '3/4 屏'),
                        (1.00, '全屏'),
                      ]) ...[
                        Expanded(
                          child: ExpressivePressable(
                            pressedScale: 0.95,
                            onTap: () => _update(
                              _localDm.copyWith(areaFraction: area.$1),
                            ),
                            child: Container(
                              height: 32,
                              alignment: Alignment.center,
                              decoration: BoxDecoration(
                                color:
                                    (_localDm.areaFraction - area.$1).abs() <
                                        0.05
                                    ? Colors.white
                                    : Colors.white.withValues(alpha: 0.09),
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
                              ),
                              child: Text(
                                area.$2,
                                style: TextStyle(
                                  color:
                                      (_localDm.areaFraction - area.$1).abs() <
                                          0.05
                                      ? Colors.black
                                      : Colors.white,
                                  fontSize: 11.5,
                                  fontWeight: FontWeight.w700,
                                ),
                              ),
                            ),
                          ),
                        ),
                        if (area.$1 < 1.0) const SizedBox(width: 8),
                      ],
                    ],
                  ),
                  const SizedBox(height: 10),
                  SwitchListTile(
                    contentPadding: EdgeInsets.zero,
                    activeThumbColor: Colors.white,
                    title: const Text(
                      '顶部醒目留言 (SuperChat) 驻留胶囊',
                      style: TextStyle(
                        color: Colors.white,
                        fontSize: 13,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    value: _localDm.showSuperChatBar,
                    onChanged: (v) =>
                        _update(_localDm.copyWith(showSuperChatBar: v)),
                  ),
                  Row(
                    children: [
                      Expanded(
                        child: TextField(
                          controller: _kwCtrl,
                          style: const TextStyle(
                            color: Colors.white,
                            fontSize: 12.5,
                          ),
                          decoration: InputDecoration(
                            hintText: '添加屏蔽关键词（如：剧透、刷屏词）',
                            hintStyle: const TextStyle(
                              color: Colors.white54,
                              fontSize: 12,
                            ),
                            filled: true,
                            fillColor: Colors.white.withValues(alpha: 0.08),
                            border: OutlineInputBorder(
                              borderRadius: BorderRadius.circular(14),
                              borderSide: BorderSide.none,
                            ),
                          ),
                        ),
                      ),
                      const SizedBox(width: 8),
                      ExpressivePressable(
                        onTap: () {
                          final kw = _kwCtrl.text.trim();
                          if (kw.isEmpty) return;
                          _kwCtrl.clear();
                          if (!_localDm.blockedKeywords.contains(kw)) {
                            _update(
                              _localDm.copyWith(
                                blockedKeywords: [
                                  ..._localDm.blockedKeywords,
                                  kw,
                                ],
                              ),
                            );
                          }
                        },
                        child: Container(
                          height: 40,
                          padding: const EdgeInsets.symmetric(horizontal: 14),
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: Colors.white,
                            borderRadius: BorderRadius.circular(14),
                          ),
                          child: const Text(
                            '屏蔽',
                            style: TextStyle(
                              color: Colors.black,
                              fontSize: 12,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                      ),
                    ],
                  ),
                  if (_localDm.blockedKeywords.isNotEmpty) ...[
                    const SizedBox(height: 10),
                    Wrap(
                      spacing: 6,
                      runSpacing: 6,
                      children: [
                        for (final kw in _localDm.blockedKeywords)
                          GestureDetector(
                            onTap: () => _update(
                              _localDm.copyWith(
                                blockedKeywords: _localDm.blockedKeywords
                                    .where((x) => x != kw)
                                    .toList(),
                              ),
                            ),
                            child: Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 10,
                                vertical: 4,
                              ),
                              decoration: BoxDecoration(
                                color: Colors.white.withValues(alpha: 0.14),
                                borderRadius: BorderRadius.circular(99),
                              ),
                              child: Text(
                                '$kw ×',
                                style: const TextStyle(
                                  color: Colors.white,
                                  fontSize: 11.5,
                                ),
                              ),
                            ),
                          ),
                      ],
                    ),
                  ],
                ],
              ),
            ),
          ),
        ),
      ),
    );
  }
}
