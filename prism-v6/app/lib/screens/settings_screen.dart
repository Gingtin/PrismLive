import 'dart:convert';
import 'package:flutter/cupertino.dart';
import 'package:flutter/material.dart';

import '../models/prism_models.dart';
import '../theme/apple_hig_theme.dart';

enum NetworkProxyPreset {
  transparent('透明网关兼容', '自动放行 198.18.0.0/15 Fake-IP，同时拦截内网 SSRF'),
  system('跟随系统代理', '使用系统 HTTP/SOCKS 代理配置'),
  direct('直连模式', '绕过本地代理，直连上游直播 CDN');

  const NetworkProxyPreset(this.label, this.description);
  final String label;
  final String description;
}

class IptvSubscription {
  const IptvSubscription({
    required this.name,
    required this.m3uUrl,
    this.epgUrl = '',
    this.isNsfw = false,
  });

  final String name;
  final String m3uUrl;
  final String epgUrl;
  final bool isNsfw;
}

/// Modern Apple HIG Inset Grouped Settings screen.
/// Centered max-width reading measure on desktop/macOS, theme mode control,
/// optional NSFW controls, TV safe lock, interactive network proxy, IPTV M3U/XMLTV
/// subscription manager, and validated v5 JSON backup import sheet.
class SettingsScreen extends StatefulWidget {
  const SettingsScreen({
    super.key,
    required this.policy,
    required this.isTvMode,
    required this.themeMode,
    required this.onThemeModeChanged,
    required this.onPolicyChanged,
    required this.onTvModePreviewChanged,
  });

  final ContentFilterPolicy policy;
  final bool isTvMode;
  final ThemeMode themeMode;
  final ValueChanged<ThemeMode> onThemeModeChanged;
  final ValueChanged<ContentFilterPolicy> onPolicyChanged;
  final ValueChanged<bool> onTvModePreviewChanged;

  @override
  State<SettingsScreen> createState() => _SettingsScreenState();
}

class _SettingsScreenState extends State<SettingsScreen> {
  NetworkProxyPreset _proxyPreset = NetworkProxyPreset.transparent;
  final List<IptvSubscription> _subscriptions = [
    const IptvSubscription(
      name: '公共高清新闻与纪录片源',
      m3uUrl: 'https://example.invalid/public-hd.m3u',
      epgUrl: 'https://example.invalid/epg.xml',
    ),
  ];

