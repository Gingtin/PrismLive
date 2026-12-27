import 'dart:async';

import 'package:flutter/foundation.dart';
import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../bridge/ffi_prism_core_client.dart';
import '../bridge/prism_core_client.dart';
import '../models/prism_models.dart';
import '../models/prism_preferences.dart';
import '../player/decoder_policy.dart';
import '../player/media_kit_video_engine.dart';
import '../state/multiview_controller.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import '../widgets/cinema_stage_artwork.dart';

class _DirectorSlotRuntime {
  _DirectorSlotRuntime({required this.cellId, required this.roomKey});

  final int cellId;
  final String roomKey;
  MediaKitVideoEngine? engine;
  VoidCallback? videoSizeListener;
  VoidCallback? errorListener;
  int? leaseHandleId;
  String? relaySessionId;
  bool connecting = true;
  bool firstFrameReady = false;
  String? error;
  bool disposed = false;
}

/// Android handheld-friendly `1 + 2` / `2 x 2` Director Multi-Stage:
/// - Portrait (`< 600dp`): 1 large audible main stage + 2–3 muted sub-stages;
///   tap any sub-stage to spring-swap/promote it into the main audible slot.
/// - Landscape / Tablet (`>= 600dp`): 7:3 focus wall or 2x2 quad grid.
/// - Backed by [DecoderBudgetScheduler] + [MediaKitVideoEngine] + Rust loopback
///   relay when connected to [FfiPrismCoreClient], enforcing exclusive audio
///   focus and automatic hardware-decoder LRU demotion.
class MultiViewDirectorBody extends StatefulWidget {
  const MultiViewDirectorBody({
    super.key,
    required this.controller,
    this.client,
    this.includePrivate = false,
    this.isTvMode = false,
    this.isSuspended = false,
    this.availableRooms = const [],
    this.uiPreferences = const PrismUiPreferences(),
    this.onUiPreferencesChanged,
    this.onPromoteNotify,
    this.onAddRoom,
    this.animateArtwork = true,
  });

  final MultiViewController controller;
  final PrismCoreClient? client;
  final bool includePrivate;
  final bool isTvMode;
  final bool isSuspended;
  final List<LiveCardItem> availableRooms;
  final PrismUiPreferences uiPreferences;
  final ValueChanged<PrismUiPreferences>? onUiPreferencesChanged;
  final ValueChanged<String>? onPromoteNotify;
  final VoidCallback? onAddRoom;
  final bool animateArtwork;

  @override
  State<MultiViewDirectorBody> createState() => _MultiViewDirectorBodyState();
}

class _MultiViewDirectorBodyState extends State<MultiViewDirectorBody> {
  late final DecoderBudgetScheduler _budgetScheduler;
  final Map<String, _DirectorSlotRuntime> _runtimes = {};
  int _nextCellId = 1;

  bool get _useLiveEngines => widget.client is FfiPrismCoreClient;

  @override
  void initState() {
    super.initState();
    _budgetScheduler = DecoderBudgetScheduler(
      maxHardwareDecoders: DecoderBudgetScheduler.recommendedBudget(
        platform: decoderPlatformOf(defaultTargetPlatform),
      ),
    );
    widget.controller.addListener(_onControllerChanged);
    _reconcileSlotEngines();
  }

