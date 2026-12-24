import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../models/prism_models.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import 'channels_screen.dart';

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
    this.isPrivate = false,
  });

  final String name;
  final String m3uUrl;
  final String epgUrl;
  final bool isPrivate;
}

/// Studio & Vault screen ("片库与中继"):
/// - Zero-copy recording telemetry card (FLV / fMP4 / MPEG-TS)
/// - Encrypted site passports & official HTTPS WebView verification sheet
/// - IPTV EPG guide shortcut & subscription manager
/// - 3-way flagship aesthetic switcher (暗曜棱镜 / 流光莫奈 / 极昼钛白)
/// - Network SSRF/proxy presets & v5 streaming backup import
/// - Stealth Private Space unlock toggle with TV safe lock & pixel lattice veil
class SettingsScreen extends StatefulWidget {
  const SettingsScreen({
    super.key,
    required this.policy,
    required this.isTvMode,
    required this.themeMode,
    required this.onThemeModeChanged,
    required this.onPolicyChanged,
    required this.onTvModePreviewChanged,
    this.aesthetic = PrismAesthetic.obsidianCinema,
    this.onAestheticChanged,
    this.activeRecordings = const [],
    this.onOpenChannel,
    this.onTriggerBackupImport,
    this.onNotify,
    this.onProxyPresetChanged,
  });

  final ContentFilterPolicy policy;
  final bool isTvMode;
  final ThemeMode themeMode;
  final ValueChanged<ThemeMode> onThemeModeChanged;
  final ValueChanged<ContentFilterPolicy> onPolicyChanged;
  final ValueChanged<bool> onTvModePreviewChanged;
  final PrismAesthetic aesthetic;
  final ValueChanged<PrismAesthetic>? onAestheticChanged;
  final List<String> activeRecordings;
  final ValueChanged<LiveCardItem>? onOpenChannel;
  final VoidCallback? onTriggerBackupImport;
  final ValueChanged<String>? onNotify;
  final ValueChanged<NetworkProxyPreset>? onProxyPresetChanged;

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