  void _showNetworkSheet() {
    showModalBottomSheet<void>(
      context: context,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(20, 4, 20, 20),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text('网络与透明网关防护', style: Theme.of(ctx).textTheme.titleMedium),
              const SizedBox(height: 6),
              Text(
                'Rust SafeDnsResolver 已开启 DNS 固定校验，拦截 127.0.0.0/8、RFC1918、CGNAT 与 IPv4 兼容 IPv6 绕过。',
                style: Theme.of(ctx).textTheme.bodySmall,
              ),
              const SizedBox(height: 12),
              ...NetworkProxyPreset.values.map((preset) {
                final selected = preset == _proxyPreset;
                return ListTile(
                  contentPadding: EdgeInsets.zero,
                  title: Text(preset.label),
                  subtitle: Text(preset.description),
                  trailing: selected
                      ? const Icon(
                          CupertinoIcons.check_mark_circled_solid,
                          color: AppleHigTheme.accentBlue,
                        )
                      : null,
                  onTap: () {
                    setState(() => _proxyPreset = preset);
                    Navigator.of(ctx).pop();
                  },
                );
              }),
            ],
          ),
        ),
      ),
    );
  }

  void _showIptvSubscriptionSheet() {
    final nameCtrl = TextEditingController();
    final m3uCtrl = TextEditingController();
    final epgCtrl = TextEditingController();
    var markNsfw = false;

    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      showDragHandle: true,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setSheetState) => SafeArea(
          child: Padding(
            padding: EdgeInsets.fromLTRB(
              20,
              4,
              20,
              MediaQuery.viewInsetsOf(ctx).bottom + 20,
            ),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  'IPTV 订阅源管理 (M3U / XMLTV)',
                  style: Theme.of(ctx).textTheme.titleMedium,
                ),
                const SizedBox(height: 10),
                if (_subscriptions.isNotEmpty)
                  ConstrainedBox(
                    constraints: const BoxConstraints(maxHeight: 150),
                    child: ListView.separated(
                      shrinkWrap: true,
                      itemCount: _subscriptions.length,
                      separatorBuilder: (_, __) => const Divider(height: 1),
                      itemBuilder: (_, idx) {
                        final sub = _subscriptions[idx];
                        return ListTile(
                          dense: true,
                          contentPadding: EdgeInsets.zero,
                          title: Text(
                            sub.isNsfw ? '${sub.name} (NSFW)' : sub.name,
                          ),
                          subtitle: Text(
                            sub.m3uUrl,
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                          ),
                          trailing: IconButton(
                            icon: const Icon(
                              CupertinoIcons.trash,
                              size: 16,
                              color: AppleHigTheme.liveCrimson,
                            ),
                            onPressed: () {
                              setState(() => _subscriptions.removeAt(idx));
                              setSheetState(() {});
                            },
                          ),
                        );
                      },
                    ),
                  ),
                const SizedBox(height: 10),
                TextField(
                  controller: nameCtrl,
                  decoration: const InputDecoration(
                    labelText: '订阅名称',
                    hintText: '例如：家庭局域网组播 / 自建 IPTV',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: m3uCtrl,
                  decoration: const InputDecoration(
                    labelText: 'M3U / M3U8 订阅地址',
                    hintText: 'https://.../playlist.m3u',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
                const SizedBox(height: 8),
                TextField(
                  controller: epgCtrl,
                  decoration: const InputDecoration(
                    labelText: 'XMLTV EPG 地址（可选）',
                    hintText: 'https://.../epg.xml',
                    border: OutlineInputBorder(),
                    isDense: true,
                  ),
                ),
                SwitchListTile.adaptive(
                  contentPadding: EdgeInsets.zero,
                  title: const Text('标记为 NSFW 外部源'),
                  subtitle: const Text('开启后自动遵循 NSFW 开关与 TV 客厅安全锁'),
                  value: markNsfw,
                  onChanged: (v) => setSheetState(() => markNsfw = v),
                ),
                SizedBox(
                  width: double.infinity,
                  child: FilledButton(
                    onPressed: () {
                      final name = nameCtrl.text.trim();
                      final url = m3uCtrl.text.trim();
                      if (name.isEmpty ||
                          (!url.startsWith('http://') &&
                              !url.startsWith('https://'))) {
                        return;
                      }
                      setState(() {
                        _subscriptions.add(
                          IptvSubscription(
                            name: name,
                            m3uUrl: url,
                            epgUrl: epgCtrl.text.trim(),
                            isNsfw: markNsfw,
                          ),
                        );
                      });
                      Navigator.of(ctx).pop();
                    },
                    child: const Text('添加订阅源'),
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  void _showV5ImportSheet() {
    final jsonCtrl = TextEditingController();
    String? errorMsg;

    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      showDragHandle: true,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setSheetState) => SafeArea(
          child: Padding(
            padding: EdgeInsets.fromLTRB(
              20,
              4,
              20,
              MediaQuery.viewInsetsOf(ctx).bottom + 20,
            ),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  '导入 PureLive / PrismLive v5 关注备份',
                  style: Theme.of(ctx).textTheme.titleMedium,
                ),
                const SizedBox(height: 6),
                Text(
                  '粘贴 v5 导出的 JSON 数组或备份对象，Rust `prism_store::import_v5_follows_json` 将自动归类至多元垂类 Space。',
                  style: Theme.of(ctx).textTheme.bodySmall,
                ),
                const SizedBox(height: 12),
                TextField(
                  controller: jsonCtrl,
                  minLines: 4,
                  maxLines: 7,
                  decoration: InputDecoration(
                    hintText:
                        '[{"siteId":"bilibili","roomId":"21452505","userName":"民谣拾光"}]',
                    border: const OutlineInputBorder(),
                    errorText: errorMsg,
                  ),
                ),
                const SizedBox(height: 12),
                SizedBox(
                  width: double.infinity,
                  child: FilledButton.icon(
                    icon: const Icon(CupertinoIcons.arrow_down_doc_fill,
                        size: 16),
                    label: const Text('校验并导入至 SQLite WAL'),
                    onPressed: () {
                      final raw = jsonCtrl.text.trim();
                      if (raw.isEmpty) {
                        setSheetState(() => errorMsg = '请先粘贴 v5 备份 JSON 内容');
                        return;
                      }
                      try {
                        final decoded = jsonDecode(raw);
                        final count = decoded is List
                            ? decoded.length
                            : (decoded is Map && decoded['follows'] is List)
                                ? (decoded['follows'] as List).length
                                : -1;
                        if (count < 0) {
                          setSheetState(
                            () => errorMsg = 'JSON 结构不匹配：需为数组或含 follows 字段的对象',
                          );
                          return;
                        }
                        Navigator.of(ctx).pop();
                        ScaffoldMessenger.of(context).showSnackBar(
                          SnackBar(
                            behavior: SnackBarBehavior.floating,
                            content: Text(
                              '校验通过：识别到 $count 条 v5 关注记录，已准备写入 Rust PrismStore',
                            ),
                          ),
                        );
                      } on FormatException catch (e) {
                        setSheetState(() => errorMsg = 'JSON 格式错误：${e.message}');
                      }
                    },
                  ),
                ),
              ],
            ),
          ),
        ),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Align(
      alignment: Alignment.topCenter,
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 760),
        child: ListView(
          key: const PageStorageKey<String>('settings_scroll'),
          padding: const EdgeInsets.symmetric(horizontal: 20, vertical: 20),
          children: [
            Text(
              '设置',
              style: Theme.of(context).textTheme.headlineMedium,
            ),
            const SizedBox(height: 20),
            const _SectionHeader(title: '外观与显示'),
            _InsetGroup(
              children: [
                Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 14,
                    vertical: 12,
                  ),
                  child: Row(
                    children: [
                      Container(
                        width: 30,
                        height: 30,
                        decoration: BoxDecoration(
                          color:
                              AppleHigTheme.accentBlue.withValues(alpha: 0.14),
                          borderRadius: BorderRadius.circular(8),
                        ),
                        child: const Icon(
                          CupertinoIcons.paintbrush_fill,
                          size: 16,
                          color: AppleHigTheme.accentBlue,
                        ),
                      ),
                      const SizedBox(width: 12),
                      Expanded(
                        child: Text(
                          '主题外观',
                          style: Theme.of(context).textTheme.titleMedium,
                        ),
                      ),
                      CupertinoSlidingSegmentedControl<ThemeMode>(
                        groupValue: widget.themeMode,
                        children: const {
                          ThemeMode.system: Padding(
                            padding: EdgeInsets.symmetric(horizontal: 8),
                            child: Text('自动', style: TextStyle(fontSize: 12)),
                          ),
                          ThemeMode.light: Padding(
                            padding: EdgeInsets.symmetric(horizontal: 8),
                            child: Text('浅色', style: TextStyle(fontSize: 12)),
                          ),
                          ThemeMode.dark: Padding(
                            padding: EdgeInsets.symmetric(horizontal: 8),
                            child: Text('深色', style: TextStyle(fontSize: 12)),
                          ),
                        },
                        onValueChanged: (mode) {
                          if (mode != null) widget.onThemeModeChanged(mode);
                        },
                      ),
                    ],
                  ),
                ),
              ],
            ),
            const SizedBox(height: 22),
            const _SectionHeader(title: '内容与隐私（多垂类 / NSFW 可选）'),
            _InsetGroup(
              children: [
                _SwitchRow(
                  icon: CupertinoIcons.eye,
                  iconColor: AppleHigTheme.liveCrimson,
                  title: '允许显示 NSFW 内容',
                  subtitle: '默认关闭；仅对自用外部源或标记为 NSFW 的空间生效',
                  value: widget.policy.allowNsfw,
                  onChanged: (v) => widget.onPolicyChanged(
                    widget.policy.copyWith(allowNsfw: v),
                  ),
                ),
                const Divider(height: 1, indent: 52),
                _SwitchRow(
                  icon: CupertinoIcons.sparkles,
                  iconColor: AppleHigTheme.warmAmber,
                  title: 'NSFW 封面默认高斯模糊',
                  subtitle: '信息流中自动模糊敏感封面，轻触后才显示',
                  value: widget.policy.blurNsfwThumbnails,
                  onChanged: widget.policy.allowNsfw
                      ? (v) => widget.onPolicyChanged(
                            widget.policy.copyWith(blurNsfwThumbnails: v),
                          )
                      : null,
                ),
                const Divider(height: 1, indent: 52),
                _SwitchRow(
                  icon: CupertinoIcons.tv,
                  iconColor: AppleHigTheme.accentBlue,
                  title: '客厅 TV 安全锁',
                  subtitle: '开启后在 TV 端强制隐藏全部 NSFW 内容与空间',
                  value: widget.policy.tvSafeLock,
                  onChanged: (v) => widget.onPolicyChanged(
                    widget.policy.copyWith(tvSafeLock: v),
                  ),
                ),
              ],
            ),
            const SizedBox(height: 22),
            const _SectionHeader(title: '外部插件与本地测试'),
            _InsetGroup(
              children: [
                _SwitchRow(
                  icon: CupertinoIcons.wrench_fill,
                  iconColor: AppleHigTheme.safeGreen,
                  title: '允许加载本地未签名测试插件',
                  subtitle: '供个人开发/自用外部源调试，仍受域名白名单与 SSRF 防护约束',
                  value: widget.policy.allowUnsignedLocalPlugins,
                  onChanged: (v) => widget.onPolicyChanged(
                    widget.policy.copyWith(allowUnsignedLocalPlugins: v),
                  ),
                ),
                const Divider(height: 1, indent: 52),
                _SwitchRow(
                  icon: CupertinoIcons.device_desktop,
                  iconColor: AppleHigTheme.accentBlue,
                  title: '模拟客厅 TV 模式预览',
                  subtitle: '验证 TV 端安全锁与 10-foot 焦点交互行为',
                  value: widget.isTvMode,
                  onChanged: widget.onTvModePreviewChanged,
                ),
              ],
            ),
            const SizedBox(height: 22),
            const _SectionHeader(title: '网络、订阅与数据迁移'),
            _InsetGroup(
              children: [
                _ActionRow(
                  icon: CupertinoIcons.globe,
                  iconColor: AppleHigTheme.accentBlue,
                  title: '网络与透明网关防护',
                  subtitle: '${_proxyPreset.label} · ${_proxyPreset.description}',
                  onTap: _showNetworkSheet,
                ),
                const Divider(height: 1, indent: 52),
                _ActionRow(
                  icon: CupertinoIcons.tv_circle_fill,
                  iconColor: AppleHigTheme.warmAmber,
                  title: 'IPTV 订阅源管理 (M3U / XMLTV)',
                  subtitle: '已配置 ${_subscriptions.length} 个订阅源，支持单源 NSFW 标记',
                  onTap: _showIptvSubscriptionSheet,
                ),
                const Divider(height: 1, indent: 52),
                _ActionRow(
                  icon: CupertinoIcons.arrow_down_doc_fill,
                  iconColor: AppleHigTheme.safeGreen,
                  title: '导入 PureLive / PrismLive v5 关注备份',
                  subtitle: '粘贴 JSON 校验并单向导入至多元垂类 Space（Rust PrismStore）',
                  onTap: _showV5ImportSheet,
                ),
              ],
            ),
          ],
        ),
      ),
    );
  }
}

