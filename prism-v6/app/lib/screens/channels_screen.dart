import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';

import '../models/prism_models.dart';
import '../theme/apple_hig_theme.dart';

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

/// Apple HIG IPTV & EPG Channel Guide respecting NSFW and TV safe-lock policy.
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

  static const _groups = ['全部', '央视', '4K 超高清', '纪录与慢直播', '自定义外部源'];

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
      name: 'Alps Rail 24/7 Live',
      group: '纪录与慢直播',
      nowTitle: '伯尔尼纳快车实时车头视角',
      nextTitle: '全天候慢直播',
      progress: 0.80,
    ),
    ChannelEpgItem(
      id: 'private_ext_1',
      name: 'External Adult Test Feed',
      group: '自定义外部源',
      nowTitle: 'Private M3U Test Channel',
      nextTitle: 'Loop Test',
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
    final channels = _visibleChannels;
    return Align(
      alignment: Alignment.topCenter,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 880),
        child: ListView(
          key: const PageStorageKey<String>('channels_scroll'),
          padding: const EdgeInsets.all(20),
          children: [
            Text('电视频道 · EPG', style: Theme.of(context).textTheme.headlineMedium),
            const SizedBox(height: 12),
            SingleChildScrollView(
              scrollDirection: Axis.horizontal,
              child: Row(
                children: _groups.map((g) {
                  return Padding(
                    padding: const EdgeInsets.only(right: 8),
                    child: ChoiceChip(
                      label: Text(g),
                      selected: g == _selectedGroup,
                      selectedColor:
                          AppleHigTheme.accentBlue.withValues(alpha: 0.16),
                      onSelected: (_) => setState(() => _selectedGroup = g),
                    ),
                  );
                }).toList(),
              ),
            ),
            const SizedBox(height: 16),
            if (channels.isEmpty)
              Padding(
                padding: const EdgeInsets.symmetric(vertical: 48),
                child: Column(
                  children: [
                    Icon(
                      widget.isTvMode
                          ? CupertinoIcons.lock_shield_fill
                          : CupertinoIcons.eye_slash,
                      size: 38,
                      color: AppleHigTheme.warmAmber,
                    ),
                    const SizedBox(height: 12),
                    Text(
                      widget.isTvMode
                          ? '客厅 TV 安全锁已隐藏受限外部源'
                          : '当前分组内容受 NSFW 策略隐藏',
                      style: Theme.of(context).textTheme.titleMedium,
                    ),
                    const SizedBox(height: 6),
                    Text(
                      widget.isTvMode
                          ? '如需测试自用源，请在非 TV 环境下关闭安全锁预览'
                          : '可在「设置 → 内容与隐私」中按需开启自用 NSFW 外部源显示',
                      textAlign: TextAlign.center,
                      style: Theme.of(context).textTheme.bodySmall,
                    ),
                    const SizedBox(height: 16),
                    FilledButton.tonalIcon(
                      onPressed: widget.onOpenSettings,
                      icon: const Icon(CupertinoIcons.settings, size: 16),
                      label: const Text('前往隐私设置'),
                    ),
                  ],
                ),
              )
            else
              ...channels.map((ch) {
                return Padding(
                  padding: const EdgeInsets.only(bottom: 12),
                  child: Card(
                    child: ListTile(
                      contentPadding: const EdgeInsets.symmetric(
                        horizontal: 16,
                        vertical: 10,
                      ),
                      leading: Container(
                        width: 44,
                        height: 44,
                        decoration: BoxDecoration(
                          color:
                              AppleHigTheme.accentBlue.withValues(alpha: 0.12),
                          borderRadius: BorderRadius.circular(12),
                        ),
                        child: const Icon(
                          CupertinoIcons.tv,
                          color: AppleHigTheme.accentBlue,
                        ),
                      ),
                      title: Text(
                        ch.name,
                        style: Theme.of(context).textTheme.titleMedium,
                      ),
                      subtitle: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          const SizedBox(height: 4),
                          Text('正在播出：${ch.nowTitle}'),
                          const SizedBox(height: 6),
                          ClipRRect(
                            borderRadius: BorderRadius.circular(4),
                            child: LinearProgressIndicator(
                              value: ch.progress,
                              minHeight: 4,
                            ),
                          ),
                          const SizedBox(height: 4),
                          Text(
                            '即将播出：${ch.nextTitle}',
                            style: Theme.of(context).textTheme.bodySmall,
                          ),
                        ],
                      ),
                      onTap: () => widget.onOpenChannel(
                        LiveCardItem(
                          platformId: 'iptv',
                          roomId: ch.id,
                          title: '${ch.name} · ${ch.nowTitle}',
                          creatorName: ch.group,
                          domain: ContentDomainKind.liveTv,
                          aspect: AspectProfile.landscape16x9,
                          contentRating: ch.contentRating,
                        ),
                      ),
                    ),
                  ),
                );
              }),
          ],
        ),
      ),
    );
  }
}
