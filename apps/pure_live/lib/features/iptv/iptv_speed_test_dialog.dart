import 'dart:async';

import 'package:flutter/material.dart';
import 'package:live_iptv/live_iptv.dart';
import 'package:live_net/live_net.dart';
import 'package:live_ui/live_ui.dart';
import 'package:pure_live/features/privacy/private_mode_manager.dart';
import 'package:pure_live/i18n/i18n.dart';
import 'package:pure_live/routes/app_navigator.dart';

/// Shows the speed test & stream health probe dialog for [playlist].
Future<void> showIptvSpeedTestDialog(
  BuildContext context, {
  required IptvPlaylist playlist,
  required IptvLibrary library,
  required LiveHttp http,
}) => showAppDialog<void>(
  context: context,
  builder: (_) => IptvSpeedTestDialog(playlist: playlist, library: library, http: http),
);

/// Interactive speed test dialog for IPTV channels.
class IptvSpeedTestDialog extends StatefulWidget {
  /// Creates the dialog.
  const new({
    required this.playlist,
    required this.library,
    required this.http,
    this.ipv6Detector = ChannelLineOptimizer.hasGlobalIpv6,
    super.key,
  });

  /// The playlist being tested.
  final IptvPlaylist playlist;

  /// Database storage for channels.
  final IptvLibrary library;

  /// HTTP client for stream probes.
  final LiveHttp http;

  /// Detects global IPv6 connectivity for smart line ranking (injectable in tests).
  final Future<bool> Function() ipv6Detector;

  @override
  State<IptvSpeedTestDialog> createState() => _IptvSpeedTestDialogState();
}

class _IptvSpeedTestDialogState extends State<IptvSpeedTestDialog> {
  List<IptvChannel>? _allChannels;
  List<IptvChannel>? _channels;
  bool _loadingChannels = true;
  bool _running = false;
  bool _done = false;
  CancelToken? _cancelToken;
  StreamSubscription<StreamProbeProgress>? _probe;
  int _probeGeneration = 0;

  int _completed = 0;
  int _total = 0;
  int _liveCount = 0;
  int _offlineCount = 0;
  int _deadCount = 0;
  int _totalLatencyMs = 0;
  String? _currentName;
  String? _currentStatus;

  final Map<String, StreamProbeResult> _results = {};
  bool _ipv6Available = true;
  bool _demoteIpv6WhenUnavailable = true;
  int _ipv6Count = 0;

  @override
  void initState() {
    super.initState();
    PrivateModeManager.instance.addListener(_privateModeChanged);
    unawaited(_loadChannels());
  }

  void _privateModeChanged() {
    _probeGeneration++;
    _cancelToken?.cancel();
    _cancelToken = null;
    unawaited(_probe?.cancel());
    _probe = null;
    if (!mounted) return;
    setState(() {
      _running = false;
      _done = false;
      _completed = 0;
      _liveCount = 0;
      _offlineCount = 0;
      _deadCount = 0;
      _totalLatencyMs = 0;
      _results.clear();
      _currentName = null;
      _currentStatus = null;
      _channels = _visibleChannels();
      _total = _channels?.length ?? 0;
    });
  }

  List<IptvChannel>? _visibleChannels() {
    final channels = _allChannels;
    if (channels == null) return null;
    if (PrivateModeManager.instance.isUnlocked) return channels;
    return [
      for (final channel in channels)
        if (!widget.playlist.isPrivate && !channel.isPrivate) channel,
    ];
  }

  List<IptvChannel> _withHiddenChannels(List<IptvChannel> visible) {
    final all = _allChannels ?? const <IptvChannel>[];
    final ids = visible.map((channel) => channel.id).toSet();
    return [
      ...visible,
      for (final channel in all)
        if (!ids.contains(channel.id)) channel,
    ];
  }

  Future<void> _loadChannels() async {
    try {
      final results = await Future.wait<Object>([
        widget.library.channels(widget.playlist.id),
        widget.ipv6Detector(),
      ]);
      final list = results[0] as List<IptvChannel>;
      final ipv6Ok = results[1] as bool;
      if (mounted) {
        setState(() {
          _allChannels = list;
          _channels = _visibleChannels();
          _total = _channels?.length ?? 0;
          _ipv6Available = ipv6Ok;
          _ipv6Count = ChannelLineOptimizer.countIpv6Channels(_channels ?? const []);
          _loadingChannels = false;
        });
      }
    } on Object catch (_) {
      if (mounted) setState(() => _loadingChannels = false);
    }
  }

  @override
  void dispose() {
    PrivateModeManager.instance.removeListener(_privateModeChanged);
    _probeGeneration++;
    _cancelToken?.cancel();
    unawaited(_probe?.cancel());
    super.dispose();
  }

