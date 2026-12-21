import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';

import '../models/prism_models.dart';
import '../theme/apple_hig_theme.dart';

/// Spotlight-style URL / shorthand quick resolver + multi-genre discovery hub.
class DiscoverScreen extends StatefulWidget {
  const DiscoverScreen({
    super.key,
    required this.onOpenRoom,
    required this.onSelectDomain,
  });

  final ValueChanged<LiveCardItem> onOpenRoom;
  final ValueChanged<ContentDomainKind> onSelectDomain;

  @override
  State<DiscoverScreen> createState() => _DiscoverScreenState();
}

class _DiscoverScreenState extends State<DiscoverScreen> {
  final TextEditingController _inputCtrl = TextEditingController();
  String? _detectedPlatform;

  static const _genres = [
    ('旅行户外', '自驾 · 露营 · 城市漫游', CupertinoIcons.map_fill, ContentDomainKind.travelOutdoor),
    ('音乐现场', '民谣 · 吉他 · Livehouse', CupertinoIcons.music_note_2, ContentDomainKind.musicPerformance),
    ('舞蹈舞台', '古典 · 街舞 · 竖屏直拍', CupertinoIcons.sparkles, ContentDomainKind.danceStage),
    ('游戏电竞', '赛事 · 主机 · 独立游戏', CupertinoIcons.gamecontroller_fill, ContentDomainKind.gamingEsports),
    ('播客访谈', '科技 · 深夜电台 · 纯音频', CupertinoIcons.mic_fill, ContentDomainKind.talkPodcast),
    ('慢直播', '24/7 风景 · 星空 · 铁道', CupertinoIcons.sun_max_fill, ContentDomainKind.slowLive),
  ];

  static const _quickSamples = [
    ('B站弹唱', 'bilibili:21452505'),
    ('虎牙户外', 'huya:660000'),
    ('YouTube 慢直播', 'youtube:jfKfPfyJRdk'),
    ('Twitch 音乐', 'twitch:tokyodj'),
  ];

  @override
  void initState() {
    super.initState();
    _inputCtrl.addListener(_onInputChanged);
  }

  void _onInputChanged() {
    final low = _inputCtrl.text.trim().toLowerCase();
    String? detected;
    if (low.contains('bilibili') || low.startsWith('bili:')) {
      detected = '哔哩哔哩';
    } else if (low.contains('douyu')) {
      detected = '斗鱼';
    } else if (low.contains('douyin')) {
      detected = '抖音';
    } else if (low.contains('huya')) {
      detected = '虎牙';
    } else if (low.contains('twitch')) {
      detected = 'Twitch';
    } else if (low.contains('youtube') || low.contains('youtu.be')) {
      detected = 'YouTube';
    }
    if (detected != _detectedPlatform) {
      setState(() => _detectedPlatform = detected);
    }
  }

  @override
  void dispose() {
    _inputCtrl.removeListener(_onInputChanged);
    _inputCtrl.dispose();
    super.dispose();
  }

