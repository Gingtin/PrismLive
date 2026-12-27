import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../bridge/prism_core_client.dart';
import '../models/prism_models.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';

class ChannelEpgItem {
  const ChannelEpgItem({
    required this.id,
    required this.name,
    required this.group,
    required this.nowTitle,
    required this.nextTitle,
    required this.progress,
    this.tvgId,
    this.logoUrl,
    this.streamUrl,
    this.hasLiveEpg = false,
    this.contentRating = ContentRating.general,
  });

  final String id;
  final String name;
  final String group;
  final String nowTitle;
  final String nextTitle;
  final double progress;
  final String? tvgId;
  final String? logoUrl;
  final String? streamUrl;
  final bool hasLiveEpg;
  final ContentRating contentRating;
}

/// Optical IPTV & XMLTV EPG guide backed by `PrismCoreClient` subscriptions
/// (`list/upsert/deleteIptvSubscription`, SSRF-guarded `fetchIptvM3u` with
/// ETag `304` cache preservation, and SSRF-guarded `fetchIptvEpg` `.xml`/`.xml.gz`).
class ChannelsScreen extends StatefulWidget {
  const ChannelsScreen({
    super.key,
    required this.policy,
    required this.isTvMode,
    required this.onOpenChannel,
    required this.onOpenSettings,
    this.client,
    this.onNotify,
    this.favoriteUrls = const [],
    this.onToggleFavoriteUrl,
  });

  final ContentFilterPolicy policy;
  final bool isTvMode;
  final ValueChanged<LiveCardItem> onOpenChannel;
  final VoidCallback onOpenSettings;
  final PrismCoreClient? client;
  final ValueChanged<String>? onNotify;
  final List<String> favoriteUrls;
  final ValueChanged<String>? onToggleFavoriteUrl;

  @override
  State<ChannelsScreen> createState() => _ChannelsScreenState();
}

class _ChannelsScreenState extends State<ChannelsScreen> {
  final TextEditingController _searchCtrl = TextEditingController();
  String _selectedGroup = '全部';
  String _searchKeyword = '';
  String? _activeSubId;
  List<IptvSubscriptionDto> _subs = const [];
  List<ChannelEpgItem> _channels = const [];

  final Map<String, String> _etagBySubId = {};
  final Map<String, List<IptvChannelDto>> _rawChannelsBySubId = {};

  bool _loading = false;
  bool _epgLoading = false;
  String? _error;
  String? _errorCode;

  @override
  void initState() {
    super.initState();
    _loadSubscriptions();
  }

  @override
  void dispose() {
    _searchCtrl.dispose();
    super.dispose();
  }

  static int _xmltvKeyFromDateTime(DateTime dt) {
    String two(int n) => n.toString().padLeft(2, '0');
    final s =
        '${dt.year.toString().padLeft(4, '0')}'
        '${two(dt.month)}${two(dt.day)}'
        '${two(dt.hour)}${two(dt.minute)}${two(dt.second)}';
    return int.tryParse(s) ?? 0;
  }

  static DateTime? _dateTimeFromXmltvKey(int key) {
    final s = key.toString();
    if (s.length < 14) return null;
    final yr = int.tryParse(s.substring(0, 4));
    final mo = int.tryParse(s.substring(4, 6));
    final dy = int.tryParse(s.substring(6, 8));
    final hr = int.tryParse(s.substring(8, 10));
    final mn = int.tryParse(s.substring(10, 12));
    final sc = int.tryParse(s.substring(12, 14));
    if (yr == null ||
        mo == null ||
        dy == null ||
        hr == null ||
        mn == null ||
        sc == null) {
      return null;
    }
    return DateTime(yr, mo, dy, hr, mn, sc);
  }

  static double _computeProgrammeProgress(EpgProgrammeDto? prog, DateTime now) {
    if (prog == null) return 0.0;
    final start = _dateTimeFromXmltvKey(prog.startKey);
    final stop = _dateTimeFromXmltvKey(prog.stopKey);
    if (start == null || stop == null) return 0.0;
    final totalMs = stop.difference(start).inMilliseconds;
    if (totalMs <= 0) return 0.0;
    final elapsedMs = now.difference(start).inMilliseconds;
    return (elapsedMs / totalMs).clamp(0.0, 1.0);
  }