  @override
  void didUpdateWidget(covariant MultiViewDirectorBody oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.controller != widget.controller) {
      oldWidget.controller.removeListener(_onControllerChanged);
      widget.controller.addListener(_onControllerChanged);
    }
    _reconcileSlotEngines();
  }

  @override
  void dispose() {
    widget.controller.removeListener(_onControllerChanged);
    final allKeys = _runtimes.keys.toList();
    for (final key in allKeys) {
      unawaited(_disposeSlotRuntime(key));
    }
    super.dispose();
  }

  void _onControllerChanged() {
    if (!mounted) return;
    _reconcileSlotEngines();
    setState(() {});
  }

  void _reconcileSlotEngines() {
    if (!_useLiveEngines) return;
    if (widget.isSuspended) {
      for (final rt in _runtimes.values) {
        final eng = rt.engine;
        if (eng != null) {
          unawaited(eng.setMuted(true));
          unawaited(eng.setPlaying(false));
        }
      }
      return;
    }
    final slots = widget.controller.slots;
    final activeKeys = <String>{};
    for (final s in slots) {
      if (s.platformId != 'vault') {
        activeKeys.add(s.roomKey);
      }
    }

    // Tear down removed slots immediately.
    final stale = _runtimes.keys.where((k) => !activeKeys.contains(k)).toList();
    for (final key in stale) {
      unawaited(_disposeSlotRuntime(key));
    }

    // Spawn new slot runtimes and synchronize mute + hardware decoder budget.
    for (var i = 0; i < slots.length; i++) {
      final item = slots[i];
      if (item.platformId == 'vault') continue;
      final audible = widget.controller.isSlotAudioActive(i);
      final existing = _runtimes[item.roomKey];
      if (existing == null) {
        final rt = _DirectorSlotRuntime(
          cellId: _nextCellId++,
          roomKey: item.roomKey,
        );
        _runtimes[item.roomKey] = rt;
        final grant = _budgetScheduler.allocate(rt.cellId, isAudible: audible);
        _applyDemotions(grant.demoted);
        unawaited(
          _bootSlotRuntime(
            rt,
            item,
            useHardware: grant.useHardware,
            audible: audible,
          ),
        );
      } else {
        final grant = _budgetScheduler.allocate(
          existing.cellId,
          isAudible: audible,
        );
        _applyDemotions(grant.demoted);
        final eng = existing.engine;
        if (eng != null) {
          unawaited(eng.setPlaying(true));
          unawaited(eng.setMuted(!audible));
          if (eng.isUsingSoftwareDecoder == grant.useHardware) {
            unawaited(eng.setHardwareDecoding(grant.useHardware));
          }
        }
      }
    }
  }

  void _applyDemotions(List<int> demotedCellIds) {
    if (demotedCellIds.isEmpty) return;
    for (final rt in _runtimes.values) {
      if (demotedCellIds.contains(rt.cellId)) {
        final eng = rt.engine;
        if (eng != null && !eng.isUsingSoftwareDecoder) {
          unawaited(eng.setHardwareDecoding(false));
        }
      }
    }
  }

  Future<void> _bootSlotRuntime(
    _DirectorSlotRuntime rt,
    LiveCardItem item, {
    required bool useHardware,
    required bool audible,
  }) async {
    final c = widget.client;
    if (c == null) return;
    final relayId = 'mv_${rt.cellId}_${item.platformId}_${item.roomId}';
    try {
      String loopbackUrl;
      var isFlv = true;
      if (item.platformId == 'iptv' && item.streamUrl != null) {
        final rawStream = item.streamUrl!.trim();
        final lowStream = rawStream.toLowerCase();
        isFlv = lowStream.contains('.flv');
        if (lowStream.startsWith('http://') ||
            lowStream.startsWith('https://')) {
          loopbackUrl = await c.registerRelaySession(
            sessionId: relayId,
            upstreamUrl: rawStream,
            site: 'iptv',
            isFlv: isFlv,
          );
        } else {
          loopbackUrl = rawStream;
        }
      } else {
        final lease = await c.openStreamSession(
          item.platformId,
          item.roomId,
          includePrivate: widget.includePrivate,
          isTvMode: widget.isTvMode,
        );
        if (rt.disposed || !mounted) {
          if (lease.handleId != null) {
            await c.closeStreamSession(lease.handleId!);
          }
          return;
        }
        rt.leaseHandleId = lease.handleId;
        final lines = lease.resolution.lines;
        if (lines.isEmpty) {
          if (!mounted || rt.disposed) return;
          setState(() {
            rt.connecting = false;
            rt.error = '未开播';
          });
          return;
        }
        final prefIdx = selectPreferredLineIndex([
          for (final l in lines) (format: l.format, codec: l.codec ?? ''),
        ]);
        final primary = lines[prefIdx.clamp(0, lines.length - 1)];
        isFlv = primary.format.toLowerCase() == 'flv';
        final backups = lines
            .where(
              (l) =>
                  l.url != primary.url &&
                  l.format.toLowerCase() == primary.format.toLowerCase(),
            )
            .map((l) => l.url)
            .toList();
        loopbackUrl = await c.registerRelayWithConfig(
          RelayRegisterRequestDto(
            sessionId: relayId,
            leaseHandleId: lease.handleId,
            upstreamUrl: primary.url,
            backupUrls: backups,
            site: item.platformId,
            headers: primary.headers,
            isFlv: isFlv,
            stallTimeoutMs: 6000,
          ),
        );
      }
      if (rt.disposed || !mounted) {
        unawaited(c.relayUnregisterSession(relayId));
        if (rt.leaseHandleId != null) {
          unawaited(c.closeStreamSession(rt.leaseHandleId!));
        }
        return;
      }
      rt.relaySessionId = relayId;

      final basePolicy = DecoderPolicyConfig.forDomain(
        item.domain,
        platform: decoderPlatformOf(defaultTargetPlatform),
        isMultiView: true,
      );
      final engine = await MediaKitVideoEngine.create(
        policy: DecoderPolicyConfig(
          platform: basePolicy.platform,
          hardwareDecoding: useHardware,
          bufferProfile: basePolicy.bufferProfile,
          smoothMotion: false,
        ),
      );
      if (rt.disposed || !mounted) {
        await engine.dispose();
        return;
      }
      void onSize() {
        if (rt.disposed || !mounted) return;
        if (engine.videoSize.value != null && !rt.firstFrameReady) {
          setState(() {
            rt.firstFrameReady = true;
            rt.connecting = false;
            rt.error = null;
          });
        }
      }

      void onErr() {
        if (rt.disposed || !mounted) return;
        final err = engine.lastError.value;
        if (err != null && !rt.firstFrameReady) {
          setState(() {
            rt.connecting = false;
            rt.error = '流异常';
          });
        }
      }

      rt.engine = engine;
      rt.videoSizeListener = onSize;
      rt.errorListener = onErr;
      engine.videoSize.addListener(onSize);
      engine.lastError.addListener(onErr);
      setState(() {});
      await WidgetsBinding.instance.endOfFrame;
      if (rt.disposed || !mounted) return;
      await engine.setMuted(!audible);
      await engine.open(loopbackUrl, isHls: !isFlv);
    } on Object catch (e) {
      if (rt.disposed || !mounted) return;
      setState(() {
        rt.connecting = false;
        rt.error = e is AppErrorDto ? e.code : '连接失败';
      });
    }
  }

  Future<void> _disposeSlotRuntime(String roomKey) async {
    final rt = _runtimes.remove(roomKey);
    if (rt == null || rt.disposed) return;
    rt.disposed = true;
    _budgetScheduler.release(rt.cellId);
    final eng = rt.engine;
    if (eng != null) {
      if (rt.videoSizeListener != null) {
        eng.videoSize.removeListener(rt.videoSizeListener!);
      }
      if (rt.errorListener != null) {
        eng.lastError.removeListener(rt.errorListener!);
      }
      await eng.dispose();
    }
    final c = widget.client;
    if (c != null) {
      if (rt.relaySessionId != null) {
        unawaited(c.relayUnregisterSession(rt.relaySessionId!));
      }
      if (rt.leaseHandleId != null) {
        unawaited(c.closeStreamSession(rt.leaseHandleId!));
      }
    }
  }

  void _openAddSlotSheet(BuildContext context) {
    if (widget.onAddRoom != null) {
      widget.onAddRoom!();
      return;
    }
    final existingKeys = widget.controller.slots.map((e) => e.roomKey).toSet();
    final candidates = widget.availableRooms
        .where((r) => !existingKeys.contains(r.roomKey))
        .toList();

    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (_) => _AddMultiViewSlotSheet(
        controller: widget.controller,
        client: widget.client,
        candidates: candidates,
        onAddedViaResolve: (platformId, roomId) {
          unawaited(_hydrateAddedSlot(platformId, roomId));
        },
        onPromoteNotify: widget.onPromoteNotify,
      ),
    );
  }

  Future<void> _hydrateAddedSlot(String platformId, String roomId) async {
    final c = widget.client;
    if (c == null || c.runtimeType == StubPrismCoreClient) return;
    try {
      final detail = await c.fetchRoomDetail(
        platformId,
        roomId,
        includePrivate: widget.includePrivate,
        isTvMode: widget.isTvMode,
      );
      if (!mounted) return;
      widget.controller.updateSlotByKey(
        '$platformId:$roomId',
        (cur) => cur.copyWith(
          title: detail.title.isNotEmpty ? detail.title : cur.title,
          creatorName: detail.creatorName.isNotEmpty
              ? detail.creatorName
              : cur.creatorName,
          coverUrl: detail.coverUrl ?? cur.coverUrl,
          isLive: detail.isLive,
        ),
      );
    } on Object catch (e) {
      if (!mounted) return;
      widget.onPromoteNotify?.call(
        '机位详情拉取失败：${e is AppErrorDto ? e.detail : e}',
      );
    }
  }

  void _applyPreset(MultiViewPreset preset) {
    for (var i = widget.controller.slots.length - 1; i >= 0; i--) {
      widget.controller.removeSlot(i);
    }
    for (final s in preset.slots) {
      widget.controller.addSlot(
        LiveCardItem(
          platformId: s.platformId,
          roomId: s.roomId,
          platformLabel: s.platformId.toUpperCase(),
          title: s.title,
          creatorName: s.creatorName,
          coverUrl: s.coverUrl,
          streamUrl: s.streamUrl,
          domain: ContentDomainKind.custom,
          aspect: AspectProfile.landscape16x9,
          isFollowed: false,
        ),
      );
      unawaited(_hydrateAddedSlot(s.platformId, s.roomId));
    }
    widget.onPromoteNotify?.call('已载入导播预设：${preset.name}');
  }

  Future<void> _openPresetsSheet(BuildContext context) async {
    await showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (_) => _MultiViewPresetsSheet(
        controller: widget.controller,
        initialPreferences: widget.uiPreferences,
        onUiPreferencesChanged: widget.onUiPreferencesChanged,
        onApplyPreset: _applyPreset,
        onPromoteNotify: widget.onPromoteNotify,
      ),
    );
  }

  Widget _buildDirectorToolbar(BuildContext context) {
    return Row(
      children: [
        const Expanded(
          child: Text(
            '1 + N 导播主副同屏',
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(
              color: Colors.white,
              fontSize: 13,
              fontWeight: FontWeight.w700,
            ),
          ),
        ),
        ExpressivePressable(
          pressedScale: 0.92,
          onTap: () => unawaited(_openPresetsSheet(context)),
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
            decoration: BoxDecoration(
              color: Colors.white.withValues(alpha: 0.10),
              borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
            ),
            child: const Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(Icons.bookmarks_outlined, size: 13, color: Colors.white),
                SizedBox(width: 4),
                Text(
                  '预设',
                  style: TextStyle(
                    color: Colors.white,
                    fontSize: 11.5,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ],
            ),
          ),
        ),
        const SizedBox(width: 6),
        ExpressivePressable(
          pressedScale: 0.92,
          onTap: () {
            widget.controller.toggleAllMuted();
            widget.onPromoteNotify?.call(
              widget.controller.allMuted ? '导播台已全部静音' : '已恢复主舞台声源',
            );
          },
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
            decoration: BoxDecoration(
              color: widget.controller.allMuted
                  ? const Color(0xFFFF2D55)
                  : Colors.white.withValues(alpha: 0.10),
              borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                Icon(
                  widget.controller.allMuted
                      ? Icons.volume_off_rounded
                      : Icons.volume_up_rounded,
                  size: 13,
                  color: Colors.white,
                ),
                const SizedBox(width: 4),
                Text(
                  widget.controller.allMuted ? '已静音' : '静音',
                  style: const TextStyle(
                    color: Colors.white,
                    fontSize: 11.5,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ],
            ),
          ),
        ),
        if (widget.controller.canAddMore) ...[
          const SizedBox(width: 8),
          ExpressivePressable(
            pressedScale: 0.92,
            onTap: () => _openAddSlotSheet(context),
            child: Container(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
              decoration: BoxDecoration(
                color: Colors.white,
                borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
              ),
              child: const Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Icon(Icons.add_rounded, size: 14, color: Colors.black),
                  SizedBox(width: 2),
                  Text(
                    '机位',
                    style: TextStyle(
                      color: Colors.black,
                      fontSize: 11.5,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                ],
              ),
            ),
          ),
        ],
      ],
    );
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.controller,
      builder: (context, _) {
        final slots = widget.controller.slots;
        if (slots.isEmpty) {
          return Center(
            child: Column(
              mainAxisSize: MainAxisSize.min,
              children: [
                const Icon(
                  Icons.grid_view_rounded,
                  size: 40,
                  color: Color(0x80FFFFFF),
                ),
                const SizedBox(height: 12),
                const Text(
                  '尚未添加同屏机位',
                  style: TextStyle(
                    color: Colors.white,
                    fontSize: 15,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 14),
                ExpressivePressable(
                  onTap: () => _openAddSlotSheet(context),
                  child: Container(
                    height: 38,
                    padding: const EdgeInsets.symmetric(horizontal: 18),
                    decoration: BoxDecoration(
                      color: Colors.white,
                      borderRadius: BorderRadius.circular(
                        PrismTheme.pillRadius,
                      ),
                    ),
                    child: const Row(
                      mainAxisSize: MainAxisSize.min,
                      children: [
                        Icon(Icons.add_rounded, size: 17, color: Colors.black),
                        SizedBox(width: 4),
                        Text(
                          '添加机位',
                          style: TextStyle(
                            color: Colors.black,
                            fontSize: 13,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                      ],
                    ),
                  ),
                ),
              ],
            ),
          );
        }

        return LayoutBuilder(
          builder: (context, constraints) {
            final isWide = constraints.maxWidth >= 600;
            final main = slots[0];
            final subs = slots.length > 1 ? slots.sublist(1) : <LiveCardItem>[];

            if (isWide) {
              return Column(
                children: [
                  Padding(
                    padding: const EdgeInsets.fromLTRB(14, 4, 14, 6),
                    child: _buildDirectorToolbar(context),
                  ),
                  Expanded(
                    child:
                        (widget.controller.layout == MultiViewLayout.quad ||
                            subs.isEmpty)
                        ? GridView.builder(
                            padding: const EdgeInsets.all(14),
                            gridDelegate:
                                SliverGridDelegateWithFixedCrossAxisCount(
                                  crossAxisCount: slots.length == 1 ? 1 : 2,
                                  crossAxisSpacing: 12,
                                  mainAxisSpacing: 12,
                                  childAspectRatio: 16 / 9,
                                ),
                            itemCount: slots.length,
                            itemBuilder: (_, idx) {
                              final slot = slots[idx];
                              return _DirectorTile(
                                item: slot,
                                runtime: _runtimes[slot.roomKey],
                                isMain: widget.controller.isSlotAudioActive(
                                  idx,
                                ),
                                animate: widget.animateArtwork,
                                onRemove: slots.length > 1
                                    ? () => widget.controller.removeSlot(idx)
                                    : null,
                                onTap: () {
                                  widget.controller.selectAudioFocus(idx);
                                  widget.onPromoteNotify?.call(
                                    '已切换主声源：${slot.creatorName}',
                                  );
                                },
                              );
                            },
                          )
                        : Padding(
                            padding: const EdgeInsets.all(14),
                            child: Row(
                              children: [
                                Expanded(
                                  flex: 7,
                                  child: _DirectorTile(
                                    item: main,
                                    runtime: _runtimes[main.roomKey],
                                    isMain: widget.controller.isSlotAudioActive(
                                      0,
                                    ),
                                    animate: widget.animateArtwork,
                                    onTap: () =>
                                        widget.controller.selectAudioFocus(0),
                                  ),
                                ),
                                const SizedBox(width: 12),
                                Expanded(
                                  flex: 3,
                                  child: Column(
                                    children: [
                                      for (var i = 0; i < subs.length; i++) ...[
                                        if (i > 0) const SizedBox(height: 12),
                                        Expanded(
                                          child: _DirectorTile(
                                            item: subs[i],
                                            runtime: _runtimes[subs[i].roomKey],
                                            isMain: false,
                                            compact: true,
                                            animate: widget.animateArtwork,
                                            onRemove: () => widget.controller
                                                .removeSlot(i + 1),
                                            onTap: () {
                                              HapticFeedback.selectionClick();
                                              widget.controller
                                                  .promoteToPrimary(i + 1);
                                              widget.onPromoteNotify?.call(
                                                '已弹性切换主舞台：${subs[i].creatorName}',
                                              );
                                            },
                                          ),
                                        ),
                                      ],
                                    ],
                                  ),
                                ),
                              ],
                            ),
                          ),
                  ),
                ],
              );
            }

            // Android Portrait: 1 Large Audible Main Stage + Sub-Stage Grid
            return ListView(
              padding: const EdgeInsets.fromLTRB(16, 8, 16, 28),
              children: [
                _buildDirectorToolbar(context),
                const SizedBox(height: 12),
                SizedBox(
                  height: 238,
                  child: AnimatedSwitcher(
                    duration: const Duration(milliseconds: 240),
                    switchInCurve: Curves.easeOutCubic,
                    child: _DirectorTile(
                      key: ValueKey('main_${main.platformId}_${main.roomId}'),
                      item: main,
                      runtime: _runtimes[main.roomKey],
                      isMain: widget.controller.isSlotAudioActive(0),
                      animate: widget.animateArtwork,
                      onTap: () => widget.controller.selectAudioFocus(0),
                    ),
                  ),
                ),
                if (subs.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  GridView.builder(
                    shrinkWrap: true,
                    physics: const NeverScrollableScrollPhysics(),
                    gridDelegate:
                        const SliverGridDelegateWithFixedCrossAxisCount(
                          crossAxisCount: 2,
                          crossAxisSpacing: 12,
                          mainAxisSpacing: 12,
                          childAspectRatio: 1.08,
                        ),
                    itemCount: subs.length,
                    itemBuilder: (_, idx) {
                      final sub = subs[idx];
                      return _DirectorTile(
                        key: ValueKey('sub_${sub.platformId}_${sub.roomId}'),
                        item: sub,
                        runtime: _runtimes[sub.roomKey],
                        isMain: false,
                        compact: true,
                        animate: widget.animateArtwork,
                        onRemove: () => widget.controller.removeSlot(idx + 1),
                        onTap: () {
                          HapticFeedback.selectionClick();
                          widget.controller.promoteToPrimary(idx + 1);
                          widget.onPromoteNotify?.call(
                            '已弹性切换主舞台：${sub.creatorName}',
                          );
                        },
                      );
                    },
                  ),
                ],
                const SizedBox(height: 14),
                Container(
                  padding: const EdgeInsets.all(14),
                  decoration: BoxDecoration(
                    color: Colors.white.withValues(alpha: 0.06),
                    borderRadius: BorderRadius.circular(18),
                    border: Border.all(
                      color: Colors.white.withValues(alpha: 0.09),
                    ),
                  ),
                  child: Text(
                    '竖屏采用「1 主舞台出声 + 副机位静音同播」，硬解名额由 LRU 预算调度器自动保护主声源；轻点副机位即可无缝升为主舞台。',
                    style: TextStyle(
                      color: Colors.white.withValues(alpha: 0.68),
                      fontSize: 12,
                      height: 1.45,
                    ),
                  ),
                ),
              ],
            );
          },
        );
      },
    );
  }
}