  void _openQuickInput([String? overrideInput]) {
    final raw = (overrideInput ?? _inputCtrl.text).trim();
    if (raw.isEmpty) return;
    widget.onOpenRoom(
      LiveCardItem(
        platformId: _detectedPlatform ?? 'auto',
        roomId: raw,
        title: '直达直播间 · $raw',
        creatorName: 'Rust SiteRegistry',
        domain: ContentDomainKind.custom,
        aspect: AspectProfile.auto,
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Align(
      alignment: Alignment.topCenter,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 920),
        child: ListView(
          key: const PageStorageKey<String>('discover_scroll'),
          padding: const EdgeInsets.all(20),
          children: [
            Text('发现', style: Theme.of(context).textTheme.headlineMedium),
            const SizedBox(height: 14),
            TextField(
              controller: _inputCtrl,
              onSubmitted: (_) => _openQuickInput(),
              decoration: InputDecoration(
                hintText: '粘贴 6 大平台链接、分享文案或输入 bilibili:21452505',
                prefixIcon: const Icon(CupertinoIcons.search),
                suffixIcon: Row(
                  mainAxisSize: MainAxisSize.min,
                  children: [
                    if (_detectedPlatform != null)
                      Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 8,
                          vertical: 4,
                        ),
                        margin: const EdgeInsets.only(right: 4),
                        decoration: BoxDecoration(
                          color:
                              AppleHigTheme.accentBlue.withValues(alpha: 0.16),
                          borderRadius: BorderRadius.circular(999),
                        ),
                        child: Text(
                          _detectedPlatform!,
                          style: const TextStyle(
                            color: AppleHigTheme.accentBlue,
                            fontSize: 11,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                    if (_inputCtrl.text.isNotEmpty)
                      IconButton(
                        icon: const Icon(
                          CupertinoIcons.xmark_circle_fill,
                          size: 18,
                        ),
                        onPressed: () {
                          _inputCtrl.clear();
                          setState(() => _detectedPlatform = null);
                        },
                      ),
                    IconButton(
                      icon: const Icon(CupertinoIcons.arrow_right_circle_fill),
                      color: AppleHigTheme.accentBlue,
                      onPressed: _openQuickInput,
                    ),
                  ],
                ),
                filled: true,
                border: OutlineInputBorder(
                  borderRadius: BorderRadius.circular(14),
                  borderSide: BorderSide.none,
                ),
              ),
            ),
            const SizedBox(height: 10),
            Wrap(
              spacing: 8,
              runSpacing: 8,
              children: _quickSamples.map((sample) {
                final (label, shorthand) = sample;
                return ActionChip(
                  avatar: const Icon(CupertinoIcons.bolt_fill, size: 14),
                  label: Text('$label ($shorthand)'),
                  onPressed: () {
                    _inputCtrl.text = shorthand;
                    _openQuickInput(shorthand);
                  },
                );
              }).toList(),
            ),
            const SizedBox(height: 22),
            Text(
              '多元垂类探索',
              style: Theme.of(context).textTheme.titleMedium,
            ),
            const SizedBox(height: 12),
            GridView.builder(
              shrinkWrap: true,
              physics: const NeverScrollableScrollPhysics(),
              gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
                maxCrossAxisExtent: 280,
                mainAxisSpacing: 12,
                crossAxisSpacing: 12,
                childAspectRatio: 2.1,
              ),
              itemCount: _genres.length,
              itemBuilder: (context, idx) {
                final (name, desc, icon, domain) = _genres[idx];
                return Card(
                  child: InkWell(
                    borderRadius:
                        BorderRadius.circular(AppleHigTheme.cardRadius),
                    onTap: () => widget.onSelectDomain(domain),
                    child: Padding(
                      padding: const EdgeInsets.all(14),
                      child: Row(
                        children: [
                          Container(
                            width: 40,
                            height: 40,
                            decoration: BoxDecoration(
                              color: AppleHigTheme.accentBlue
                                  .withValues(alpha: 0.12),
                              borderRadius: BorderRadius.circular(10),
                            ),
                            child: Icon(
                              icon,
                              color: AppleHigTheme.accentBlue,
                              size: 20,
                            ),
                          ),
                          const SizedBox(width: 12),
                          Expanded(
                            child: Column(
                              mainAxisAlignment: MainAxisAlignment.center,
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                Text(
                                  name,
                                  style:
                                      Theme.of(context).textTheme.titleMedium,
                                ),
                                const SizedBox(height: 2),
                                Text(
                                  desc,
                                  maxLines: 1,
                                  overflow: TextOverflow.ellipsis,
                                  style: Theme.of(context).textTheme.bodySmall,
                                ),
                              ],
                            ),
                          ),
                          const Icon(
                            CupertinoIcons.chevron_forward,
                            size: 15,
                            color: Colors.grey,
                          ),
                        ],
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
}