  Future<void> _loadSubscriptions() async {
    final c = widget.client;
    if (c == null) return;
    setState(() {
      _loading = true;
      _error = null;
      _errorCode = null;
    });
    try {
      final subs = await c.listIptvSubscriptions(
        policy: widget.policy,
        isTvMode: widget.isTvMode,
      );
      if (!mounted) return;
      setState(() => _subs = subs);
      if (subs.isNotEmpty) {
        final target = subs.firstWhere(
          (s) => s.id == _activeSubId,
          orElse: () => subs.first,
        );
        await _fetchM3uAndEpg(target);
      } else {
        setState(() {
          _activeSubId = null;
          _channels = const [];
          _loading = false;
        });
      }
    } on AppErrorDto catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _errorCode = e.code;
        _error = e.detail;
      });
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _errorCode = 'io';
        _error = e.toString();
      });
    }
  }

  Future<void> _fetchM3uAndEpg(
    IptvSubscriptionDto sub, {
    bool forceRefresh = false,
  }) async {
    final c = widget.client;
    if (c == null) return;
    setState(() {
      _activeSubId = sub.id;
      _selectedGroup = '全部';
      _loading = true;
      _error = null;
      _errorCode = null;
    });

    try {
      final prevEtag = forceRefresh ? null : _etagBySubId[sub.id];
      final res = await c.fetchIptvM3u(
        sub.m3uUrl,
        etag: prevEtag,
        policy: widget.policy,
        isTvMode: widget.isTvMode,
        requestId: 'iptv_fetch_${sub.id}',
      );
      if (!mounted || _activeSubId != sub.id) return;

      List<IptvChannelDto> rawChannels;
      if (res.notModified && _rawChannelsBySubId.containsKey(sub.id)) {
        rawChannels = _rawChannelsBySubId[sub.id]!;
      } else {
        rawChannels = res.channels;
        _rawChannelsBySubId[sub.id] = rawChannels;
        if (res.etag != null && res.etag!.isNotEmpty) {
          _etagBySubId[sub.id] = res.etag!;
        }
      }

      var effectiveSub = sub;
      if (effectiveSub.epgUrl.trim().isEmpty && res.epgUrls.isNotEmpty) {
        final discoveredEpg = res.epgUrls.first.trim();
        if (discoveredEpg.isNotEmpty) {
          effectiveSub = IptvSubscriptionDto(
            id: sub.id,
            name: sub.name,
            m3uUrl: sub.m3uUrl,
            epgUrl: discoveredEpg,
            contentRating: sub.contentRating,
            updatedAtMs: DateTime.now().millisecondsSinceEpoch,
          );
          _subs = _subs
              .map((s) => s.id == effectiveSub.id ? effectiveSub : s)
              .toList();
          unawaited(c.upsertIptvSubscription(effectiveSub));
          widget.onNotify?.call('已从 M3U 头部自动识别并绑定 EPG 节目单');
        }
      }

      final hasEpg = effectiveSub.epgUrl.trim().isNotEmpty;
      final baseItems = rawChannels
          .map(
            (ch) => ChannelEpgItem(
              id: ch.id,
              name: ch.name,
              group: ch.group.isEmpty ? '默认分组' : ch.group,
              nowTitle: hasEpg ? '正在同步节目单…' : effectiveSub.name,
              nextTitle: '点击直连原画流',
              progress: 0.0,
              tvgId: ch.tvgId,
              logoUrl: ch.logoUrl,
              streamUrl: ch.streamUrl,
              contentRating: ch.contentRating,
            ),
          )
          .toList();

      setState(() {
        _channels = baseItems;
        _loading = false;
      });

      if (hasEpg && rawChannels.isNotEmpty) {
        unawaited(_hydrateXmltvEpg(effectiveSub, rawChannels));
      }
    } on AppErrorDto catch (e) {
      if (!mounted || _activeSubId != sub.id) return;
      setState(() {
        _loading = false;
        _errorCode = e.code;
        _error = e.detail;
      });
    } on Object catch (e) {
      if (!mounted || _activeSubId != sub.id) return;
      setState(() {
        _loading = false;
        _errorCode = 'io';
        _error = e.toString();
      });
    }
  }

  Future<void> _hydrateXmltvEpg(
    IptvSubscriptionDto sub,
    List<IptvChannelDto> rawChannels,
  ) async {
    final c = widget.client;
    if (c == null) return;
    setState(() => _epgLoading = true);
    try {
      final now = DateTime.now();
      final nowKey = _xmltvKeyFromDateTime(now);
      final queryIds = <String>{};
      for (final ch in rawChannels) {
        final tid = ch.tvgId?.trim() ?? '';
        if (tid.isNotEmpty) queryIds.add(tid);
        if (ch.name.trim().isNotEmpty) queryIds.add(ch.name.trim());
        if (ch.id.trim().isNotEmpty) queryIds.add(ch.id.trim());
      }
      final allKeys = queryIds.toList();
      final entries = <EpgNowNextEntryDto>[];
      const batchSize = 500;
      if (allKeys.isEmpty) {
        final res = await c.fetchIptvEpg(
          sub.epgUrl.trim(),
          const [],
          nowKey,
          requestId: 'iptv_epg_${sub.id}',
        );
        entries.addAll(res);
      } else {
        for (var offset = 0; offset < allKeys.length; offset += batchSize) {
          final end = (offset + batchSize) < allKeys.length
              ? (offset + batchSize)
              : allKeys.length;
          final chunk = allKeys.sublist(offset, end);
          final batchRes = await c.fetchIptvEpg(
            sub.epgUrl.trim(),
            chunk,
            nowKey,
            requestId: 'iptv_epg_${sub.id}_$offset',
          );
          entries.addAll(batchRes);
          if (!mounted || _activeSubId != sub.id) return;
        }
      }
      if (!mounted || _activeSubId != sub.id) return;

      final byId = <String, EpgNowNextEntryDto>{
        for (final e in entries) e.channelId.toLowerCase(): e,
      };
      setState(() {
        _epgLoading = false;
        _channels = _channels.map((ch) {
          final match =
              (ch.tvgId != null ? byId[ch.tvgId!.toLowerCase()] : null) ??
              byId[ch.name.toLowerCase()] ??
              byId[ch.id.toLowerCase()];
          if (match == null || (match.now == null && match.next == null)) {
            return ChannelEpgItem(
              id: ch.id,
              name: ch.name,
              group: ch.group,
              nowTitle: sub.name,
              nextTitle: '暂无当前时段节目单',
              progress: 0.0,
              tvgId: ch.tvgId,
              logoUrl: ch.logoUrl,
              streamUrl: ch.streamUrl,
              contentRating: ch.contentRating,
            );
          }
          return ChannelEpgItem(
            id: ch.id,
            name: ch.name,
            group: ch.group,
            nowTitle: match.now?.title ?? '节目间隙',
            nextTitle: match.next != null
                ? '稍后：${match.next!.title}'
                : '后续节目待更新',
            progress: _computeProgrammeProgress(match.now, now),
            tvgId: ch.tvgId,
            logoUrl: ch.logoUrl,
            streamUrl: ch.streamUrl,
            hasLiveEpg: match.now != null,
            contentRating: ch.contentRating,
          );
        }).toList();
      });
    } on Object catch (e) {
      if (!mounted || _activeSubId != sub.id) return;
      setState(() {
        _epgLoading = false;
        _channels = _channels
            .map(
              (ch) => ChannelEpgItem(
                id: ch.id,
                name: ch.name,
                group: ch.group,
                nowTitle: sub.name,
                nextTitle: 'EPG 拉取失败，可直接播放',
                progress: 0.0,
                tvgId: ch.tvgId,
                logoUrl: ch.logoUrl,
                streamUrl: ch.streamUrl,
                contentRating: ch.contentRating,
              ),
            )
            .toList();
      });
      widget.onNotify?.call('EPG 节目单加载异常：${e is AppErrorDto ? e.detail : e}');
    }
  }

  Future<void> _openAddSubDialog() async {
    final result = await showDialog<({String name, String url, String epgUrl})>(
      context: context,
      builder: (_) => const _AddIptvSubDialog(),
    );
    if (result == null) return;
    final url = result.url.trim();
    if (url.isEmpty) {
      widget.onNotify?.call('请输入有效的 M3U 订阅链接');
      return;
    }
    final name = result.name.trim().isEmpty ? '自定义订阅' : result.name.trim();
    final epgUrl = result.epgUrl.trim();
    final now = DateTime.now().millisecondsSinceEpoch;
    final sub = IptvSubscriptionDto(
      id: 'iptv_$now',
      name: name,
      m3uUrl: url,
      epgUrl: epgUrl,
      updatedAtMs: now,
    );
    final c = widget.client;
    if (c != null) {
      try {
        await c.upsertIptvSubscription(sub);
        _activeSubId = sub.id;
        widget.onNotify?.call('已保存订阅：$name');
        await _loadSubscriptions();
      } on AppErrorDto catch (e) {
        if (!mounted) return;
        setState(() {
          _errorCode = e.code;
          _error = e.detail;
        });
        widget.onNotify?.call('保存订阅失败：${e.detail}');
      } on Object catch (e) {
        if (!mounted) return;
        setState(() {
          _errorCode = 'io';
          _error = e.toString();
        });
        widget.onNotify?.call('保存订阅失败：$e');
      }
    }
  }

  IptvSubscriptionDto? get _activeSub {
    if (_subs.isEmpty) return null;
    return _subs.firstWhere(
      (s) => s.id == _activeSubId,
      orElse: () => _subs.first,
    );
  }

  Set<String> get _favoriteSet => widget.favoriteUrls.toSet();

  List<String> get _groups {
    final favs = _favoriteSet;
    final set = <String>{'全部'};
    if (favs.isNotEmpty || _selectedGroup == '★ 收藏') {
      set.add('★ 收藏');
    }
    for (final ch in _channels) {
      set.add(ch.group);
    }
    return set.toList();
  }

  List<ChannelEpgItem> get _visibleChannels {
    final kw = _searchKeyword.trim().toLowerCase();
    final favs = _favoriteSet;
    return _channels.where((ch) {
      if (!widget.policy.allows(ch.contentRating, isTvMode: widget.isTvMode)) {
        return false;
      }
      if (_selectedGroup == '★ 收藏') {
        if (!favs.contains(ch.streamUrl)) return false;
      } else if (_selectedGroup != '全部' && ch.group != _selectedGroup) {
        return false;
      }
      if (kw.isNotEmpty) {
        return ch.name.toLowerCase().contains(kw) ||
            ch.group.toLowerCase().contains(kw) ||
            ch.nowTitle.toLowerCase().contains(kw);
      }
      return true;
    }).toList();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final channels = _visibleChannels;
    final activeSub = _activeSub;

    return Material(
      color: p.canvas,
      child: RefreshIndicator(
        color: p.pillActiveFg,
        backgroundColor: p.pillActiveBg,
        onRefresh: () async {
          if (activeSub != null) {
            await _fetchM3uAndEpg(activeSub, forceRefresh: true);
          } else {
            await _loadSubscriptions();
          }
        },
        child: ListView(
          key: const PageStorageKey<String>('channels_v3_scroll'),
          physics: const AlwaysScrollableScrollPhysics(),
          padding: const EdgeInsets.fromLTRB(16, 16, 16, 140),
          children: [
            Row(
              mainAxisAlignment: MainAxisAlignment.spaceBetween,
              children: [
                Expanded(
                  child: Row(
                    children: [
                      Flexible(
                        child: Text(
                          '电视频道 · EPG',
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: Theme.of(context).textTheme.headlineMedium,
                        ),
                      ),
                      if (_epgLoading) ...[
                        const SizedBox(width: 10),
                        SizedBox(
                          width: 14,
                          height: 14,
                          child: CircularProgressIndicator(
                            strokeWidth: 1.8,
                            color: p.textMuted,
                          ),
                        ),
                      ],
                    ],
                  ),
                ),
                ExpressivePressable(
                  pressedScale: 0.92,
                  onTap: _openAddSubDialog,
                  child: Container(
                    height: 34,
                    padding: const EdgeInsets.symmetric(horizontal: 12),
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: p.pillActiveBg,
                      borderRadius: BorderRadius.circular(
                        PrismTheme.pillRadius,
                      ),
                    ),
                    child: Text(
                      '添加源',
                      style: TextStyle(
                        color: p.pillActiveFg,
                        fontSize: 12,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                ),
              ],
            ),
            if (_subs.isNotEmpty) ...[
              const SizedBox(height: 12),
              SingleChildScrollView(
                scrollDirection: Axis.horizontal,
                child: Row(
                  children: [
                    for (final s in _subs) ...[
                      Builder(
                        builder: (_) {
                          final isSelected = s.id == activeSub?.id;
                          return ExpressivePressable(
                            onTap: () => _fetchM3uAndEpg(s),
                            child: Container(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 12,
                                vertical: 6,
                              ),
                              decoration: BoxDecoration(
                                color: isSelected
                                    ? p.pillActiveBg
                                    : p.pillIdleBg,
                                borderRadius: BorderRadius.circular(
                                  PrismTheme.pillRadius,
                                ),
                                border: Border.all(
                                  color: isSelected
                                      ? p.pillActiveBg
                                      : p.specularBorder,
                                ),
                              ),
                              child: Row(
                                mainAxisSize: MainAxisSize.min,
                                children: [
                                  Text(
                                    s.name,
                                    style: TextStyle(
                                      color: isSelected
                                          ? p.pillActiveFg
                                          : p.textPrimary,
                                      fontSize: 12,
                                      fontWeight: FontWeight.w700,
                                    ),
                                  ),
                                  const SizedBox(width: 6),
                                  GestureDetector(
                                    onTap: () async {
                                      _etagBySubId.remove(s.id);
                                      _rawChannelsBySubId.remove(s.id);
                                      await widget.client
                                          ?.deleteIptvSubscription(s.id);
                                      await _loadSubscriptions();
                                    },
                                    child: Icon(
                                      Icons.close_rounded,
                                      size: 14,
                                      color: isSelected
                                          ? p.pillActiveFg
                                          : p.textMuted,
                                    ),
                                  ),
                                ],
                              ),
                            ),
                          );
                        },
                      ),
                      const SizedBox(width: 8),
                    ],
                  ],
                ),
              ),
            ],
            if (_channels.isNotEmpty) ...[
              const SizedBox(height: 12),
              TextField(
                controller: _searchCtrl,
                onChanged: (v) => setState(() => _searchKeyword = v),
                style: TextStyle(color: p.textPrimary, fontSize: 13),
                decoration: InputDecoration(
                  hintText: '搜索频道名称、分组或正在播出节目…',
                  hintStyle: TextStyle(color: p.textMuted, fontSize: 12.5),
                  prefixIcon: Icon(
                    Icons.search_rounded,
                    size: 18,
                    color: p.textMuted,
                  ),
                  suffixIcon: _searchKeyword.isNotEmpty
                      ? IconButton(
                          icon: Icon(
                            Icons.clear_rounded,
                            size: 16,
                            color: p.textMuted,
                          ),
                          onPressed: () {
                            _searchCtrl.clear();
                            setState(() => _searchKeyword = '');
                          },
                        )
                      : null,
                  isDense: true,
                  filled: true,
                  fillColor: p.pillIdleBg,
                  border: OutlineInputBorder(
                    borderRadius: BorderRadius.circular(16),
                    borderSide: BorderSide.none,
                  ),
                ),
              ),
              const SizedBox(height: 10),
              SingleChildScrollView(
                scrollDirection: Axis.horizontal,
                child: Row(
                  children: [
                    for (final g in _groups) ...[
                      ExpressivePressable(
                        pressedScale: 0.94,
                        onTap: () => setState(() => _selectedGroup = g),
                        child: Container(
                          height: 32,
                          padding: const EdgeInsets.symmetric(horizontal: 14),
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: g == _selectedGroup
                                ? p.pillActiveBg
                                : p.pillIdleBg,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
                          ),
                          child: Text(
                            g,
                            style: TextStyle(
                              color: g == _selectedGroup
                                  ? p.pillActiveFg
                                  : p.pillIdleFg,
                              fontSize: 12,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                        ),
                      ),
                      const SizedBox(width: 8),
                    ],
                  ],
                ),
              ),
            ],
            const SizedBox(height: 16),
            if (_loading)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 40),
                child: Center(
                  child: CircularProgressIndicator(
                    strokeWidth: 2,
                    color: p.textPrimary,
                  ),
                ),
              )
            else if (_error != null)
              PrismOpticalSurface(
                padding: const EdgeInsets.all(20),
                child: Column(
                  children: [
                    Icon(
                      _errorCode == 'security_policy'
                          ? Icons.shield_outlined
                          : Icons.error_outline_rounded,
                      size: 28,
                      color: p.warnAmber,
                    ),
                    const SizedBox(height: 8),
                    Text(
                      _errorCode == 'security_policy'
                          ? '订阅地址被 SSRF 安全策略拦截'
                          : '订阅拉取失败',
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 14.5,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                    const SizedBox(height: 4),
                    Text(
                      _error!,
                      textAlign: TextAlign.center,
                      style: TextStyle(color: p.textMuted, fontSize: 12),
                    ),
                    const SizedBox(height: 14),
                    ExpressivePressable(
                      onTap: () {
                        if (activeSub != null) {
                          unawaited(
                            _fetchM3uAndEpg(activeSub, forceRefresh: true),
                          );
                        } else {
                          unawaited(_loadSubscriptions());
                        }
                      },
                      child: Container(
                        height: 36,
                        padding: const EdgeInsets.symmetric(horizontal: 18),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: p.pillActiveBg,
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
                        ),
                        child: Text(
                          '重试',
                          style: TextStyle(
                            color: p.pillActiveFg,
                            fontSize: 12.5,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                      ),
                    ),
                  ],
                ),
              )
            else if (channels.isEmpty)
              PrismOpticalSurface(
                padding: const EdgeInsets.all(24),
                child: Column(
                  children: [
                    Icon(Icons.live_tv_rounded, size: 34, color: p.textMuted),
                    const SizedBox(height: 10),
                    Text(
                      _subs.isEmpty
                          ? '尚未配置 IPTV 订阅源'
                          : (_searchKeyword.isNotEmpty
                                ? '未找到匹配「$_searchKeyword」的频道'
                                : (widget.isTvMode
                                      ? '客厅电视安全锁已隐藏私密订阅'
                                      : '当前分组暂无可播频道')),
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 15,
                        fontWeight: FontWeight.w600,
                      ),
                    ),
                    const SizedBox(height: 6),
                    Text(
                      '点击右上角「添加源」输入公网 HTTPS M3U 与可选 XMLTV EPG 地址，Rust 引擎将自动校验 SSRF 并同步实时节目单。',
                      textAlign: TextAlign.center,
                      style: TextStyle(color: p.textMuted, fontSize: 12.5),
                    ),
                  ],
                ),
              )
            else
              for (final ch in channels) ...[
                ExpressivePressable(
                  onTap: () => widget.onOpenChannel(
                    LiveCardItem(
                      platformId: 'iptv',
                      roomId: ch.id,
                      title: ch.name,
                      creatorName: ch.group,
                      domain: ContentDomainKind.liveTv,
                      aspect: AspectProfile.landscape16x9,
                      contentRating: ch.contentRating,
                      platformLabel: 'IPTV',
                      coverUrl: ch.logoUrl,
                      streamUrl: ch.streamUrl,
                      isFollowed: false,
                    ),
                  ),
                  child: PrismOpticalSurface(
                    padding: const EdgeInsets.all(14),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Row(
                          children: [
                            Container(
                              width: 44,
                              height: 44,
                              alignment: Alignment.center,
                              decoration: BoxDecoration(
                                color: p.pillIdleBg,
                                borderRadius: BorderRadius.circular(14),
                              ),
                              child: Icon(
                                Icons.live_tv_rounded,
                                size: 20,
                                color: p.textPrimary,
                              ),
                            ),
                            const SizedBox(width: 12),
                            Expanded(
                              child: Column(
                                crossAxisAlignment: CrossAxisAlignment.start,
                                children: [
                                  Text(
                                    ch.name,
                                    style: TextStyle(
                                      color: p.textPrimary,
                                      fontSize: 14.5,
                                      fontWeight: FontWeight.w700,
                                    ),
                                  ),
                                  const SizedBox(height: 3),
                                  Text(
                                    '${ch.group} · ${ch.nowTitle}',
                                    maxLines: 1,
                                    overflow: TextOverflow.ellipsis,
                                    style: TextStyle(
                                      color: p.textMuted,
                                      fontSize: 12.5,
                                    ),
                                  ),
                                  if (ch.nextTitle.isNotEmpty) ...[
                                    const SizedBox(height: 2),
                                    Text(
                                      ch.nextTitle,
                                      maxLines: 1,
                                      overflow: TextOverflow.ellipsis,
                                      style: TextStyle(
                                        color: p.textMuted.withValues(
                                          alpha: 0.76,
                                        ),
                                        fontSize: 11.5,
                                      ),
                                    ),
                                  ],
                                ],
                              ),
                            ),
                            if (widget.onToggleFavoriteUrl != null &&
                                (ch.streamUrl ?? '').isNotEmpty) ...[
                              IconButton(
                                visualDensity: VisualDensity.compact,
                                tooltip: _favoriteSet.contains(ch.streamUrl)
                                    ? '取消收藏频道'
                                    : '收藏置顶频道',
                                onPressed: () {
                                  HapticFeedback.selectionClick();
                                  widget.onToggleFavoriteUrl!(ch.streamUrl!);
                                },
                                icon: Icon(
                                  _favoriteSet.contains(ch.streamUrl)
                                      ? Icons.star_rounded
                                      : Icons.star_border_rounded,
                                  size: 20,
                                  color: _favoriteSet.contains(ch.streamUrl)
                                      ? const Color(0xFFFFCA28)
                                      : p.textMuted,
                                ),
                              ),
                            ],
                            Icon(
                              Icons.play_arrow_rounded,
                              color: p.textPrimary,
                            ),
                          ],
                        ),
                        if (ch.hasLiveEpg) ...[
                          const SizedBox(height: 10),
                          ClipRRect(
                            borderRadius: BorderRadius.circular(99),
                            child: LinearProgressIndicator(
                              minHeight: 3,
                              value: ch.progress,
                              backgroundColor: p.pillIdleBg,
                              valueColor: AlwaysStoppedAnimation(
                                p.pillActiveBg,
                              ),
                            ),
                          ),
                        ],
                      ],
                    ),
                  ),
                ),
                const SizedBox(height: 10),
              ],
          ],
        ),
      ),
    );
  }
}

