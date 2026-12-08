import 'dart:async';

import 'package:file_picker/file_picker.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:live_plugin_runtime/live_plugin_runtime.dart';
import 'package:live_ui/live_ui.dart';
import 'package:pure_live/app/plugins.dart';
import 'package:pure_live/app/services.dart';
import 'package:pure_live/i18n/i18n.dart';
import 'package:pure_live/routes/app_navigator.dart';
import 'package:pure_live/routes/route_args.dart';

/// Settings page for installing, trusting, logging in, and managing external plugins.
class PluginsPage extends ConsumerStatefulWidget {
  /// Creates the plugins page.
  const new({required this.route, this.onBack, super.key});

  /// Navigation route args.
  final RouteArgs route;

  /// Back callback inside two-pane settings.
  final VoidCallback? onBack;

  @override
  ConsumerState<PluginsPage> createState() => _PluginsPageState();
}

class _PluginsPageState extends ConsumerState<PluginsPage> {
  bool _busy = false;

  PluginHostController get _controller => ref.read(pluginHostProvider);

  Future<void> _installFromFile() async {
    if (_busy) return;
    final picked = await FilePicker.platform.pickFiles(
      dialogTitle: '选择外部插件包 (.json / .prismplugin)',
      type: FileType.custom,
      allowedExtensions: const ['json', 'prismplugin'],
    );
    final path = picked?.files.singleOrNull?.path;
    if (path == null || !mounted) return;

    setState(() => _busy = true);
    try {
      final bundle = await _controller.inspectFile(path);
      if (!mounted) return;
      await _confirmAndInstall(bundle);
    } on Object catch (e) {
      AppNavigator.toast('插件解析失败：$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _installFromUrl() async {
    if (_busy) return;
    final urlController = TextEditingController();
    final urlText = await showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: const Text('从 URL 安装外部插件'),
        content: TextField(
          controller: urlController,
          autofocus: true,
          decoration: const InputDecoration(
            labelText: '插件清单链接 (HTTPS)',
            hintText: 'https://example.com/plugin.prismplugin.json',
          ),
        ),
        actions: [
          TextButton(onPressed: () => Navigator.pop(ctx), child: Text(i18n('cancel'))),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, urlController.text.trim()),
            child: const Text('解析'),
          ),
        ],
      ),
    );
    urlController.dispose();
    if (urlText == null || urlText.isEmpty || !mounted) return;

    final uri = Uri.tryParse(urlText);
    if (uri == null || !uri.hasScheme) {
      AppNavigator.toast('请输入有效的 HTTPS 插件链接');
      return;
    }

    setState(() => _busy = true);
    try {
      final http = ref.read(appServicesProvider).http;
      final bundle = await _controller.inspectUrl(uri, http: http);
      if (!mounted) return;
      await _confirmAndInstall(bundle);
    } on Object catch (e) {
      AppNavigator.toast('插件下载或解析失败：$e');
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _confirmAndInstall(PluginBundle initial) async {
    var markPrivate = initial.effectivePrivate;
    final unlocked = _controller.privacyUnlocked;
    final confirmed = await showDialog<bool>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (context, setModalState) {
          final scheme = Theme.of(context).colorScheme;
          final m = initial.manifest;
          final hasOfficialSig = m.signature.isNotEmpty;
          return AlertDialog(
            title: Text('安装外部插件：${m.name}'),
            content: SingleChildScrollView(
              child: Column(
                mainAxisSize: MainAxisSize.min,
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text('ID：${m.id} · 版本：${m.version} · 作者：${m.author}', style: context.textStyles.t13),
                  const SizedBox(height: 6),
                  Text(
                    '允许访问域名：${m.allowedDomains.isEmpty ? "无" : m.allowedDomains.join(", ")}',
                    style: context.textStyles.t12.copyWith(color: scheme.onSurfaceVariant),
                  ),
                  const SizedBox(height: 6),
                  Text(
                    hasOfficialSig ? '签名状态：已携带 Ed25519 签名' : '签名状态：未签名 / 社区自建插件（请确认来源可信）',
                    style: context.textStyles.t12.copyWith(
                      color: hasOfficialSig ? scheme.primary : LiveSemanticColors.warning(scheme.brightness),
                    ),
                  ),
                  if (unlocked) ...[
                    const SizedBox(height: 10),
                    SwitchListTile.adaptive(
                      key: const ValueKey('plugin-install-private-toggle'),
                      contentPadding: EdgeInsets.zero,
                      dense: true,
                      value: markPrivate,
                      onChanged: (v) => setModalState(() => markPrivate = v),
                      title: Text('仅在隐私模式下可见', style: context.textStyles.t13),
                    ),
                  ],
                ],
              ),
            ),
            actions: [
              TextButton(onPressed: () => Navigator.pop(ctx, false), child: Text(i18n('cancel'))),
              FilledButton(
                key: const ValueKey('plugin-install-confirm'),
                onPressed: () => Navigator.pop(ctx, true),
                child: const Text('信任并安装'),
              ),
            ],
          );
        },
      ),
    );
    if (confirmed != true || !mounted) return;
    if (markPrivate && !_controller.privacyUnlocked) {
      AppNavigator.toast('隐私模式已锁定，已取消私有插件安装');
      return;
    }

    final finalBundle = initial.copyWith(
      userMarkedPrivate: markPrivate,
      allowUntrusted: initial.manifest.signature.isEmpty,
    );
    await _controller.installBundle(finalBundle);
    AppNavigator.toast('已安装插件：${finalBundle.manifest.name}');
  }

  Future<void> _configureCookie(PluginBundle bundle) async {
    final id = bundle.manifest.id;
    final current = _controller.cookieFor(id) ?? '';
    final cookieController = TextEditingController(text: current);
    final saved = await showDialog<String>(
      context: context,
      builder: (ctx) {
        final scheme = Theme.of(ctx).colorScheme;
        return AlertDialog(
          title: Text('${bundle.manifest.name} · 登录凭证'),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(
                bundle.effectivePrivate
                    ? '该凭证仅驻留内存并在退出隐私模式时自动清空，不会写入公共账号库。'
                    : '该凭证仅注入到插件声明的认证域名（${bundle.manifest.authDomains.join(", ")}）。',
                style: ctx.textStyles.t12.copyWith(color: scheme.onSurfaceVariant),
              ),
              if (bundle.manifest.loginUrl != null) ...[
                const SizedBox(height: 6),
                Text(
                  '登录地址：${bundle.manifest.loginUrl}',
                  style: ctx.textStyles.t12.copyWith(color: scheme.primary),
                ),
              ],
              const SizedBox(height: 12),
              TextField(
                key: const ValueKey('plugin-cookie-input'),
                controller: cookieController,
                maxLines: 3,
                style: ctx.textStyles.t13,
                decoration: const InputDecoration(
                  labelText: 'Cookie / Token',
                  hintText: 'session_id=...; token=...',
                ),
              ),
            ],
          ),
          actions: [
            if (current.isNotEmpty)
              TextButton(
                onPressed: () => Navigator.pop(ctx, ''),
                child: const Text('清除凭证'),
              ),
            TextButton(onPressed: () => Navigator.pop(ctx), child: Text(i18n('cancel'))),
            FilledButton(
              key: const ValueKey('plugin-cookie-save'),
              onPressed: () => Navigator.pop(ctx, cookieController.text.trim()),
              child: Text(i18n('confirm')),
            ),
          ],
        );
      },
    );
    cookieController.dispose();
    if (saved == null || !mounted) return;
    await _controller.saveCookie(id, saved);
    AppNavigator.toast(saved.isEmpty ? '已清除登录凭证' : '已保存隔离登录凭证');
  }

  @override
  Widget build(BuildContext context) {
    final controller = ref.watch(pluginHostProvider);
    return Scaffold(
      appBar: AppBar(
        leading: widget.onBack != null ? IconButton(icon: const Icon(AppIcons.back), onPressed: widget.onBack) : null,
        title: const Text('外部插件扩展'),
      ),
      body: ListenableBuilder(
        listenable: controller,
        builder: (context, _) {
          final bundles = controller.visibleBundles;
          final scheme = Theme.of(context).colorScheme;
          return ListView(
            padding: const EdgeInsets.all(16),
            children: [
              SettingsGroup(
                title: '安装外部插件',
                first: true,
                children: [
                  SettingsLinkRow(
                    key: const ValueKey('plugin-install-file'),
                    icon: AppIcons.localPlaylistFile,
                    title: '从本地文件安装',
                    subtitle: '选择 .json 或 .prismplugin 插件包',
                    onTap: _busy ? null : () => unawaited(_installFromFile()),
                  ),
                  SettingsLinkRow(
                    key: const ValueKey('plugin-install-url'),
                    icon: AppIcons.networkSource,
                    title: '从 HTTPS 链接安装',
                    subtitle: '拉取远程声明式规则或签名插件包',
                    onTap: _busy ? null : () => unawaited(_installFromUrl()),
                  ),
                ],
              ),
              const SizedBox(height: 16),
              if (bundles.isEmpty)
                Padding(
                  padding: const EdgeInsets.symmetric(vertical: 32, horizontal: 16),
                  child: Column(
                    children: [
                      Icon(AppIcons.releaseFile, size: 40, color: scheme.onSurfaceVariant),
                      const SizedBox(height: 12),
                      Text('暂未安装外部插件', style: context.textStyles.t15.emphasis),
                      const SizedBox(height: 4),
                      Text(
                        '支持纯 Dart 声明式 HTTP+JSON/Regex 插件；标记为私有的插件仅在解锁隐私模式后加载。',
                        textAlign: TextAlign.center,
                        style: context.textStyles.t12.copyWith(color: scheme.onSurfaceVariant),
                      ),
                    ],
                  ),
                )
              else
                SettingsGroup(
                  title: '已安装插件 (${bundles.length})',
                  children: [
                    for (final bundle in bundles)
                      ListTile(
                        key: ValueKey('plugin-item-${bundle.manifest.id}'),
                        leading: Icon(
                          bundle.effectivePrivate ? AppIcons.infoLine : AppIcons.releaseFile,
                          color: scheme.primary,
                        ),
                        title: Text(
                          '${bundle.manifest.name} (v${bundle.manifest.version})',
                          style: context.textStyles.t14.emphasis,
                        ),
                        subtitle: Text(
                          '${bundle.manifest.id} · ${bundle.effectivePrivate ? "隐私隔离" : "公开"}'
                          '${bundle.manifest.requiresAuth ? " · 支持 Cookie 登录" : ""}',
                          style: context.textStyles.t12.copyWith(color: scheme.onSurfaceVariant),
                        ),
                        trailing: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            if (bundle.manifest.requiresAuth || bundle.manifest.authDomains.isNotEmpty)
                              IconButton(
                                key: ValueKey('plugin-auth-${bundle.manifest.id}'),
                                tooltip: '登录凭证 / Cookie',
                                icon: Icon(AppIcons.settingsPreferPlatform, color: scheme.primary),
                                onPressed: () => unawaited(_configureCookie(bundle)),
                              ),
                            IconButton(
                              key: ValueKey('plugin-uninstall-${bundle.manifest.id}'),
                              tooltip: '卸载',
                              icon: Icon(AppIcons.delete, color: scheme.error),
                              onPressed: () => unawaited(controller.uninstall(bundle.manifest.id)),
                            ),
                          ],
                        ),
                      ),
                  ],
                ),
            ],
          );
        },
      ),
    );
  }
}