  void _start() {
    final channels = _channels;
    if (channels == null || channels.isEmpty || _running) return;

    final cancel = CancelToken();
    final generation = ++_probeGeneration;
    _cancelToken?.cancel();
    unawaited(_probe?.cancel());
    _cancelToken = cancel;

    setState(() {
      _running = true;
      _done = false;
      _completed = 0;
      _liveCount = 0;
      _offlineCount = 0;
      _deadCount = 0;
      _totalLatencyMs = 0;
      _results.clear();
      _currentName = null;
      _currentStatus = null;
    });

    _probe = StreamProbe.probeChannels(widget.http, channels, cancel: cancel).listen(
      (progress) {
        if (!mounted || generation != _probeGeneration || cancel.isCancelled) return;
        final res = progress.currentResult;
        if (res != null && progress.currentChannel != null) {
          _results[progress.currentChannel!.entry.streamUrl.trim()] = res;
          if (res.health == StreamHealth.live && res.latency != null) {
            _totalLatencyMs += res.latency!.inMilliseconds;
          }
        }
        setState(() {
          _completed = progress.completed;
          _liveCount = progress.liveCount;
          _offlineCount = progress.offlineCount;
          _deadCount = progress.deadCount;
          _currentName = progress.currentChannel?.name;
          _currentStatus = res != null
              ? (res.latency != null ? '${res.latency!.inMilliseconds}ms' : res.health.name)
              : null;
        });
      },
      onDone: () {
        if (!mounted || generation != _probeGeneration) return;
        _probe = null;
        _cancelToken = null;
        setState(() {
          _running = false;
          _done = true;
        });
      },
      onError: (_) {
        if (!mounted || generation != _probeGeneration) return;
        _probe = null;
        _cancelToken = null;
        setState(() {
          _running = false;
          _done = true;
        });
      },
      cancelOnError: false,
    );
  }

  Future<void> _applySort() async {
    final channels = _channels;
    if (channels == null || channels.isEmpty) return;

    final effectiveIpv6 = _ipv6Available || !_demoteIpv6WhenUnavailable;
    final sorted = _withHiddenChannels(
      ChannelLineOptimizer.sortPlaylistChannels(channels, _results, ipv6Available: effectiveIpv6),
    );
    try {
      await widget.library.savePlaylist(widget.playlist, sorted, expected: widget.playlist);
      AppNavigator.toast(i18n('iptv_speed_test_sorted_toast'));
      if (mounted) Navigator.pop(context);
    } on Object catch (_) {
      AppNavigator.toast(i18n('iptv_save_failed'));
    }
  }

  Future<void> _filterDead() async {
    final channels = _channels;
    if (channels == null || channels.isEmpty) return;

    final filtered = _withHiddenChannels(StreamProbe.filterDeadChannels(channels, _results));
    final count = channels.length - filtered.length;
    if (count <= 0) {
      if (mounted) Navigator.pop(context);
      return;
    }

    try {
      await widget.library.savePlaylist(widget.playlist, filtered, expected: widget.playlist);
      AppNavigator.toast(i18n('iptv_speed_test_filtered_toast', args: {'count': '$count'}));
      if (mounted) Navigator.pop(context);
    } on Object catch (_) {
      AppNavigator.toast(i18n('iptv_save_failed'));
    }
  }

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final styles = context.textStyles;

    final avgLatency = _liveCount > 0 ? (_totalLatencyMs / _liveCount).round() : 0;