class _AddIptvSubDialog extends StatefulWidget {
  const _AddIptvSubDialog();

  @override
  State<_AddIptvSubDialog> createState() => _AddIptvSubDialogState();
}

class _AddIptvSubDialogState extends State<_AddIptvSubDialog> {
  final _nameCtrl = TextEditingController();
  final _urlCtrl = TextEditingController();
  final _epgCtrl = TextEditingController();

  @override
  void dispose() {
    _nameCtrl.dispose();
    _urlCtrl.dispose();
    _epgCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return AlertDialog(
      backgroundColor: p.sheet,
      title: Text('添加 IPTV M3U 订阅', style: TextStyle(color: p.textPrimary)),
      content: SingleChildScrollView(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            TextField(
              controller: _nameCtrl,
              style: TextStyle(color: p.textPrimary, fontSize: 13),
              decoration: InputDecoration(
                labelText: '订阅名称',
                labelStyle: TextStyle(color: p.textMuted, fontSize: 12),
                hintText: '例如：全球卫视 HD',
                hintStyle: TextStyle(color: p.textMuted),
              ),
            ),
            const SizedBox(height: 8),
            TextField(
              controller: _urlCtrl,
              style: TextStyle(color: p.textPrimary, fontSize: 13),
              decoration: InputDecoration(
                labelText: 'M3U / M3U8 列表地址',
                labelStyle: TextStyle(color: p.textMuted, fontSize: 12),
                hintText: 'https://example.com/playlist.m3u',
                hintStyle: TextStyle(color: p.textMuted),
              ),
            ),
            const SizedBox(height: 8),
            TextField(
              controller: _epgCtrl,
              style: TextStyle(color: p.textPrimary, fontSize: 13),
              decoration: InputDecoration(
                labelText: 'XMLTV EPG 地址（可选，支持 .xml / .xml.gz）',
                labelStyle: TextStyle(color: p.textMuted, fontSize: 12),
                hintText: 'https://example.com/epg.xml.gz',
                hintStyle: TextStyle(color: p.textMuted),
              ),
            ),
          ],
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: Text('取消', style: TextStyle(color: p.textMuted)),
        ),
        TextButton(
          onPressed: () => Navigator.of(context).pop((
            name: _nameCtrl.text,
            url: _urlCtrl.text,
            epgUrl: _epgCtrl.text,
          )),
          child: Text('保存并拉取', style: TextStyle(color: p.textPrimary)),
        ),
      ],
    );
  }
}
