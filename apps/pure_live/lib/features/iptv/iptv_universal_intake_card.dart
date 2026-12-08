import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';
import 'package:live_iptv/live_iptv.dart';
import 'package:live_ui/live_ui.dart';
import 'package:pure_live/features/iptv/iptv_import.dart';
import 'package:pure_live/features/privacy/private_mode_manager.dart';

/// Callback triggered when the user confirms importing an analyzed [preview].
typedef IptvUniversalIntakeSubmit = Future<void> Function(
  SourceIntakePreview preview, {
  required String name,
  required bool includeEpg,
  bool isPrivate,
});

/// Paste-to-recognize universal source intake card powered by [SourceIntakeEngine].
///
/// Automatically detects M3U/TXT playlists, messy clipboard lists, direct stream
/// links, GitHub/Gitee/GitLab `blob` links (rewritten to `raw`), TVBox JSON
/// `lives` configs, and Xtream Codes credentials (`get.php` -> M3U Plus + EPG),
/// and reveals a live UDPXY gateway box whenever multicast (`rtp://`/`udp://`)
/// streams are detected.
class IptvUniversalIntakeCard extends StatefulWidget {
  /// Creates the universal intake card.
  const new({required this.onImport, this.busy = false, this.initialText = '', super.key});

  /// Invoked when the user taps the primary import button.
  final IptvUniversalIntakeSubmit onImport;

  /// Disables submission while another import is running.
  final bool busy;

  /// Optional prefilled text (useful for tests or deep links).
  final String initialText;

  @override
  State<IptvUniversalIntakeCard> createState() => _IptvUniversalIntakeCardState();
}

class _IptvUniversalIntakeCardState extends State<IptvUniversalIntakeCard> {
  late final TextEditingController _input = TextEditingController(text: widget.initialText);
  final TextEditingController _name = TextEditingController();
  final TextEditingController _udpxy = TextEditingController();
  final TextEditingController _mirror = TextEditingController();

  SourceIntakePreview _preview = const SourceIntakePreview(kind: SourceIntakeKind.unknown);
  bool _includeEpg = true;
  bool _isPrivate = false;
  bool _submitting = false;
  bool _wasUnlocked = PrivateModeManager.instance.isUnlocked;

  @override
  void initState() {
    super.initState();
    PrivateModeManager.instance.addListener(_onPrivacyChanged);
    _input.addListener(_reanalyze);
    _udpxy.addListener(_reanalyze);
    _mirror.addListener(_reanalyze);
    if (widget.initialText.isNotEmpty) _reanalyze();
  }

  void _onPrivacyChanged() {
    final nowUnlocked = PrivateModeManager.instance.isUnlocked;
    final justLocked = _wasUnlocked && !nowUnlocked;
    _wasUnlocked = nowUnlocked;
    if (!mounted) return;
    if (justLocked) {
      setState(() {
        _isPrivate = false;
        _clear();
      });
    } else {
      setState(() {});
    }
  }

  @override
  void dispose() {
    PrivateModeManager.instance.removeListener(_onPrivacyChanged);
    _input.dispose();
    _name.dispose();
    _udpxy.dispose();
    _mirror.dispose();
    super.dispose();
  }

  bool get _hasGithubUrl {
    final text = _input.text.toLowerCase();
    return text.contains('github.com/') || text.contains('raw.githubusercontent.com/');
  }

  bool get _wasBlobRewritten {
    final lower = _input.text.toLowerCase();
    return lower.contains('/blob/') &&
        _preview.subscriptionUrls.any(
          (url) => url.contains('raw.githubusercontent.com/') || url.contains('/raw/') || url.contains('/-/raw/'),
        );
  }

  void _reanalyze() {
    final next = SourceIntakeEngine.inspect(
      _input.text,
      udpxyGateway: _udpxy.text.trim().isEmpty ? null : _udpxy.text.trim(),
      githubMirrorPrefix: _mirror.text.trim().isEmpty ? null : _mirror.text.trim(),
    );
    if (mounted) {
      setState(() => _preview = next);
    }
  }

  Future<void> _pasteFromClipboard() async {
    final data = await Clipboard.getData(Clipboard.kTextPlain);
    final text = data?.text?.trim() ?? '';
    if (text.isEmpty || !mounted) return;
    _input.text = text;
    _input.selection = TextSelection.collapsed(offset: text.length);
  }

  void _clear() {
    _input.clear();
    _name.clear();
  }

  String _defaultNameFor(SourceIntakePreview preview) => switch (preview.kind) {
    SourceIntakeKind.xtreamCodes => 'Xtream 订阅',
    SourceIntakeKind.tvboxLives => 'TVBox 直播源',
    SourceIntakeKind.subscriptionUrls => '网络订阅源',
    SourceIntakeKind.m3uPlaylist => 'M3U 播放列表',
    SourceIntakeKind.txtPlaylist => 'TXT 播放列表',
    SourceIntakeKind.mixedLines => '快速导入源',
    SourceIntakeKind.singleStream => preview.channels.firstOrNull?.displayName ?? '单条直播流',
    SourceIntakeKind.unknown => '自定义源',
  };