  void _openPassportSheet(String platformHint) {
    final p = PrismPalette.of(context);
    showModalBottomSheet<void>(
      context: context,
      backgroundColor: Colors.transparent,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
          child: PrismOpticalSurface(
            color: p.sheet,
            radius: PrismTheme.sheetRadius,
            elevatedShadow: true,
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                _SheetHandle(color: p.textMuted),
                const SizedBox(height: 14),
                Text(
                  '官方 WebView 通行证验证',
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 17,
                    fontWeight: FontWeight.w700,
                  ),
                ),
                const SizedBox(height: 6),
                Text(
                  '将在 $platformHint 官方 HTTPS 域名完成本人登录或地区确认；会话 Cookie 仅通过 XChaCha20-Poly1305 加密落盘本机。',
                  style: TextStyle(
                    color: p.textMuted,
                    fontSize: 12.5,
                    height: 1.45,
                  ),
                ),
                const SizedBox(height: 14),
                Container(
                  padding: const EdgeInsets.all(14),
                  decoration: BoxDecoration(
                    color: p.pillIdleBg,
                    borderRadius: BorderRadius.circular(18),
                    border: Border.all(color: p.specularBorder),
                  ),
                  child: Row(
                    children: [
                      Icon(
                        Icons.verified_user_outlined,
                        size: 18,
                        color: p.okGreen,
                      ),
                      const SizedBox(width: 10),
                      Expanded(
                        child: Text(
                          'TLS 严格校验 · 域名白名单隔离 · 永不上传云端',
                          style: TextStyle(
                            color: p.textPrimary,
                            fontSize: 12,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                    ],
                  ),
                ),
                const SizedBox(height: 14),
                ExpressivePressable(
                  onTap: () {
                    Navigator.of(ctx).pop();
                    widget.onNotify?.call('已模拟保存 $platformHint 加密通行证');
                  },
                  child: Container(
                    height: 44,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: p.pillActiveBg,
                      borderRadius:
                          BorderRadius.circular(PrismTheme.pillRadius),
                    ),
                    child: Text(
                      '打开官方验证页并加密保存',
                      style: TextStyle(
                        color: p.pillActiveFg,
                        fontSize: 13.5,
                        fontWeight: FontWeight.w700,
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
  }

  void _openNetworkSheet() {
    final p = PrismPalette.of(context);
    showModalBottomSheet<void>(
      context: context,
      backgroundColor: Colors.transparent,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
          child: PrismOpticalSurface(
            color: p.sheet,
            radius: PrismTheme.sheetRadius,
            elevatedShadow: true,
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 18),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                _SheetHandle(color: p.textMuted),
                const SizedBox(height: 14),
                Text(
                  '网络与 SSRF 防护策略',
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 17,
                    fontWeight: FontWeight.w700,
                  ),
                ),
                const SizedBox(height: 6),
                Text(
                  'Rust SafeDnsResolver 已启用解析绑定，拦截内网、回环及异常跳转地址。',
                  style: TextStyle(color: p.textMuted, fontSize: 12.5),
                ),
                const SizedBox(height: 12),
                for (final preset in NetworkProxyPreset.values) ...[
                  ExpressivePressable(
                    pressedScale: 0.98,
                    onTap: () {
                      setState(() => _proxyPreset = preset);
                      widget.onProxyPresetChanged?.call(preset);
                      Navigator.of(ctx).pop();
                      widget.onNotify?.call('网络策略已切换：${preset.label}');
                    },
                    child: Container(
                      margin: const EdgeInsets.only(bottom: 8),
                      padding: const EdgeInsets.all(12),
                      decoration: BoxDecoration(
                        color: preset == _proxyPreset
                            ? p.cardElevated
                            : p.pillIdleBg,
                        borderRadius: BorderRadius.circular(18),
                        border: Border.all(
                          color: preset == _proxyPreset
                              ? p.specularTop
                              : p.specularBorder,
                        ),
                      ),
                      child: Row(
                        children: [
                          Expanded(
                            child: Column(
                              crossAxisAlignment: CrossAxisAlignment.start,
                              children: [
                                Text(
                                  preset.label,
                                  style: TextStyle(
                                    color: p.textPrimary,
                                    fontSize: 13.5,
                                    fontWeight: FontWeight.w600,
                                  ),
                                ),
                                const SizedBox(height: 2),
                                Text(
                                  preset.description,
                                  style: TextStyle(
                                    color: p.textMuted,
                                    fontSize: 12,
                                  ),
                                ),
                              ],
                            ),
                          ),
                          if (preset == _proxyPreset)
                            Icon(
                              Icons.check_circle_rounded,
                              size: 18,
                              color: p.pillActiveBg,
                            ),
                        ],
                      ),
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

  void _openChannelsSheet() {
    final p = PrismPalette.of(context);
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(10, 0, 10, 10),
          child: SizedBox(
            height: MediaQuery.sizeOf(ctx).height * 0.72,
            child: PrismOpticalSurface(
              color: p.canvas,
              radius: PrismTheme.sheetRadius,
              elevatedShadow: true,
              child: ClipRRect(
                borderRadius: BorderRadius.circular(PrismTheme.sheetRadius),
                child: ChannelsScreen(
                  policy: widget.policy,
                  isTvMode: widget.isTvMode,
                  onOpenChannel: (item) {
                    Navigator.of(ctx).pop();
                    widget.onOpenChannel?.call(item);
                  },
                  onOpenSettings: () => Navigator.of(ctx).pop(),
                ),
              ),
            ),
          ),
        ),
      ),
    );
  }

  void _openBackupImportSheet() {
    final p = PrismPalette.of(context);
    final ctrl = TextEditingController();
    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: EdgeInsets.fromLTRB(
            10,
            0,
            10,
            MediaQuery.viewInsetsOf(ctx).bottom + 10,
          ),
          child: PrismOpticalSurface(
            color: p.sheet,
            radius: PrismTheme.sheetRadius,
            elevatedShadow: true,
            padding: const EdgeInsets.fromLTRB(20, 12, 20, 20),
            child: Column(
              mainAxisSize: MainAxisSize.min,
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                _SheetHandle(color: p.textMuted),
                const SizedBox(height: 14),
                Text(
                  'v5 备份流式导入',
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 17,
                    fontWeight: FontWeight.w700,
                  ),
                ),
                const SizedBox(height: 6),
                Text(
                  '支持粘贴 JSON 数组或 { "follows": [...] }，Rust 事务批量导入并实时推送顶栏进度流。',
                  style: TextStyle(color: p.textMuted, fontSize: 12.5),
                ),
                const SizedBox(height: 12),
                TextField(
                  controller: ctrl,
                  maxLines: 3,
                  style: TextStyle(color: p.textPrimary, fontSize: 12.5),
                  decoration: InputDecoration(
                    hintText: '留空可直接体验模拟流式迁移进度',
                    hintStyle: TextStyle(color: p.textMuted),
                    filled: true,
                    fillColor: p.pillIdleBg,
                    border: OutlineInputBorder(
                      borderRadius: BorderRadius.circular(16),
                      borderSide: BorderSide.none,
                    ),
                  ),
                ),
                const SizedBox(height: 12),
                ExpressivePressable(
                  onTap: () {
                    final raw = ctrl.text.trim();
                    if (raw.isNotEmpty) {
                      try {
                        jsonDecode(raw);
                      } on FormatException {
                        widget.onNotify?.call('JSON 格式有误，请检查后重试');
                        return;
                      }
                    }
                    Navigator.of(ctx).pop();
                    widget.onTriggerBackupImport?.call();
                  },
                  child: Container(
                    height: 44,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: p.pillActiveBg,
                      borderRadius:
                          BorderRadius.circular(PrismTheme.pillRadius),
                    ),
                    child: Text(
                      '开始流式导入',
                      style: TextStyle(
                        color: p.pillActiveFg,
                        fontSize: 13.5,
                        fontWeight: FontWeight.w700,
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
  }

  void _togglePrivateSpace() {
    HapticFeedback.mediumImpact();
    final next = !widget.policy.allowNsfw;
    widget.onPolicyChanged(widget.policy.copyWith(allowNsfw: next));
    widget.onNotify?.call(
      next ? '私密空间已解锁 · 顶栏可一键隐身' : '私密空间已清屏锁定',
    );
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final topPad = MediaQuery.paddingOf(context).top;
    final recCount =
        widget.activeRecordings.isEmpty ? 1 : widget.activeRecordings.length;

    return ListView(
      key: const PageStorageKey<String>('vault_v3_scroll'),
      padding: EdgeInsets.fromLTRB(16, topPad + 16, 16, 168),
      children: [
        // Editorial header
        Text(
          'STUDIO & VAULT',
          style: TextStyle(
            color: p.textMuted,
            fontSize: 11,
            fontWeight: FontWeight.w700,
            letterSpacing: 1.6,
          ),
        ),
        const SizedBox(height: 2),
        Text(
          '片库与中继',
          style: Theme.of(context).textTheme.headlineMedium,
        ),
        const SizedBox(height: 18),

        // 1. Flagship Aesthetic Switcher Card
        PrismOpticalSurface(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Icon(Icons.palette_outlined, size: 17, color: p.textPrimary),
                  const SizedBox(width: 8),
                  Text(
                    '视觉基调',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 14.5,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              Row(
                children: [
                  for (final item in PrismAesthetic.values) ...[
                    Expanded(
                      child: ExpressivePressable(
                        pressedScale: 0.94,
                        onTap: () => widget.onAestheticChanged?.call(item),
                        child: AnimatedContainer(
                          duration: const Duration(milliseconds: 180),
                          height: 40,
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: widget.aesthetic == item
                                ? p.pillActiveBg
                                : p.pillIdleBg,
                            borderRadius:
                                BorderRadius.circular(PrismTheme.pillRadius),
                          ),
                          child: Text(
                            item.label,
                            style: TextStyle(
                              color: widget.aesthetic == item
                                  ? p.pillActiveFg
                                  : p.pillIdleFg,
                              fontSize: 12.5,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                      ),
                    ),
                    if (item != PrismAesthetic.values.last)
                      const SizedBox(width: 8),
                  ],
                ],
              ),
            ],
          ),
        ),
        const SizedBox(height: 12),

        // 2. Zero-Copy Recording Telemetry Card
        PrismOpticalSurface(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Row(
                    children: [
                      Container(
                        width: 8,
                        height: 8,
                        decoration: BoxDecoration(
                          color: p.liveRed,
                          shape: BoxShape.circle,
                        ),
                      ),
                      const SizedBox(width: 8),
                      Text(
                        '零拷贝录制舱',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 14.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ],
                  ),
                  Text(
                    '$recCount 路就绪 · 0% 重编码',
                    style: TextStyle(
                      color: p.textMuted,
                      fontSize: 11.5,
                      fontFeatures: PrismTheme.tabularFeatures,
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              Container(
                padding: const EdgeInsets.all(12),
                decoration: BoxDecoration(
                  color: p.pillIdleBg,
                  borderRadius: BorderRadius.circular(18),
                ),
                child: Row(
                  children: [
                    Expanded(
                      child: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            '深夜黑胶木吉他不插电 · 民谣拾光',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              color: p.textPrimary,
                              fontSize: 13,
                              fontWeight: FontWeight.w600,
                            ),
                          ),
                          const SizedBox(height: 3),
                          Text(
                            'FLV 直写 · 00:24:16 · 648 MB · 8.4 Mbps',
                            style: TextStyle(
                              color: p.textMuted,
                              fontSize: 11.5,
                              fontFeatures: PrismTheme.tabularFeatures,
                            ),
                          ),
                        ],
                      ),
                    ),
                    const SizedBox(width: 8),
                    ExpressivePressable(
                      pressedScale: 0.92,
                      onTap: () => widget.onNotify?.call('已完成无损分片归档'),
                      child: Container(
                        padding: const EdgeInsets.symmetric(
                          horizontal: 12,
                          vertical: 7,
                        ),
                        decoration: BoxDecoration(
                          color: p.cardElevated,
                          borderRadius:
                              BorderRadius.circular(PrismTheme.pillRadius),
                          border: Border.all(color: p.specularBorder),
                        ),
                        child: Text(
                          '切分',
                          style: TextStyle(
                            color: p.textPrimary,
                            fontSize: 12,
                            fontWeight: FontWeight.w600,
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
        const SizedBox(height: 12),

        // 3. Encrypted Passports Card
        PrismOpticalSurface(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                mainAxisAlignment: MainAxisAlignment.spaceBetween,
                children: [
                  Text(
                    '站点通行证（本机加密）',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 14.5,
                      fontWeight: FontWeight.w700,
                    ),
                  ),
                  GestureDetector(
                    onTap: () => _openPassportSheet('Bilibili / Niconico'),
                    child: Text(
                      '添加账号',
                      style: TextStyle(
                        color: p.textMuted,
                        fontSize: 12,
                        fontWeight: FontWeight.w600,
                        decoration: TextDecoration.underline,
                        decorationColor: p.textMuted,
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              _PassportRow(
                dotColor: p.okGreen,
                title: 'Niconico · Bilibili · Twitch',
                trailing: '会话保活正常',
                onTap: () => _openPassportSheet('Niconico'),
              ),
              const SizedBox(height: 8),
              _PassportRow(
                dotColor: p.warnAmber,
                title: '海外地区验证站点通行证',
                trailing: '打开验证 →',
                highlightColor: p.warnAmber,
                onTap: () => _openPassportSheet('CHZZK'),
              ),
            ],
          ),
        ),
        const SizedBox(height: 12),

        // 4. Quick Utility Grid: IPTV EPG + Network + v5 Migration
        Row(
          children: [
            Expanded(
              child: ExpressivePressable(
                onTap: _openChannelsSheet,
                child: PrismOpticalSurface(
                  padding: const EdgeInsets.all(14),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Icon(
                        Icons.live_tv_rounded,
                        size: 20,
                        color: p.textPrimary,
                      ),
                      const SizedBox(height: 10),
                      Text(
                        'IPTV 与节目单',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 13.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        '${_subscriptions.length} 个订阅源 · EPG',
                        style: TextStyle(color: p.textMuted, fontSize: 12),
                      ),
                    ],
                  ),
                ),
              ),
            ),
            const SizedBox(width: 12),
            Expanded(
              child: ExpressivePressable(
                onTap: _openBackupImportSheet,
                child: PrismOpticalSurface(
                  padding: const EdgeInsets.all(14),
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Icon(
                        Icons.bolt_rounded,
                        size: 20,
                        color: p.textPrimary,
                      ),
                      const SizedBox(height: 10),
                      Text(
                        'v5 备份迁移',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 13.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        '事务写入 · 进度流',
                        style: TextStyle(color: p.textMuted, fontSize: 12),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ],
        ),
        const SizedBox(height: 12),

        // 5. Network & SSRF Preset Row
        ExpressivePressable(
          onTap: _openNetworkSheet,
          child: PrismOpticalSurface(
            padding: const EdgeInsets.all(16),
            child: Row(
              children: [
                Icon(Icons.shield_outlined, size: 20, color: p.textPrimary),
                const SizedBox(width: 12),
                Expanded(
                  child: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        '网络防护 · ${_proxyPreset.label}',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 14,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                      const SizedBox(height: 2),
                      Text(
                        _proxyPreset.description,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(color: p.textMuted, fontSize: 12),
                      ),
                    ],
                  ),
                ),
                Icon(Icons.chevron_right_rounded, color: p.textMuted),
              ],
            ),
          ),
        ),
        const SizedBox(height: 12),

        // 6. Stealth Private Space Vault Card
        PrismOpticalSurface(
          padding: const EdgeInsets.all(16),
          child: Column(
            children: [
              Row(
                children: [
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          '私密空间（生物识别保护）',
                          style: TextStyle(
                            color: p.textPrimary,
                            fontSize: 14.5,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                        const SizedBox(height: 3),
                        Text(
                          widget.policy.allowNsfw
                              ? '已解锁 · 顶栏支持一键隐身，切后台自动锁定'
                              : '默认零痕迹隐藏 · 客厅电视模式永久硬锁',
                          style: TextStyle(color: p.textMuted, fontSize: 12),
                        ),
                      ],
                    ),
                  ),
                  const SizedBox(width: 12),
                  ExpressivePressable(
                    pressedScale: 0.92,
                    onTap: _togglePrivateSpace,
                    child: Container(
                      height: 36,
                      padding: const EdgeInsets.symmetric(horizontal: 16),
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: widget.policy.allowNsfw
                            ? p.liveRed
                            : p.pillActiveBg,
                        borderRadius:
                            BorderRadius.circular(PrismTheme.pillRadius),
                      ),
                      child: Text(
                        widget.policy.allowNsfw ? '立即隐身' : '解锁',
                        style: TextStyle(
                          color: widget.policy.allowNsfw
                              ? Colors.white
                              : p.pillActiveFg,
                          fontSize: 12.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                  ),
                ],
              ),
              if (widget.policy.allowNsfw) ...[
                const SizedBox(height: 12),
                Divider(color: p.divider, height: 1),
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  title: Text(
                    '像素晶格防窥遮罩',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 13.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  subtitle: Text(
                    '零模糊开销保护封面，轻点后才揭开',
                    style: TextStyle(color: p.textMuted, fontSize: 12),
                  ),
                  value: widget.policy.blurNsfwThumbnails,
                  onChanged: (v) => widget.onPolicyChanged(
                    widget.policy.copyWith(blurNsfwThumbnails: v),
                  ),
                ),
                SwitchListTile(
                  contentPadding: EdgeInsets.zero,
                  title: Text(
                    '模拟客厅电视安全锁',
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 13.5,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                  subtitle: Text(
                    '开启后立即强制隐藏所有私密频道与订阅',
                    style: TextStyle(color: p.textMuted, fontSize: 12),
                  ),
                  value: widget.isTvMode,
                  onChanged: widget.onTvModePreviewChanged,
                ),
              ],
            ],
          ),
        ),
      ],
    );
  }
}

class _SheetHandle extends StatelessWidget {
  const _SheetHandle({required this.color});
  final Color color;

  @override
  Widget build(BuildContext context) {
    return Center(
      child: Container(
        width: 38,
        height: 4,
        decoration: BoxDecoration(
          color: color.withValues(alpha: 0.35),
          borderRadius: BorderRadius.circular(99),
        ),
      ),
    );
  }
}

class _PassportRow extends StatelessWidget {
  const _PassportRow({
    required this.dotColor,
    required this.title,
    required this.trailing,
    required this.onTap,
    this.highlightColor,
  });

  final Color dotColor;
  final String title;
  final String trailing;
  final VoidCallback onTap;
  final Color? highlightColor;

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return ExpressivePressable(
      pressedScale: 0.98,
      onTap: onTap,
      child: Container(
        padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 11),
        decoration: BoxDecoration(
          color: highlightColor != null
              ? highlightColor!.withValues(alpha: 0.12)
              : p.pillIdleBg,
          borderRadius: BorderRadius.circular(16),
        ),
        child: Row(
          children: [
            Container(
              width: 7,
              height: 7,
              decoration: BoxDecoration(
                color: dotColor,
                shape: BoxShape.circle,
              ),
            ),
            const SizedBox(width: 10),
            Expanded(
              child: Text(
                title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  color: highlightColor ?? p.textPrimary,
                  fontSize: 12.5,
                  fontWeight: FontWeight.w600,
                ),
              ),
            ),
            const SizedBox(width: 8),
            Text(
              trailing,
              style: TextStyle(
                color: highlightColor ?? p.textMuted,
                fontSize: 12,
                fontWeight: FontWeight.w600,
              ),
            ),
          ],
        ),
      ),
    );
  }
}