    return AppDialog(
      title: i18n('iptv_speed_test_title'),
      icon: AppIcons.settingsHardwareDecoding,
      message: PrivateModeManager.instance.isUnlocked || !widget.playlist.isPrivate
          ? widget.playlist.name
          : i18n('private_content'),
      wide: true,
      autofocus: false,
      content: _loadingChannels
          ? const Center(
              child: Padding(padding: EdgeInsets.all(24), child: CircularProgressIndicator()),
            )
          : (_total == 0
                ? Padding(
                    padding: const EdgeInsets.symmetric(vertical: 16),
                    child: Text(i18n('iptv_speed_test_empty'), style: styles.t13),
                  )
                : Column(
                    mainAxisSize: MainAxisSize.min,
                    crossAxisAlignment: CrossAxisAlignment.stretch,
                    children: [
                      const SizedBox(height: 8),
                      if (_running) ...[
                        LinearProgressIndicator(
                          value: _total > 0 ? _completed / _total : 0,
                          borderRadius: BorderRadius.circular(4),
                        ),
                        const SizedBox(height: 12),
                        Row(
                          mainAxisAlignment: MainAxisAlignment.spaceBetween,
                          children: [
                            Text(
                              i18n('iptv_speed_testing', args: {'completed': '$_completed', 'total': '$_total'}),
                              style: styles.t13.emphasis,
                            ),
                            if (_currentStatus != null)
                              Text(_currentStatus!, style: styles.t12.copyWith(color: scheme.primary)),
                          ],
                        ),
                        if (_currentName != null) ...[
                          const SizedBox(height: 4),
                          Text(
                            _currentName!,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: styles.t12.copyWith(color: scheme.onSurfaceVariant),
                          ),
                        ],
                        const SizedBox(height: 14),
                      ],
                      if (_ipv6Count > 0) ...[
                        Container(
                          key: const ValueKey('iptv-speed-test-ipv6-pill'),
                          padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 8),
                          decoration: BoxDecoration(
                            color: scheme.surfaceContainerHighest.withValues(alpha: 0.45),
                            borderRadius: BorderRadius.circular(10),
                            border: Border.all(color: scheme.outlineVariant),
                          ),
                          child: Row(
                            children: [
                              Icon(
                                _ipv6Available ? AppIcons.selected : AppIcons.info,
                                size: 16,
                                color: _ipv6Available
                                    ? LiveSemanticColors.success(scheme.brightness)
                                    : LiveSemanticColors.warning(scheme.brightness),
                              ),
                              const SizedBox(width: 8),
                              Expanded(
                                child: Text(
                                  _ipv6Available
                                      ? '检测到 IPv6 双栈 · 按首帧耗时公平排序（含 $_ipv6Count 条 IPv6 源）'
                                      : '当前仅 IPv4 网络 · 排序时将自动降权 $_ipv6Count 条 IPv6 源',
                                  style: styles.t12.copyWith(color: scheme.onSurfaceVariant),
                                ),
                              ),
                              if (!_ipv6Available)
                                Switch.adaptive(
                                  key: const ValueKey('iptv-speed-test-ipv6-demote-toggle'),
                                  value: _demoteIpv6WhenUnavailable,
                                  onChanged: _running
                                      ? null
                                      : (v) => setState(() => _demoteIpv6WhenUnavailable = v),
                                ),
                            ],
                          ),
                        ),
                        const SizedBox(height: 12),
                      ],
                      Row(
                        children: [
                          _Badge(
                            color: LiveSemanticColors.success(scheme.brightness),
                            label: i18n('iptv_status_live'),
                            count: _liveCount,
                          ),
                          const SizedBox(width: 8),
                          _Badge(
                            color: LiveSemanticColors.warning(scheme.brightness),
                            label: i18n('iptv_status_offline'),
                            count: _offlineCount,
                          ),
                          const SizedBox(width: 8),
                          _Badge(color: scheme.error, label: i18n('iptv_status_dead'), count: _deadCount),
                        ],
                      ),
                      if (_done) ...[
                        const SizedBox(height: 16),
                        Container(
                          padding: const EdgeInsets.all(12),
                          decoration: BoxDecoration(
                            color: scheme.surfaceContainerHighest.withValues(alpha: 0.5),
                            borderRadius: BorderRadius.circular(10),
                            border: Border.all(color: scheme.outlineVariant),
                          ),
                          child: Text(
                            i18n(
                              'iptv_speed_test_summary',
                              args: {
                                'total': '$_total',
                                'live': '$_liveCount',
                                'offline': '$_offlineCount',
                                'dead': '$_deadCount',
                                'avg': '$avgLatency',
                              },
                            ),
                            style: styles.t13.copyWith(height: 1.4),
                          ),
                        ),
                      ],
                    ],
                  )),
      actions: [
        if (!_running && !_done) ...[
          const DialogCancelButton(),
          DialogActionButton(
            key: const ValueKey('iptv-speed-test-start-btn'),
            label: i18n('iptv_speed_test_start'),
            onPressed: _total > 0 ? _start : null,
          ),
        ] else if (_running) ...[
          DialogActionButton(
            key: const ValueKey('iptv-speed-test-cancel-btn'),
            label: i18n('cancel'),
            onPressed: () {
              _probeGeneration++;
              _cancelToken?.cancel();
              _cancelToken = null;
              unawaited(_probe?.cancel());
              _probe = null;
              setState(() {
                _running = false;
                _done = true;
              });
            },
          ),
        ] else if (_done) ...[
          if (_deadCount > 0)
            DialogActionButton(
              key: const ValueKey('iptv-speed-test-filter-btn'),
              label: i18n('iptv_speed_test_filter_dead'),
              onPressed: _filterDead,
            ),
          DialogActionButton(
            key: const ValueKey('iptv-speed-test-sort-btn'),
            label: i18n('iptv_speed_test_apply_sort'),
            onPressed: _liveCount > 0 ? _applySort : null,
          ),
        ],
      ],
    );
  }
}

class _Badge extends StatelessWidget {
  const new({required this.color, required this.label, required this.count});

  final Color color;
  final String label;
  final int count;

  @override
  Widget build(BuildContext context) {
    final styles = context.textStyles;
    return Expanded(
      child: Container(
        padding: const EdgeInsets.symmetric(vertical: 8, horizontal: 8),
        decoration: BoxDecoration(
          color: color.withValues(alpha: 0.12),
          borderRadius: BorderRadius.circular(8),
          border: Border.all(color: color.withValues(alpha: 0.3)),
        ),
        child: Column(
          children: [
            Text('$count', style: styles.t16.emphasis.copyWith(color: color)),
            const SizedBox(height: 2),
            Text(label, style: styles.t11.copyWith(color: color)),
          ],
        ),
      ),
    );
  }
}