/// Standalone route wrapper preserving backward-compatible constructor.
class MultiViewScreen extends StatefulWidget {
  const MultiViewScreen({
    super.key,
    required this.initialSlots,
    required this.availableRooms,
    this.client,
  });

  final List<LiveCardItem> initialSlots;
  final List<LiveCardItem> availableRooms;
  final PrismCoreClient? client;

  @override
  State<MultiViewScreen> createState() => _MultiViewScreenState();
}

class _MultiViewScreenState extends State<MultiViewScreen> {
  late final MultiViewController _controller;

  @override
  void initState() {
    super.initState();
    _controller = MultiViewController(initialSlots: widget.initialSlots);
  }

  @override
  void dispose() {
    _controller.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      backgroundColor: const Color(0xFF050507),
      appBar: AppBar(
        backgroundColor: const Color(0xFF050507),
        foregroundColor: Colors.white,
        title: ListenableBuilder(
          listenable: _controller,
          builder: (_, __) => Text(
            '多画面导播 · ${_controller.slots.length}/4',
            style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w700),
          ),
        ),
        actions: [
          ListenableBuilder(
            listenable: _controller,
            builder: (_, __) => IconButton(
              tooltip: _controller.allMuted ? '取消全部静音' : '全部静音',
              icon: Icon(
                _controller.allMuted
                    ? Icons.volume_off_rounded
                    : Icons.volume_up_rounded,
              ),
              onPressed: _controller.toggleAllMuted,
            ),
          ),
        ],
      ),
      body: SafeArea(
        child: MultiViewDirectorBody(
          controller: _controller,
          client: widget.client,
          availableRooms: widget.availableRooms,
        ),
      ),
    );
  }
}

