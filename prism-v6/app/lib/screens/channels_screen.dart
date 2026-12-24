import 'package:flutter/material.dart';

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
    this.streamUrl,
    this.contentRating = ContentRating.general,
  });

  final String id;
  final String name;
  final String group;
  final String nowTitle;
  final String nextTitle;
  final double progress;
  final String? streamUrl;
  final ContentRating contentRating;
}

/// Optical IPTV & XMLTV EPG guide backed by `PrismCoreClient` subscriptions
/// (`list/upsert/deleteIptvSubscription`, SSRF-guarded `fetchIptvM3u`).
class ChannelsScreen extends StatefulWidget {
  const ChannelsScreen({
    super.key,
    required this.policy,
    required this.isTvMode,
    required this.onOpenChannel,
    required this.onOpenSettings,
    this.client,
    this.onNotify,
  });

  final ContentFilterPolicy policy;
  final bool isTvMode;
  final ValueChanged<LiveCardItem> onOpenChannel;
  final VoidCallback onOpenSettings;
  final PrismCoreClient? client;
  final ValueChanged<String>? onNotify;

  @override
  State<ChannelsScreen> createState() => _ChannelsScreenState();
}

class _ChannelsScreenState extends State<ChannelsScreen> {
  String _selectedGroup = '全部';
  List<IptvSubscriptionDto> _subs = const [];
  List<ChannelEpgItem> _channels = const [];
  bool _loading = false;
  String? _error;

  @override
  void initState() {
    super.initState();
    _loadSubscriptions();
  }