class _SectionHeader extends StatelessWidget {
  const _SectionHeader({required this.title});

  final String title;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.only(left: 12, bottom: 8),
      child: Text(
        title,
        style: Theme.of(context).textTheme.bodySmall?.copyWith(
              fontWeight: FontWeight.w600,
              letterSpacing: 0.2,
            ),
      ),
    );
  }
}

class _InsetGroup extends StatelessWidget {
  const _InsetGroup({required this.children});

  final List<Widget> children;

  @override
  Widget build(BuildContext context) {
    return Container(
      decoration: BoxDecoration(
        color: Theme.of(context).colorScheme.surface,
        borderRadius: BorderRadius.circular(AppleHigTheme.groupRadius),
        border: Border.all(
          color: Theme.of(context).dividerColor.withValues(alpha: 0.12),
        ),
      ),
      child: Column(children: children),
    );
  }
}

class _SwitchRow extends StatelessWidget {
  const _SwitchRow({
    required this.icon,
    required this.iconColor,
    required this.title,
    required this.subtitle,
    required this.value,
    required this.onChanged,
  });

  final IconData icon;
  final Color iconColor;
  final String title;
  final String subtitle;
  final bool value;
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) {
    return Padding(
      padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
      child: Row(
        children: [
          Container(
            width: 30,
            height: 30,
            decoration: BoxDecoration(
              color: iconColor.withValues(alpha: 0.14),
              borderRadius: BorderRadius.circular(8),
            ),
            child: Icon(icon, size: 17, color: iconColor),
          ),
          const SizedBox(width: 12),
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(title, style: Theme.of(context).textTheme.titleMedium),
                const SizedBox(height: 2),
                Text(subtitle, style: Theme.of(context).textTheme.bodySmall),
              ],
            ),
          ),
          const SizedBox(width: 12),
          CupertinoSwitch(
            value: value,
            activeTrackColor: AppleHigTheme.accentBlue,
            onChanged: onChanged,
          ),
        ],
      ),
    );
  }
}

class _ActionRow extends StatelessWidget {
  const _ActionRow({
    required this.icon,
    required this.iconColor,
    required this.title,
    required this.subtitle,
    required this.onTap,
  });

  final IconData icon;
  final Color iconColor;
  final String title;
  final String subtitle;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    return InkWell(
      onTap: onTap,
      borderRadius: BorderRadius.circular(AppleHigTheme.groupRadius),
      child: Padding(
        padding: const EdgeInsets.symmetric(horizontal: 14, vertical: 12),
        child: Row(
          children: [
            Container(
              width: 30,
              height: 30,
              decoration: BoxDecoration(
                color: iconColor.withValues(alpha: 0.14),
                borderRadius: BorderRadius.circular(8),
              ),
              child: Icon(icon, size: 17, color: iconColor),
            ),
            const SizedBox(width: 12),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(title, style: Theme.of(context).textTheme.titleMedium),
                  const SizedBox(height: 2),
                  Text(subtitle, style: Theme.of(context).textTheme.bodySmall),
                ],
              ),
            ),
            const SizedBox(width: 8),
            const Icon(
              CupertinoIcons.chevron_forward,
              size: 16,
              color: Colors.grey,
            ),
          ],
        ),
      ),
    );
  }
}