class _DirectorTile extends StatelessWidget {
  const _DirectorTile({
    super.key,
    required this.item,
    required this.isMain,
    required this.onTap,
    this.runtime,
    this.onRemove,
    this.compact = false,
    this.animate = true,
  });

  final LiveCardItem item;
  final _DirectorSlotRuntime? runtime;
  final bool isMain;
  final VoidCallback onTap;
  final VoidCallback? onRemove;
  final bool compact;
  final bool animate;

  @override
  Widget build(BuildContext context) {
    final radius = isMain ? 28.0 : 22.0;
    final cover = item.resolvedCoverUrl;
    final rt = runtime;
    final showLiveVideo = rt?.engine != null && (rt?.firstFrameReady ?? false);
    final decodeBadge = rt?.engine != null
        ? (rt!.engine!.isUsingSoftwareDecoder ? '软解同播' : '60fps 硬解')
        : '60fps 硬解';

    return ExpressivePressable(
      onTap: onTap,
      pressedScale: 0.96,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(radius),
        child: Stack(
          fit: StackFit.expand,
          children: [
            if (rt?.engine != null)
              rt!.engine!.buildVideoView(
                context,
                item: item,
                activeLineLabel: item.specBadge,
              ),
            if (!showLiveVideo)
              if (cover != null && item.contentRating != ContentRating.nsfw)
                Image.network(
                  cover,
                  fit: BoxFit.cover,
                  frameBuilder: (_, child, frame, wasSync) =>
                      wasSync || frame != null
                      ? child
                      : CinemaStageArtwork(
                          scene: item.resolvedScene,
                          animate: animate,
                        ),
                  errorBuilder: (_, __, ___) => CinemaStageArtwork(
                    scene: item.resolvedScene,
                    animate: animate,
                  ),
                )
              else
                CinemaStageArtwork(scene: item.resolvedScene, animate: animate),
            DecoratedBox(
              decoration: BoxDecoration(
                gradient: LinearGradient(
                  begin: Alignment.topCenter,
                  end: Alignment.bottomCenter,
                  colors: [
                    Colors.black.withValues(alpha: 0.25),
                    Colors.black.withValues(alpha: showLiveVideo ? 0.55 : 0.78),
                  ],
                ),
              ),
            ),
            Positioned.fill(
              child: DecoratedBox(
                decoration: BoxDecoration(
                  borderRadius: BorderRadius.circular(radius),
                  border: Border.all(
                    color: isMain
                        ? Colors.white.withValues(alpha: 0.65)
                        : Colors.white.withValues(alpha: 0.14),
                    width: isMain ? 1.6 : 1.0,
                  ),
                ),
              ),
            ),
            Padding(
              padding: EdgeInsets.all(compact ? 12 : 16),
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Row(
                    mainAxisAlignment: MainAxisAlignment.spaceBetween,
                    children: [
                      Flexible(
                        child: Container(
                          padding: const EdgeInsets.symmetric(
                            horizontal: 10,
                            vertical: 4,
                          ),
                          decoration: BoxDecoration(
                            color: isMain
                                ? Colors.white
                                : Colors.black.withValues(alpha: 0.56),
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Text(
                            isMain ? '主声源 · ${item.creatorName}' : '静音机位',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              color: isMain ? Colors.black : Colors.white70,
                              fontSize: 11.5,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                      ),
                      Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          if (isMain)
                            Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 8,
                                vertical: 4,
                              ),
                              decoration: BoxDecoration(
                                color: Colors.black.withValues(alpha: 0.52),
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
                              ),
                              child: Text(
                                rt?.error ?? decodeBadge,
                                style: const TextStyle(
                                  color: Colors.white,
                                  fontSize: 11,
                                  fontWeight: FontWeight.w600,
                                  fontFeatures: PrismTheme.tabularFeatures,
                                ),
                              ),
                            )
                          else if (onRemove != null)
                            GestureDetector(
                              behavior: HitTestBehavior.opaque,
                              onTap: onRemove,
                              child: Semantics(
                                button: true,
                                label: '移除机位',
                                child: Container(
                                  width: 26,
                                  height: 26,
                                  alignment: Alignment.center,
                                  decoration: BoxDecoration(
                                    color: Colors.black.withValues(alpha: 0.52),
                                    shape: BoxShape.circle,
                                  ),
                                  child: const Icon(
                                    Icons.close_rounded,
                                    size: 14,
                                    color: Colors.white,
                                  ),
                                ),
                              ),
                            )
                          else
                            Container(
                              width: 26,
                              height: 26,
                              alignment: Alignment.center,
                              decoration: BoxDecoration(
                                color: Colors.black.withValues(alpha: 0.48),
                                shape: BoxShape.circle,
                              ),
                              child: const Icon(
                                Icons.north_east_rounded,
                                size: 14,
                                color: Colors.white,
                              ),
                            ),
                        ],
                      ),
                    ],
                  ),
                  Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        compact ? item.creatorName : item.title,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          color: Colors.white,
                          fontSize: compact ? 13 : 16,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        compact
                            ? item.title
                            : '${item.displayPlatform} · ${item.viewerLabel.isEmpty ? 'LIVE' : item.viewerLabel}',
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: const TextStyle(
                          color: Color(0xB8FFFFFF),
                          fontSize: 12,
                          fontFeatures: PrismTheme.tabularFeatures,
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
    );
  }
}

class _AddMultiViewSlotSheet extends StatefulWidget {
  const _AddMultiViewSlotSheet({
    required this.controller,
    required this.client,
    required this.candidates,
    required this.onAddedViaResolve,
    this.onPromoteNotify,
  });

  final MultiViewController controller;
  final PrismCoreClient? client;
  final List<LiveCardItem> candidates;
  final void Function(String platformId, String roomId) onAddedViaResolve;
  final ValueChanged<String>? onPromoteNotify;

  @override
  State<_AddMultiViewSlotSheet> createState() => _AddMultiViewSlotSheetState();
}

class _AddMultiViewSlotSheetState extends State<_AddMultiViewSlotSheet> {
  final _inputCtrl = TextEditingController();
  bool _searching = false;
  List<RoomSummary> _searchResults = const [];

  @override
  void dispose() {
    _inputCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final candidates = widget.candidates;
    return SafeArea(
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          10,
          0,
          10,
          MediaQuery.viewInsetsOf(context).bottom + 10,
        ),
        child: PrismOpticalSurface(
          color: const Color(0xFF14141A),
          radius: PrismTheme.sheetRadius,
          elevatedShadow: true,
          padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
          child: ConstrainedBox(
            constraints: BoxConstraints(
              maxHeight: MediaQuery.sizeOf(context).height * 0.68,
            ),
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
                Text(
                  '添加同屏导播机位（${widget.controller.slots.length}/4）',
                  style: const TextStyle(
                    color: Colors.white,
                    fontSize: 16.5,
                    fontWeight: FontWeight.w700,
                  ),
                ),
                const SizedBox(height: 10),
                Row(
                  children: [
                    Expanded(
                      child: TextField(
                        controller: _inputCtrl,
                        style: const TextStyle(
                          color: Colors.white,
                          fontSize: 13,
                        ),
                        decoration: InputDecoration(
                          hintText: '粘贴直播链接、platform:roomId 或输入主播关键词搜台',
                          hintStyle: const TextStyle(
                            color: Colors.white54,
                            fontSize: 12.5,
                          ),
                          filled: true,
                          fillColor: Colors.white.withValues(alpha: 0.08),
                          border: OutlineInputBorder(
                            borderRadius: BorderRadius.circular(16),
                            borderSide: BorderSide.none,
                          ),
                        ),
                      ),
                    ),
                    const SizedBox(width: 8),
                    ExpressivePressable(
                      onTap: () async {
                        final raw = _inputCtrl.text.trim();
                        if (raw.isEmpty) return;
                        final c = widget.client;
                        final resolved = await c?.resolveLiveInput(raw);
                        if (!context.mounted) return;
                        if (resolved == null) {
                          if (c == null) {
                            widget.onPromoteNotify?.call('未能识别该链接或房间标识');
                            return;
                          }
                          setState(() => _searching = true);
                          try {
                            final page = await c.searchAllPlatforms(
                              raw,
                              includePrivate: false,
                            );
                            if (!mounted) return;
                            setState(() {
                              _searching = false;
                              _searchResults = page.rooms;
                            });
                            if (page.rooms.isEmpty) {
                              widget.onPromoteNotify?.call('全网未搜到匹配「$raw」的房间');
                            }
                          } on Object catch (e) {
                            if (!mounted) return;
                            setState(() => _searching = false);
                            widget.onPromoteNotify?.call('搜索失败：$e');
                          }
                          return;
                        }
                        final added = widget.controller.addSlot(
                          LiveCardItem(
                            platformId: resolved.platformId,
                            roomId: resolved.roomId,
                            platformLabel: resolved.platformId.toUpperCase(),
                            title: '${resolved.platformId}:${resolved.roomId}',
                            creatorName: resolved.roomId,
                            domain: ContentDomainKind.custom,
                            aspect: AspectProfile.landscape16x9,
                            isFollowed: false,
                          ),
                        );
                        Navigator.of(context).pop();
                        if (added) {
                          widget.onAddedViaResolve(
                            resolved.platformId,
                            resolved.roomId,
                          );
                        }
                        widget.onPromoteNotify?.call(
                          added ? '已添加同屏机位' : '机位已存在或已达 4 路上限',
                        );
                      },
                      child: Container(
                        height: 44,
                        padding: const EdgeInsets.symmetric(horizontal: 14),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: Colors.white,
                          borderRadius: BorderRadius.circular(16),
                        ),
                        child: Text(
                          _searching ? '检索…' : '直达/搜台',
                          style: const TextStyle(
                            color: Colors.black,
                            fontSize: 12.5,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
                if (_searchResults.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  const Text(
                    '全网搜索结果（轻点即上墙）',
                    style: TextStyle(
                      color: Colors.white70,
                      fontSize: 12,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 8),
                  Flexible(
                    child: ListView.separated(
                      shrinkWrap: true,
                      itemCount: _searchResults.length,
                      separatorBuilder: (_, __) => const SizedBox(height: 8),
                      itemBuilder: (_, idx) {
                        final r = _searchResults[idx];
                        return ExpressivePressable(
                          pressedScale: 0.98,
                          onTap: () {
                            final ok = widget.controller.addSlot(
                              LiveCardItem(
                                platformId: r.platformId,
                                roomId: r.roomId,
                                platformLabel: r.platformId.toUpperCase(),
                                title: r.title,
                                creatorName: r.creatorName,
                                coverUrl: r.coverUrl,
                                isLive: r.isLive,
                                domain: r.domain,
                                aspect: r.aspect,
                                contentRating: r.contentRating,
                                isFollowed: false,
                              ),
                            );
                            Navigator.of(context).pop();
                            widget.onPromoteNotify?.call(
                              ok
                                  ? '已从全网搜索上墙：${r.creatorName}'
                                  : '机位已存在或已满（最多 4 路）',
                            );
                          },
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 10,
                            ),
                            decoration: BoxDecoration(
                              color: Colors.white.withValues(alpha: 0.09),
                              borderRadius: BorderRadius.circular(14),
                            ),
                            child: Row(
                              children: [
                                Expanded(
                                  child: Column(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.start,
                                    children: [
                                      Text(
                                        r.title,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: const TextStyle(
                                          color: Colors.white,
                                          fontSize: 13,
                                          fontWeight: FontWeight.w600,
                                        ),
                                      ),
                                      const SizedBox(height: 2),
                                      Text(
                                        '${r.creatorName} · ${r.platformId.toUpperCase()}${r.isLive ? " · LIVE" : ""}',
                                        style: const TextStyle(
                                          color: Colors.white60,
                                          fontSize: 11.5,
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                                const Icon(
                                  Icons.add_circle_outline_rounded,
                                  color: Colors.white,
                                  size: 19,
                                ),
                              ],
                            ),
                          ),
                        );
                      },
                    ),
                  ),
                ] else if (candidates.isNotEmpty) ...[
                  const SizedBox(height: 12),
                  const Text(
                    '从当前在播队列选择',
                    style: TextStyle(
                      color: Colors.white70,
                      fontSize: 12,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  const SizedBox(height: 8),
                  Flexible(
                    child: ListView.separated(
                      shrinkWrap: true,
                      itemCount: candidates.length,
                      separatorBuilder: (_, __) => const SizedBox(height: 8),
                      itemBuilder: (_, idx) {
                        final room = candidates[idx];
                        return ExpressivePressable(
                          pressedScale: 0.98,
                          onTap: () {
                            final ok = widget.controller.addSlot(room);
                            Navigator.of(context).pop();
                            widget.onPromoteNotify?.call(
                              ok
                                  ? '已加入副机位：${room.creatorName}'
                                  : '机位已满（最多 4 路同屏）',
                            );
                          },
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 10,
                            ),
                            decoration: BoxDecoration(
                              color: Colors.white.withValues(alpha: 0.07),
                              borderRadius: BorderRadius.circular(14),
                            ),
                            child: Row(
                              children: [
                                Expanded(
                                  child: Column(
                                    crossAxisAlignment:
                                        CrossAxisAlignment.start,
                                    children: [
                                      Text(
                                        room.title,
                                        maxLines: 1,
                                        overflow: TextOverflow.ellipsis,
                                        style: const TextStyle(
                                          color: Colors.white,
                                          fontSize: 13,
                                          fontWeight: FontWeight.w600,
                                        ),
                                      ),
                                      const SizedBox(height: 2),
                                      Text(
                                        '${room.creatorName} · ${room.displayPlatform}',
                                        style: const TextStyle(
                                          color: Colors.white60,
                                          fontSize: 11.5,
                                        ),
                                      ),
                                    ],
                                  ),
                                ),
                                const Icon(
                                  Icons.add_circle_outline_rounded,
                                  color: Colors.white,
                                  size: 18,
                                ),
                              ],
                            ),
                          ),
                        );
                      },
                    ),
                  ),
                ],
              ],
            ),
          ),
        ),
      ),
    );
  }
}

class _MultiViewPresetsSheet extends StatefulWidget {
  const _MultiViewPresetsSheet({
    required this.controller,
    required this.initialPreferences,
    required this.onApplyPreset,
    this.onUiPreferencesChanged,
    this.onPromoteNotify,
  });

  final MultiViewController controller;
  final PrismUiPreferences initialPreferences;
  final ValueChanged<PrismUiPreferences>? onUiPreferencesChanged;
  final ValueChanged<MultiViewPreset> onApplyPreset;
  final ValueChanged<String>? onPromoteNotify;

  @override
  State<_MultiViewPresetsSheet> createState() => _MultiViewPresetsSheetState();
}

class _MultiViewPresetsSheetState extends State<_MultiViewPresetsSheet> {
  late final TextEditingController _nameCtrl;
  late List<MultiViewPreset> _presets;

  @override
  void initState() {
    super.initState();
    _presets = [...widget.initialPreferences.multiViewPresets];
    _nameCtrl = TextEditingController(text: '导播组合 ${_presets.length + 1}');
  }

  @override
  void dispose() {
    _nameCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final curSlots = widget.controller.slots;
    return SafeArea(
      child: Padding(
        padding: EdgeInsets.fromLTRB(
          12,
          0,
          12,
          MediaQuery.viewInsetsOf(context).bottom + 12,
        ),
        child: PrismOpticalSurface(
          color: const Color(0xFF14141A),
          radius: PrismTheme.sheetRadius,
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
                    '导播台组合预设',
                    style: TextStyle(
                      color: Colors.white,
                      fontSize: 16,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  const SizedBox(height: 10),
                  if (curSlots.isNotEmpty &&
                      widget.onUiPreferencesChanged != null) ...[
                    Row(
                      children: [
                        Expanded(
                          child: TextField(
                            controller: _nameCtrl,
                            style: const TextStyle(
                              color: Colors.white,
                              fontSize: 13,
                            ),
                            decoration: InputDecoration(
                              hintText: '输入预设名称（如：LPL 多视角）',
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
                            final name = _nameCtrl.text.trim().isEmpty
                                ? '导播组合'
                                : _nameCtrl.text.trim();
                            final preset = MultiViewPreset(
                              name: name,
                              slots: [
                                for (final s in curSlots)
                                  MultiViewSlotPreset(
                                    platformId: s.platformId,
                                    roomId: s.roomId,
                                    title: s.title,
                                    creatorName: s.creatorName,
                                    coverUrl: s.coverUrl,
                                    streamUrl: s.streamUrl,
                                  ),
                              ],
                            );
                            final updated = [
                              preset,
                              ..._presets.where((p) => p.name != name),
                            ];
                            widget.onUiPreferencesChanged!(
                              widget.initialPreferences.copyWith(
                                multiViewPresets: updated,
                              ),
                            );
                            Navigator.of(context).pop();
                            widget.onPromoteNotify?.call(
                              '已保存导播预设：$name（${curSlots.length} 机位）',
                            );
                          },
                          child: Container(
                            height: 42,
                            padding: const EdgeInsets.symmetric(horizontal: 14),
                            alignment: Alignment.center,
                            decoration: BoxDecoration(
                              color: Colors.white,
                              borderRadius: BorderRadius.circular(14),
                            ),
                            child: const Text(
                              '保存当前',
                              style: TextStyle(
                                color: Colors.black,
                                fontSize: 12.5,
                                fontWeight: FontWeight.w700,
                              ),
                            ),
                          ),
                        ),
                      ],
                    ),
                    const SizedBox(height: 12),
                  ],
                  if (_presets.isEmpty)
                    const Padding(
                      padding: EdgeInsets.symmetric(vertical: 12),
                      child: Text(
                        '暂无已保存的导播预设。配好同屏机位后可一键保存以便下次秒开。',
                        style: TextStyle(color: Colors.white60, fontSize: 12.5),
                      ),
                    )
                  else
                    ConstrainedBox(
                      constraints: const BoxConstraints(maxHeight: 240),
                      child: ListView.separated(
                        shrinkWrap: true,
                        itemCount: _presets.length,
                        separatorBuilder: (_, __) => const SizedBox(height: 8),
                        itemBuilder: (_, idx) {
                          final pItem = _presets[idx];
                          return Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 10,
                            ),
                            decoration: BoxDecoration(
                              color: Colors.white.withValues(alpha: 0.08),
                              borderRadius: BorderRadius.circular(14),
                            ),
                            child: Row(
                              children: [
                                Expanded(
                                  child: GestureDetector(
                                    behavior: HitTestBehavior.opaque,
                                    onTap: () {
                                      Navigator.of(context).pop();
                                      widget.onApplyPreset(pItem);
                                    },
                                    child: Column(
                                      crossAxisAlignment:
                                          CrossAxisAlignment.start,
                                      children: [
                                        Text(
                                          pItem.name,
                                          style: const TextStyle(
                                            color: Colors.white,
                                            fontSize: 13.5,
                                            fontWeight: FontWeight.w700,
                                          ),
                                        ),
                                        const SizedBox(height: 2),
                                        Text(
                                          '${pItem.slots.length} 路机位 · ${pItem.slots.map((s) => s.creatorName).join(" / ")}',
                                          maxLines: 1,
                                          overflow: TextOverflow.ellipsis,
                                          style: const TextStyle(
                                            color: Colors.white60,
                                            fontSize: 11.5,
                                          ),
                                        ),
                                      ],
                                    ),
                                  ),
                                ),
                                if (widget.onUiPreferencesChanged != null)
                                  IconButton(
                                    visualDensity: VisualDensity.compact,
                                    icon: const Icon(
                                      Icons.delete_outline_rounded,
                                      color: Colors.white60,
                                      size: 18,
                                    ),
                                    onPressed: () {
                                      final next = [..._presets]..removeAt(idx);
                                      setState(() => _presets = next);
                                      widget.onUiPreferencesChanged!(
                                        widget.initialPreferences.copyWith(
                                          multiViewPresets: next,
                                        ),
                                      );
                                    },
                                  ),
                              ],
                            ),
                          );
                        },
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
}