  Future<void> _loadSubscriptions() async {
    final c = widget.client;
    if (c == null || c is StubPrismCoreClient) return;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final subs = await c.listIptvSubscriptions(
        policy: widget.policy,
        isTvMode: widget.isTvMode,
      );
      if (!mounted) return;
      setState(() => _subs = subs);
      if (subs.isNotEmpty) {
        await _fetchM3u(subs.first);
      } else {
        setState(() => _loading = false);
      }
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = e.toString();
      });
    }
  }

  Future<void> _fetchM3u(IptvSubscriptionDto sub) async {
    final c = widget.client;
    if (c == null) return;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final res = await c.fetchIptvM3u(
        sub.m3uUrl,
        policy: widget.policy,
        isTvMode: widget.isTvMode,
        requestId: 'iptv_fetch_${sub.id}',
      );
      if (!mounted) return;
      final items = res.channels
          .map(
            (ch) => ChannelEpgItem(
              id: ch.id,
              name: ch.name,
              group: ch.group.isEmpty ? '默认分组' : ch.group,
              nowTitle: sub.name,
              nextTitle: '点击直连播放',
              progress: 0.5,
              streamUrl: ch.streamUrl,
              contentRating: ch.contentRating,
            ),
          )
          .toList();
      setState(() {
        _channels = items;
        _loading = false;
      });
    } on AppErrorDto catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = e.detail;
      });
    } on Object catch (e) {
      if (!mounted) return;
      setState(() {
        _loading = false;
        _error = e.toString();
      });
    }
  }

  Future<void> _openAddSubDialog() async {
    final result = await showDialog<({String name, String url})>(
      context: context,
      builder: (_) => const _AddIptvSubDialog(),
    );
    if (result == null) return;
    final url = result.url.trim();
    if (url.isEmpty) return;
    final name = result.name.trim().isEmpty ? '自定义订阅' : result.name.trim();
    final now = DateTime.now().millisecondsSinceEpoch;
    final sub = IptvSubscriptionDto(
      id: 'iptv_$now',
      name: name,
      m3uUrl: url,
      updatedAtMs: now,
    );
    final c = widget.client;
    if (c != null) {
      try {
        await c.upsertIptvSubscription(sub);
        widget.onNotify?.call('已保存订阅：$name');
        await _loadSubscriptions();
      } on AppErrorDto catch (e) {
        if (!mounted) return;
        setState(() => _error = e.detail);
        widget.onNotify?.call('保存订阅失败：${e.detail}');
      } on Object catch (e) {
        if (!mounted) return;
        setState(() => _error = e.toString());
        widget.onNotify?.call('保存订阅失败：$e');
      }
    }
  }

  List<String> get _groups {
    final set = <String>{'全部'};
    for (final ch in _channels) {
      set.add(ch.group);
    }
    return set.toList();
  }

  List<ChannelEpgItem> get _visibleChannels {
    return _channels.where((ch) {
      if (!widget.policy.allows(ch.contentRating, isTvMode: widget.isTvMode)) {
        return false;
      }
      if (_selectedGroup == '全部') return true;
      return ch.group == _selectedGroup;
    }).toList();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final channels = _visibleChannels;

    return ListView(
      key: const PageStorageKey<String>('channels_v3_scroll'),
      padding: const EdgeInsets.fromLTRB(16, 16, 16, 140),
      children: [
        Row(
          mainAxisAlignment: MainAxisAlignment.spaceBetween,
          children: [
            Expanded(
              child: Text(
                '电视频道 · EPG',
                style: Theme.of(context).textTheme.headlineMedium,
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
                  borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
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
                  ExpressivePressable(
                    onTap: () => _fetchM3u(s),
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 12,
                        vertical: 6,
                      ),
                      decoration: BoxDecoration(
                        color: p.pillIdleBg,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                        border: Border.all(color: p.specularBorder),
                      ),
                      child: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          Text(
                            s.name,
                            style: TextStyle(
                              color: p.textPrimary,
                              fontSize: 12,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                          const SizedBox(width: 6),
                          GestureDetector(
                            onTap: () async {
                              await widget.client?.deleteIptvSubscription(s.id);
                              await _loadSubscriptions();
                            },
                            child: Icon(
                              Icons.close_rounded,
                              size: 14,
                              color: p.textMuted,
                            ),
                          ),
                        ],
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),
                ],
              ],
            ),
          ),
        ],
        const SizedBox(height: 14),
        if (_channels.isNotEmpty)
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
                Icon(Icons.shield_outlined, size: 28, color: p.warnAmber),
                const SizedBox(height: 8),
                Text(
                  '订阅拉取失败（受 SSRF 安全策略保护）',
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 14,
                    fontWeight: FontWeight.w700,
                  ),
                ),
                const SizedBox(height: 4),
                Text(
                  _error!,
                  textAlign: TextAlign.center,
                  style: TextStyle(color: p.textMuted, fontSize: 12),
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
                      : (widget.isTvMode ? '客厅电视安全锁已隐藏私密订阅' : '当前分组暂无可播频道'),
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 15,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 6),
                Text(
                  '点击右上角「添加源」输入公网 HTTPS M3U 地址，Rust 引擎将自动校验 SSRF 并解析节目单。',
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
                  streamUrl: ch.streamUrl,
                  isFollowed: false,
                ),
              ),
              child: PrismOpticalSurface(
                padding: const EdgeInsets.all(14),
                child: Row(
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
                            style: TextStyle(
                              color: p.textMuted,
                              fontSize: 12.5,
                            ),
                          ),
                        ],
                      ),
                    ),
                    Icon(Icons.play_arrow_rounded, color: p.textPrimary),
                  ],
                ),
              ),
            ),
            const SizedBox(height: 10),
          ],
      ],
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

  @override
  void dispose() {
    _nameCtrl.dispose();
    _urlCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return AlertDialog(
      backgroundColor: p.sheet,
      title: Text('添加 IPTV M3U 订阅', style: TextStyle(color: p.textPrimary)),
      content: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          TextField(
            controller: _nameCtrl,
            style: TextStyle(color: p.textPrimary, fontSize: 13),
            decoration: InputDecoration(
              hintText: '订阅名称',
              hintStyle: TextStyle(color: p.textMuted),
            ),
          ),
          const SizedBox(height: 8),
          TextField(
            controller: _urlCtrl,
            style: TextStyle(color: p.textPrimary, fontSize: 13),
            decoration: InputDecoration(
              hintText: 'https://example.com/playlist.m3u',
              hintStyle: TextStyle(color: p.textMuted),
            ),
          ),
        ],
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.of(context).pop(),
          child: Text('取消', style: TextStyle(color: p.textMuted)),
        ),
        TextButton(
          onPressed: () => Navigator.of(
            context,
          ).pop((name: _nameCtrl.text, url: _urlCtrl.text)),
          child: Text('保存并拉取', style: TextStyle(color: p.textPrimary)),
        ),
      ],
    );
  }
}