  String _kindLabel(SourceIntakeKind kind) => switch (kind) {
    SourceIntakeKind.xtreamCodes => '已识别：Xtream Codes（自动派生 M3U + EPG）',
    SourceIntakeKind.tvboxLives => '已识别：TVBox / 影视仓配置',
    SourceIntakeKind.subscriptionUrls => '已识别：远程订阅源',
    SourceIntakeKind.m3uPlaylist => '已识别：M3U / M3U Plus 文本',
    SourceIntakeKind.txtPlaylist => '已识别：TXT 分组文本',
    SourceIntakeKind.mixedLines => '已识别：自由粘贴线路',
    SourceIntakeKind.singleStream => '已识别：单条直播流直链',
    SourceIntakeKind.unknown => '未识别到有效链接或频道文本',
  };

  Future<void> _submit() async {
    if (_preview.isEmpty || _submitting || widget.busy) return;
    setState(() => _submitting = true);
    try {
      final resolvedName = _name.text.trim().isEmpty ? _defaultNameFor(_preview) : _name.text.trim();
      await widget.onImport(
        _preview,
        name: resolvedName,
        includeEpg: _includeEpg,
        isPrivate: _isPrivate && PrivateModeManager.instance.isUnlocked,
      );
      if (mounted) {
        _clear();
      }
    } finally {
      if (mounted) setState(() => _submitting = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final theme = Theme.of(context);
    final scheme = theme.colorScheme;
    final tokens =
        theme.extension<PureLiveTokens>() ??
        (theme.brightness == Brightness.dark ? PureLiveTokens.darkCinema : PureLiveTokens.cleanLight);
    final hasInput = _input.text.trim().isNotEmpty;
    final actionable = !_preview.isEmpty;
    final disabled = widget.busy || _submitting;

    return Card(
      key: const ValueKey('iptv-universal-intake-card'),
      color: theme.brightness == Brightness.dark ? tokens.surfaceElevated : scheme.surfaceContainerLowest,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(tokens.cardRadius),
        side: BorderSide(color: actionable ? scheme.primary.withValues(alpha: 0.45) : tokens.cardBorderSubtle),
      ),
      child: Padding(
        padding: const EdgeInsets.all(16),
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          mainAxisSize: MainAxisSize.min,
          children: [
            Row(
              children: [
                Icon(AppIcons.pasteText, size: 20, color: scheme.primary),
                const SizedBox(width: 8),
                Expanded(child: Text('万能导源 · 粘贴即识别', style: context.textStyles.t15.emphasis)),
                TextButton.icon(
                  key: const ValueKey('iptv-universal-intake-paste'),
                  onPressed: disabled ? null : () => unawaited(_pasteFromClipboard()),
                  icon: const Icon(AppIcons.pasteText, size: 16),
                  label: const Text('一键粘贴'),
                ),
                if (hasInput)
                  IconButton(
                    key: const ValueKey('iptv-universal-intake-clear'),
                    tooltip: '清空',
                    onPressed: disabled ? null : _clear,
                    icon: const Icon(AppIcons.clearField, size: 18),
                  ),
              ],
            ),
            const SizedBox(height: 4),
            Text(
              '支持 M3U/TXT 订阅链接、GitHub/Gitee 网页链接自动转 Raw、TVBox JSON、Xtream Codes 链接或杂乱文本粘贴。',
              style: context.textStyles.t12.copyWith(color: scheme.onSurfaceVariant),
            ),
            const SizedBox(height: 12),
            TextField(
              key: const ValueKey('iptv-universal-intake-input'),
              controller: _input,
              enabled: !disabled,
              minLines: 2,
              maxLines: 5,
              style: context.textStyles.t13,
              decoration: iptvFieldDecoration(
                context,
                label: '粘贴订阅链接、Xtream 地址、TVBox JSON 或频道文本',
                hint: 'https://github.com/.../blob/main/live.m3u 或 CCTV-1,http://...',
              ),
            ),
            if (hasInput) ...[
              const SizedBox(height: 12),
              _PreviewSummaryBanner(
                preview: _preview,
                kindLabel: _kindLabel(_preview.kind),
                wasBlobRewritten: _wasBlobRewritten,
              ),
            ],
            if (_preview.multicastLineCount > 0) ...[
              const SizedBox(height: 10),
              TextField(
                key: const ValueKey('iptv-universal-intake-udpxy'),
                controller: _udpxy,
                enabled: !disabled,
                style: context.textStyles.t13,
                decoration: iptvFieldDecoration(
                  context,
                  label: '检测到组播流，可选填 UDPXY 网关自动转换',
                  hint: 'http://192.168.5.2:4022',
                ),
              ),
            ],
            if (_hasGithubUrl) ...[
              const SizedBox(height: 10),
              TextField(
                key: const ValueKey('iptv-universal-intake-mirror'),
                controller: _mirror,
                enabled: !disabled,
                style: context.textStyles.t13,
                decoration: iptvFieldDecoration(context, label: 'GitHub 镜像加速前缀（可选）', hint: 'https://ghfast.top/'),
              ),
            ],
            if (actionable) ...[
              const SizedBox(height: 10),
              TextField(
                key: const ValueKey('iptv-universal-intake-name'),
                controller: _name,
                enabled: !disabled,
                style: context.textStyles.t13,
                decoration: iptvFieldDecoration(context, label: '源名称（留空自动命名）', hint: _defaultNameFor(_preview)),
              ),
              if (_preview.epgUrls.isNotEmpty) ...[
                const SizedBox(height: 8),
                SwitchListTile.adaptive(
                  key: const ValueKey('iptv-universal-intake-epg-toggle'),
                  contentPadding: EdgeInsets.zero,
                  dense: true,
                  value: _includeEpg,
                  onChanged: disabled ? null : (v) => setState(() => _includeEpg = v),
                  title: Text('同步导入识别到的 ${_preview.epgUrls.length} 个 EPG 节目单', style: context.textStyles.t13),
                  secondary: Icon(AppIcons.guide, size: 18, color: scheme.primary),
                ),
              ],
              if (PrivateModeManager.instance.isUnlocked) ...[
                const SizedBox(height: 4),
                SwitchListTile.adaptive(
                  key: const ValueKey('iptv-universal-intake-private-toggle'),
                  contentPadding: EdgeInsets.zero,
                  dense: true,
                  value: _isPrivate,
                  onChanged: disabled ? null : (v) => setState(() => _isPrivate = v),
                  title: Text('仅在隐私模式下可见（导入至私密空间）', style: context.textStyles.t13),
                  secondary: Icon(AppIcons.infoLine, size: 18, color: scheme.primary),
                ),
              ],
              const SizedBox(height: 12),
              FilledButton.icon(
                key: const ValueKey('iptv-universal-intake-submit'),
                onPressed: disabled ? null : () => unawaited(_submit()),
                icon: _submitting
                    ? const SizedBox.square(dimension: 16, child: CircularProgressIndicator(strokeWidth: 2))
                    : const Icon(AppIcons.playlistAdd, size: 18),
                label: Text(_submitting ? '正在导入…' : '立即导入'),
              ),
            ],
          ],
        ),
      ),
    );
  }
}

