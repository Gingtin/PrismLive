import 'package:flutter/material.dart';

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
    this.contentRating = ContentRating.general,
  });

  final String id;
  final String name;
  final String group;
  final String nowTitle;
  final String nextTitle;
  final double progress;
  final ContentRating contentRating;
}

/// Optical IPTV & XMLTV EPG guide honoring private-space & TV safe-lock policy.
class ChannelsScreen extends StatefulWidget {
  const ChannelsScreen({
    super.key,
    required this.policy,
    required this.isTvMode,
    required this.onOpenChannel,
    required this.onOpenSettings,
  });

  final ContentFilterPolicy policy;
  final bool isTvMode;
  final ValueChanged<LiveCardItem> onOpenChannel;
  final VoidCallback onOpenSettings;

  @override
  State<ChannelsScreen> createState() => _ChannelsScreenState();
}

class _ChannelsScreenState extends State<ChannelsScreen> {
  String _selectedGroup = '全部';

  static const _groups = ['全部', '央视', '4K 超高清', '纪录与慢直播', '自定义私密源'];

  static const _channels = [
    ChannelEpgItem(
      id: 'cctv1',
      name: 'CCTV-1 综合 HD',
      group: '央视',
      nowTitle: '晚间新闻',
      nextTitle: '航拍中国 · 精选',
      progress: 0.62,
    ),
    ChannelEpgItem(
      id: 'cctv4k',
      name: 'CCTV-4K 超高清',
      group: '4K 超高清',
      nowTitle: '国家地理 · 冰川纪行',
      nextTitle: '交响乐团新年音乐会',
      progress: 0.35,
    ),
    ChannelEpgItem(
      id: 'scenic_alps',
      name: '阿尔卑斯慢直播 24/7',
      group: '纪录与慢直播',
      nowTitle: '伯尔尼纳快车实时车头视角',
      nextTitle: '全天候风景流',
      progress: 0.80,
    ),
    ChannelEpgItem(
      id: 'private_ext_1',
      name: '自用加密订阅频道',
      group: '自定义私密源',
      nowTitle: '私密 M3U 测试源',
      nextTitle: '加密循环流',
      progress: 0.50,
      contentRating: ContentRating.nsfw,
    ),
  ];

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
        Text('电视频道 · EPG', style: Theme.of(context).textTheme.headlineMedium),
        const SizedBox(height: 14),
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
                      borderRadius:
                          BorderRadius.circular(PrismTheme.pillRadius),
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
        if (channels.isEmpty)
          PrismOpticalSurface(
            padding: const EdgeInsets.all(24),
            child: Column(
              children: [
                Icon(Icons.lock_outline_rounded, size: 34, color: p.warnAmber),
                const SizedBox(height: 10),
                Text(
                  widget.isTvMode ? '客厅电视安全锁已隐藏私密订阅' : '当前分组受私密空间策略隐藏',
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 15,
                    fontWeight: FontWeight.w600,
                  ),
                ),
                const SizedBox(height: 6),
                Text(
                  '可在「片库 → 私密空间」中解锁后查看，切后台自动隐身。',
                  textAlign: TextAlign.center,
                  style: TextStyle(color: p.textMuted, fontSize: 12.5),
                ),
                const SizedBox(height: 14),
                ExpressivePressable(
                  onTap: widget.onOpenSettings,
                  child: Container(
                    height: 38,
                    padding: const EdgeInsets.symmetric(horizontal: 18),
                    decoration: BoxDecoration(
                      color: p.pillActiveBg,
                      borderRadius:
                          BorderRadius.circular(PrismTheme.pillRadius),
                    ),
                    child: Text(
                      '前往片库设置',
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
        else
          for (final ch in channels) ...[
            ExpressivePressable(
              onTap: () => widget.onOpenChannel(
                LiveCardItem(
                  platformId: 'iptv',
                  roomId: ch.id,
                  title: '${ch.name} · ${ch.nowTitle}',
                  creatorName: ch.group,
                  domain: ContentDomainKind.liveTv,
                  aspect: AspectProfile.landscape16x9,
                  contentRating: ch.contentRating,
                  platformLabel: 'IPTV',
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
                            '正在播出：${ch.nowTitle}',
                            style: TextStyle(
                              color: p.textMuted,
                              fontSize: 12.5,
                            ),
                          ),
                          const SizedBox(height: 8),
                          ClipRRect(
                            borderRadius: BorderRadius.circular(99),
                            child: LinearProgressIndicator(
                              value: ch.progress,
                              minHeight: 3,
                              backgroundColor: p.pillIdleBg,
                              valueColor: AlwaysStoppedAnimation(
                                p.pillActiveBg,
                              ),
                            ),
                          ),
                          const SizedBox(height: 4),
                          Text(
                            '即将播出：${ch.nextTitle}',
                            style: TextStyle(color: p.textMuted, fontSize: 12),
                          ),
                        ],
                      ),
                    ),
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