class _PreviewSummaryBanner extends StatelessWidget {
  const new({required this.preview, required this.kindLabel, required this.wasBlobRewritten});

  final SourceIntakePreview preview;
  final String kindLabel;
  final bool wasBlobRewritten;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final actionable = !preview.isEmpty;
    final bg = actionable
        ? scheme.primaryContainer.withValues(alpha: 0.45)
        : scheme.errorContainer.withValues(alpha: 0.45);
    final fg = actionable ? scheme.onPrimaryContainer : scheme.onErrorContainer;

    final details = <String>[
      if (preview.subscriptionUrls.isNotEmpty) '订阅链接 ${preview.subscriptionUrls.length} 条',
      if (preview.epgUrls.isNotEmpty) 'EPG ${preview.epgUrls.length} 条',
      if (preview.rawEntryCount > 0) '线路 ${preview.rawEntryCount} 条 → 聚合 ${preview.deduplicatedChannelCount} 频道',
      if (wasBlobRewritten) '已自动转换 Raw 直链',
      if (preview.multicastLineCount > 0) '含 ${preview.multicastLineCount} 条组播',
      if (preview.ipv6LineCount > 0) '含 ${preview.ipv6LineCount} 条 IPv6',
      if (preview.customHeaderLineCount > 0) '保留 ${preview.customHeaderLineCount} 条防盗链头',
    ];

    return Container(
      key: const ValueKey('iptv-universal-intake-badge'),
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 10),
      decoration: BoxDecoration(color: bg, borderRadius: BorderRadius.circular(10)),
      child: Column(
        crossAxisAlignment: CrossAxisAlignment.start,
        mainAxisSize: MainAxisSize.min,
        children: [
          Row(
            children: [
              Icon(actionable ? AppIcons.selected : AppIcons.info, size: 16, color: fg),
              const SizedBox(width: 6),
              Expanded(
                child: Text(kindLabel, style: context.textStyles.t13.emphasis.copyWith(color: fg)),
              ),
            ],
          ),
          if (details.isNotEmpty) ...[
            const SizedBox(height: 4),
            Text(details.join(' · '), style: context.textStyles.t12.copyWith(color: fg)),
          ],
        ],
      ),
    );
  }
}
