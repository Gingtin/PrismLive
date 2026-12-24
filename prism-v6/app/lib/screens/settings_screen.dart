import 'dart:convert';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../bridge/platform_bridge.dart';
import '../bridge/prism_core_client.dart';
import '../models/prism_models.dart';
import '../theme/prism_spring.dart';
import '../theme/prism_theme.dart';
import 'channels_screen.dart';

enum NetworkProxyPreset {
  transparent('透明网关兼容', '自动放行 198.18.0.0/15 Fake-IP，同时拦截内网 SSRF'),
  system('跟随系统代理', '使用自定义 HTTP/SOCKS5 代理配置'),
  direct('直连模式', '绕过本地代理，直连上游直播 CDN');

  const NetworkProxyPreset(this.label, this.description);
  final String label;
  final String description;
}

/// Studio & Vault screen ("片库与中继") wired directly to `PrismCoreClient`
/// (`listActiveRecordings`, `getRelayStats`, `listAuthSessions`,
/// `getAuthLoginSpec` + Android visible HTTPS WebView, `importNetscapeCookies`,
/// `importV5FollowsChannel`, `exportFollowsJson`, `listPlugins`,
/// `setPluginEnabled`, `setContentFilterPolicy`, `setNetworkProxy`).
class SettingsScreen extends StatefulWidget {
  const SettingsScreen({
    super.key,
    required this.policy,
    required this.isTvMode,
    required this.themeMode,
    required this.onThemeModeChanged,
    required this.onPolicyChanged,
    required this.onTvModePreviewChanged,
    this.client,
    this.coreVersion,
    this.nativeConnected = false,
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
  final PrismCoreClient? client;
  final String? coreVersion;
  final bool nativeConnected;
  final PrismAesthetic aesthetic;
  final ValueChanged<PrismAesthetic>? onAestheticChanged;
  final List<String> activeRecordings;
  final ValueChanged<LiveCardItem>? onOpenChannel;
  final VoidCallback? onTriggerBackupImport;
  final ValueChanged<String>? onNotify;
  final void Function(NetworkProxyPreset preset, String? proxyUrl)?
  onProxyPresetChanged;

  @override
  State<SettingsScreen> createState() => _SettingsScreenState();
}

class _SettingsScreenState extends State<SettingsScreen> {
  NetworkProxyPreset _proxyPreset = NetworkProxyPreset.transparent;
  String _customProxyUrl = '';
  List<AccountSessionMetaDto> _authSessions = const [];
  List<PluginRecordDto> _plugins = const [];
  int _iptvSubCount = 0;
  final Map<String, RelayStatsDto> _recordingStats = {};

  static const _passportPlatforms = [
    ('bilibili', 'Bilibili'),
    ('niconico', 'Niconico'),
    ('chzzk', 'CHZZK'),
    ('twitch', 'Twitch'),
    ('fc2live', 'FC2 Live'),
    ('xiaohongshu', '小红书'),
  ];

  @override
  void initState() {
    super.initState();
    _refreshVaultState();
  }

  @override
  void didUpdateWidget(covariant SettingsScreen oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (oldWidget.client != widget.client ||
        oldWidget.policy.allowNsfw != widget.policy.allowNsfw ||
        oldWidget.activeRecordings.length != widget.activeRecordings.length) {
      _refreshVaultState();
    }
  }

  Future<void> _refreshVaultState() async {
    final c = widget.client;
    if (c == null) return;
    try {
      List<AccountSessionMetaDto> sessions = const [];
      try {
        sessions = await c.listAuthSessions();
      } on Object {
        // Vault may be unconfigured on preview/headless targets.
      }
      final plugins = await c.listPlugins(
        includePrivate: widget.policy.allowNsfw,
        isTvMode: widget.isTvMode,
      );
      final subs = await c.listIptvSubscriptions(
        policy: widget.policy,
        isTvMode: widget.isTvMode,
      );
      final stats = <String, RelayStatsDto>{};
      for (final sid in widget.activeRecordings) {
        final s = await c.getRelayStats(sid);
        if (s != null) stats[sid] = s;
      }
      if (!mounted) return;
      setState(() {
        _authSessions = sessions;
        _plugins = plugins;
        _iptvSubCount = subs.length;
        _recordingStats
          ..clear()
          ..addAll(stats);
      });
    } on Object {
      // Keep last known UI state.
    }
  }

  Future<void> _openPassportSheet(String platformId, String displayName) async {
    final p = PrismPalette.of(context);
    final c = widget.client;
    AuthLoginSpecDto? spec;
    if (c != null) {
      try {
        spec = await c.getAuthLoginSpec(platformId);
      } on Object {
        spec = null;
      }
    }
    if (!mounted) return;
    final cookieCtrl = TextEditingController();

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
                  '$displayName 官方通行证验证',
                  style: TextStyle(
                    color: p.textPrimary,
                    fontSize: 17,
                    fontWeight: FontWeight.w700,
                  ),
                ),
                const SizedBox(height: 6),
                Text(
                  spec != null
                      ? '登录页：${spec.loginUrl}\n会话 Cookie 仅经 XChaCha20-Poly1305 加密保存在本机 Android Keystore 保护库。'
                      : '该站点支持手动粘贴 Cookie 或导入 Netscape cookies.txt 并加密保存在本机。',
                  style: TextStyle(
                    color: p.textMuted,
                    fontSize: 12.5,
                    height: 1.45,
                  ),
                ),
                const SizedBox(height: 12),
                TextField(
                  controller: cookieCtrl,
                  maxLines: 2,
                  style: TextStyle(color: p.textPrimary, fontSize: 12),
                  decoration: InputDecoration(
                    hintText: '可选：粘贴 Cookie 头或 Netscape cookies.txt',
                    hintStyle: TextStyle(color: p.textMuted, fontSize: 12),
                    filled: true,
                    fillColor: p.pillIdleBg,
                    border: OutlineInputBorder(
                      borderRadius: BorderRadius.circular(16),
                      borderSide: BorderSide.none,
                    ),
                  ),
                ),
                const SizedBox(height: 12),
                if (spec != null) ...[
                  ExpressivePressable(
                    onTap: () async {
                      Navigator.of(ctx).pop();
                      final captured =
                          await PrismPlatformBridge.openWebViewLogin(
                            loginUrl: spec!.loginUrl,
                            cookieDomains: spec.cookieDomains,
                            requiredCookieNames: spec.requiredCookieNames,
                            successUrlHints: spec.successUrlHints,
                            userAgent: spec.userAgent,
                          );
                      if (captured == null || captured.isEmpty) {
                        widget.onNotify?.call('未获取到登录会话，可重试或粘贴 Cookie');
                        return;
                      }
                      try {
                        await c?.setAuthCookie(platformId, captured);
                        await _refreshVaultState();
                        widget.onNotify?.call('已加密保存 $displayName 通行证');
                      } on Object catch (e) {
                        widget.onNotify?.call('保存通行证失败：$e');
                      }
                    },
                    child: Container(
                      height: 44,
                      alignment: Alignment.center,
                      decoration: BoxDecoration(
                        color: p.pillActiveBg,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: Text(
                        '打开官方 HTTPS WebView 登录',
                        style: TextStyle(
                          color: p.pillActiveFg,
                          fontSize: 13.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                  ),
                  const SizedBox(height: 8),
                ],
                ExpressivePressable(
                  onTap: () async {
                    final raw = cookieCtrl.text.trim();
                    if (raw.isEmpty) {
                      widget.onNotify?.call('请先粘贴 Cookie 或 cookies.txt 内容');
                      return;
                    }
                    Navigator.of(ctx).pop();
                    try {
                      if (raw.contains('\t')) {
                        final count =
                            await c?.importNetscapeCookies(platformId, raw) ??
                            0;
                        widget.onNotify?.call(
                          '已导入 $count 条 $displayName Cookie',
                        );
                      } else {
                        await c?.setAuthCookie(platformId, raw);
                        widget.onNotify?.call('已加密保存 $displayName Cookie');
                      }
                      await _refreshVaultState();
                    } on Object catch (e) {
                      widget.onNotify?.call('保存失败：$e');
                    }
                  },
                  child: Container(
                    height: 42,
                    alignment: Alignment.center,
                    decoration: BoxDecoration(
                      color: p.pillIdleBg,
                      borderRadius: BorderRadius.circular(
                        PrismTheme.pillRadius,
                      ),
                      border: Border.all(color: p.specularBorder),
                    ),
                    child: Text(
                      '保存粘贴的凭据',
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 13,
                        fontWeight: FontWeight.w600,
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
    final proxyCtrl = TextEditingController(text: _customProxyUrl);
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
                TextField(
                  controller: proxyCtrl,
                  style: TextStyle(color: p.textPrimary, fontSize: 12.5),
                  decoration: InputDecoration(
                    hintText: '可选代理地址，如 http://127.0.0.1:7890 或 socks5://...',
                    hintStyle: TextStyle(color: p.textMuted, fontSize: 12),
                    filled: true,
                    fillColor: p.pillIdleBg,
                    border: OutlineInputBorder(
                      borderRadius: BorderRadius.circular(14),
                      borderSide: BorderSide.none,
                    ),
                  ),
                ),
                const SizedBox(height: 12),
                for (final preset in NetworkProxyPreset.values) ...[
                  ExpressivePressable(
                    pressedScale: 0.98,
                    onTap: () {
                      final entered = proxyCtrl.text.trim();
                      setState(() {
                        _proxyPreset = preset;
                        _customProxyUrl = entered;
                      });
                      final effectiveProxy =
                          preset == NetworkProxyPreset.direct || entered.isEmpty
                          ? null
                          : entered;
                      widget.onProxyPresetChanged?.call(preset, effectiveProxy);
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
                  client: widget.client,
                  policy: widget.policy,
                  isTvMode: widget.isTvMode,
                  onNotify: widget.onNotify,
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
    ).whenComplete(_refreshVaultState);
  }

  static const _pluginManifestTemplate = '''{
  "id": "custom_site",
  "name": "自定义扩展站点",
  "version": "0.1.0",
  "author": "local",
  "domains": [{ "kind": "custom", "value": "private" }],
  "content_rating": "nsfw",
  "allowed_hosts": ["example.com"],
  "auth_spec": {
    "platform_id": "custom_site",
    "login_url": "https://example.com/login",
    "cookie_domains": ["example.com"],
    "required_cookie_names": ["sessionid"],
    "success_url_hints": ["https://example.com/"],
    "user_agent": "Mozilla/5.0",
    "private_mode_required": true
  },
  "script_sha256_hex": "<填入 script.js 的 SHA-256>",
  "signature_hex": ""
}''';

  static const _pluginScriptTemplate = '''globalThis.getRoomInfo = (roomId) => {
  return { room_id: roomId, title: roomId, creator_name: roomId, is_live: true, content_rating: "nsfw" };
};
globalThis.getPlayResolution = (roomId) => {
  return {
    applied_quality_id: "auto",
    qualities: [{ id: "auto", label: "原画", sort_order: 100 }],
    lines: [{ line_id: "main", url: "https://example.com/" + roomId + ".m3u8", format: "hls", headers: {} }]
  };
};''';

  static String _sha256Hex(List<int> input) {
    const k = <int>[
      0x428a2f98,
      0x71374491,
      0xb5c0fbcf,
      0xe9b5dba5,
      0x3956c25b,
      0x59f111f1,
      0x923f82a4,
      0xab1c5ed5,
      0xd807aa98,
      0x12835b01,
      0x243185be,
      0x550c7dc3,
      0x72be5d74,
      0x80deb1fe,
      0x9bdc06a7,
      0xc19bf174,
      0xe49b69c1,
      0xefbe4786,
      0x0fc19dc6,
      0x240ca1cc,
      0x2de92c6f,
      0x4a7484aa,
      0x5cb0a9dc,
      0x76f988da,
      0x983e5152,
      0xa831c66d,
      0xb00327c8,
      0xbf597fc7,
      0xc6e00bf3,
      0xd5a79147,
      0x06ca6351,
      0x14292967,
      0x27b70a85,
      0x2e1b2138,
      0x4d2c6dfc,
      0x53380d13,
      0x650a7354,
      0x766a0abb,
      0x81c2c92e,
      0x92722c85,
      0xa2bfe8a1,
      0xa81a664b,
      0xc24b8b70,
      0xc76c51a3,
      0xd192e819,
      0xd6990624,
      0xf40e3585,
      0x106aa070,
      0x19a4c116,
      0x1e376c08,
      0x2748774c,
      0x34b0bcb5,
      0x391c0cb3,
      0x4ed8aa4a,
      0x5b9cca4f,
      0x682e6ff3,
      0x748f82ee,
      0x78a5636f,
      0x84c87814,
      0x8cc70208,
      0x90befffa,
      0xa4506ceb,
      0xbef9a3f7,
      0xc67178f2,
    ];
    int rotr(int x, int n) => ((x >> n) | (x << (32 - n))) & 0xffffffff;

    var h0 = 0x6a09e667;
    var h1 = 0xbb67ae85;
    var h2 = 0x3c6ef372;
    var h3 = 0xa54ff53a;
    var h4 = 0x510e527f;
    var h5 = 0x9b05688c;
    var h6 = 0x1f83d9ab;
    var h7 = 0x5be0cd19;

    final bitLen = input.length * 8;
    final msg = List<int>.from(input)..add(0x80);
    while ((msg.length % 64) != 56) {
      msg.add(0);
    }
    for (var i = 7; i >= 0; i--) {
      msg.add((bitLen >> (i * 8)) & 0xff);
    }
    final w = List<int>.filled(64, 0);
    for (var off = 0; off < msg.length; off += 64) {
      for (var i = 0; i < 16; i++) {
        w[i] =
            ((msg[off + i * 4] << 24) |
                (msg[off + i * 4 + 1] << 16) |
                (msg[off + i * 4 + 2] << 8) |
                msg[off + i * 4 + 3]) &
            0xffffffff;
      }
      for (var i = 16; i < 64; i++) {
        final s0 = rotr(w[i - 15], 7) ^ rotr(w[i - 15], 18) ^ (w[i - 15] >> 3);
        final s1 = rotr(w[i - 2], 17) ^ rotr(w[i - 2], 19) ^ (w[i - 2] >> 10);
        w[i] = (w[i - 16] + s0 + w[i - 7] + s1) & 0xffffffff;
      }
      var a = h0, b = h1, c = h2, d = h3, e = h4, f = h5, g = h6, h = h7;
      for (var i = 0; i < 64; i++) {
        final s1 = rotr(e, 6) ^ rotr(e, 11) ^ rotr(e, 25);
        final ch = (e & f) ^ ((~e & 0xffffffff) & g);
        final temp1 = (h + s1 + ch + k[i] + w[i]) & 0xffffffff;
        final s0 = rotr(a, 2) ^ rotr(a, 13) ^ rotr(a, 22);
        final maj = (a & b) ^ (a & c) ^ (b & c);
        final temp2 = (s0 + maj) & 0xffffffff;
        h = g;
        g = f;
        f = e;
        e = (d + temp1) & 0xffffffff;
        d = c;
        c = b;
        b = a;
        a = (temp1 + temp2) & 0xffffffff;
      }
      h0 = (h0 + a) & 0xffffffff;
      h1 = (h1 + b) & 0xffffffff;
      h2 = (h2 + c) & 0xffffffff;
      h3 = (h3 + d) & 0xffffffff;
      h4 = (h4 + e) & 0xffffffff;
      h5 = (h5 + f) & 0xffffffff;
      h6 = (h6 + g) & 0xffffffff;
      h7 = (h7 + h) & 0xffffffff;
    }
    return [
      h0,
      h1,
      h2,
      h3,
      h4,
      h5,
      h6,
      h7,
    ].map((v) => v.toRadixString(16).padLeft(8, '0')).join();
  }

  void _openImportPluginSheet() {
    final p = PrismPalette.of(context);
    final manifestCtrl = TextEditingController();
    final scriptCtrl = TextEditingController();
    var allowUnsigned = true;

    showModalBottomSheet<void>(
      context: context,
      isScrollControlled: true,
      backgroundColor: Colors.transparent,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setSheet) => SafeArea(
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
              child: SingleChildScrollView(
                child: Column(
                  mainAxisSize: MainAxisSize.min,
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    _SheetHandle(color: p.textMuted),
                    const SizedBox(height: 14),
                    Row(
                      children: [
                        Expanded(
                          child: Text(
                            '导入 QuickJS-NG 插件包',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: TextStyle(
                              color: p.textPrimary,
                              fontSize: 16.5,
                              fontWeight: FontWeight.w700,
                            ),
                          ),
                        ),
                        TextButton(
                          onPressed: () {
                            manifestCtrl.text = _pluginManifestTemplate;
                            scriptCtrl.text = _pluginScriptTemplate;
                          },
                          child: const Text('填入模板'),
                        ),
                      ],
                    ),
                    Text(
                      '插件仅运行在内存/请求受限的 QuickJS-NG 沙盒中，所有外链均受 allowed_hosts 与 SSRF 守卫保护；含私密分级插件须先解锁「私密空间」。',
                      style: TextStyle(
                        color: p.textMuted,
                        fontSize: 12,
                        height: 1.4,
                      ),
                    ),
                    const SizedBox(height: 10),
                    TextField(
                      controller: manifestCtrl,
                      maxLines: 5,
                      style: TextStyle(color: p.textPrimary, fontSize: 11.5),
                      decoration: InputDecoration(
                        hintText: '粘贴 manifest.json（含 script_sha256_hex）',
                        hintStyle: TextStyle(
                          color: p.textMuted,
                          fontSize: 11.5,
                        ),
                        filled: true,
                        fillColor: p.pillIdleBg,
                        border: OutlineInputBorder(
                          borderRadius: BorderRadius.circular(14),
                          borderSide: BorderSide.none,
                        ),
                      ),
                    ),
                    const SizedBox(height: 8),
                    TextField(
                      controller: scriptCtrl,
                      maxLines: 5,
                      style: TextStyle(color: p.textPrimary, fontSize: 11.5),
                      decoration: InputDecoration(
                        hintText: '粘贴 script.js 内容',
                        hintStyle: TextStyle(
                          color: p.textMuted,
                          fontSize: 11.5,
                        ),
                        filled: true,
                        fillColor: p.pillIdleBg,
                        border: OutlineInputBorder(
                          borderRadius: BorderRadius.circular(14),
                          borderSide: BorderSide.none,
                        ),
                      ),
                    ),
                    CheckboxListTile(
                      contentPadding: EdgeInsets.zero,
                      title: Text(
                        '允许本地未签名调试插件',
                        style: TextStyle(color: p.textPrimary, fontSize: 12.5),
                      ),
                      value: allowUnsigned,
                      onChanged: (v) =>
                          setSheet(() => allowUnsigned = v ?? false),
                    ),
                    ExpressivePressable(
                      onTap: () async {
                        final manifestRaw = manifestCtrl.text.trim();
                        final scriptRaw = scriptCtrl.text;
                        if (manifestRaw.isEmpty || scriptRaw.trim().isEmpty) {
                          widget.onNotify?.call(
                            '请先填写 manifest.json 与 script.js',
                          );
                          return;
                        }
                        try {
                          final scriptBytes = Uint8List.fromList(
                            utf8.encode(scriptRaw),
                          );
                          var effectiveManifest = manifestRaw;
                          if (allowUnsigned) {
                            final decoded = jsonDecode(manifestRaw);
                            if (decoded is Map<String, Object?>) {
                              final existing =
                                  decoded['script_sha256_hex']
                                      ?.toString()
                                      .trim() ??
                                  '';
                              if (existing.isEmpty ||
                                  existing.startsWith('<') ||
                                  existing == 'auto') {
                                decoded['script_sha256_hex'] = _sha256Hex(
                                  scriptBytes,
                                );
                                effectiveManifest = jsonEncode(decoded);
                              }
                            }
                          }
                          final rec = await widget.client?.installPluginBundle(
                            effectiveManifest,
                            scriptBytes,
                            allowUnsignedLocalDev: allowUnsigned,
                            policy: widget.policy,
                            isTvMode: widget.isTvMode,
                          );
                          if (!ctx.mounted) return;
                          Navigator.of(ctx).pop();
                          await _refreshVaultState();
                          widget.onNotify?.call(
                            '已安装并启用插件：${rec?.name ?? 'OK'}',
                          );
                        } on Object catch (e) {
                          widget.onNotify?.call('插件校验/安装失败：$e');
                        }
                      },
                      child: Container(
                        height: 44,
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: p.pillActiveBg,
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
                        ),
                        child: Text(
                          '校验并安装插件',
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
        ),
      ),
    );
  }

  List<(String, String)> get _mergedPassportPlatforms {
    final seen = <String>{};
    final out = <(String, String)>[];
    for (final plat in _passportPlatforms) {
      if (seen.add(plat.$1)) out.add(plat);
    }
    for (final pl in _plugins) {
      if (pl.authSpec != null && seen.add(pl.id)) {
        out.add((pl.id, '${pl.name}（插件）'));
      }
    }
    return out;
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
                  'v5 备份流式迁移',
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
                    hintText: '粘贴 JSON 备份内容，留空可导出当前关注列表',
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
                Row(
                  children: [
                    Expanded(
                      child: ExpressivePressable(
                        onTap: () async {
                          final raw = ctrl.text.trim();
                          if (raw.isEmpty) {
                            Navigator.of(ctx).pop();
                            widget.onTriggerBackupImport?.call();
                            return;
                          }
                          try {
                            jsonDecode(raw);
                          } on FormatException {
                            widget.onNotify?.call('JSON 格式有误，请检查后重试');
                            return;
                          }
                          Navigator.of(ctx).pop();
                          final c = widget.client;
                          if (c == null) return;
                          try {
                            final rep = await c.importV5FollowsChannel(
                              raw,
                              taskId:
                                  'import_${DateTime.now().millisecondsSinceEpoch}',
                            );
                            widget.onNotify?.call(
                              '导入完成：新增 ${rep.imported}，跳过 ${rep.skipped}',
                            );
                          } on Object catch (e) {
                            widget.onNotify?.call('导入失败：$e');
                          }
                        },
                        child: Container(
                          height: 44,
                          alignment: Alignment.center,
                          decoration: BoxDecoration(
                            color: p.pillActiveBg,
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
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
                    ),
                    const SizedBox(width: 8),
                    ExpressivePressable(
                      onTap: () async {
                        final c = widget.client;
                        if (c == null) return;
                        try {
                          final jsonStr = await c.exportFollowsJson(
                            policy: widget.policy,
                            isTvMode: widget.isTvMode,
                          );
                          await Clipboard.setData(ClipboardData(text: jsonStr));
                          if (!ctx.mounted) return;
                          Navigator.of(ctx).pop();
                          widget.onNotify?.call('已导出关注列表 JSON 到剪贴板');
                        } on Object catch (e) {
                          widget.onNotify?.call('导出失败：$e');
                        }
                      },
                      child: Container(
                        height: 44,
                        padding: const EdgeInsets.symmetric(horizontal: 16),
                        alignment: Alignment.center,
                        decoration: BoxDecoration(
                          color: p.pillIdleBg,
                          borderRadius: BorderRadius.circular(
                            PrismTheme.pillRadius,
                          ),
                        ),
                        child: Text(
                          '导出',
                          style: TextStyle(
                            color: p.textPrimary,
                            fontSize: 13,
                            fontWeight: FontWeight.w600,
                          ),
                        ),
                      ),
                    ),
                  ],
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
    widget.onNotify?.call(next ? '私密空间已解锁 · 顶栏可一键隐身' : '私密空间已清屏锁定');
  }

  String _formatBytes(int bytes) {
    if (bytes >= 1024 * 1024) {
      return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MB';
    }
    if (bytes >= 1024) {
      return '${(bytes / 1024).toStringAsFixed(0)} KB';
    }
    return '$bytes B';
  }

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    final topPad = MediaQuery.paddingOf(context).top;
    final recList = widget.activeRecordings;
    final statusBadge = widget.nativeConnected
        ? 'Rust 核心已连接 · ${widget.coreVersion ?? 'v6'}'
        : '离线预览模式 · ${widget.coreVersion ?? 'stub'}';

    return ListView(
      key: const PageStorageKey<String>('vault_v3_scroll'),
      padding: EdgeInsets.fromLTRB(16, topPad + 16, 16, 168),
      children: [
        // Editorial header + live Rust core status pill
        Row(
          mainAxisAlignment: MainAxisAlignment.spaceBetween,
          crossAxisAlignment: CrossAxisAlignment.end,
          children: [
            Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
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
              ],
            ),
            Container(
              padding: const EdgeInsets.symmetric(horizontal: 10, vertical: 5),
              decoration: BoxDecoration(
                color: p.pillIdleBg,
                borderRadius: BorderRadius.circular(PrismTheme.pillRadius),
                border: Border.all(color: p.specularBorder),
              ),
              child: Row(
                mainAxisSize: MainAxisSize.min,
                children: [
                  Container(
                    width: 6.5,
                    height: 6.5,
                    decoration: BoxDecoration(
                      shape: BoxShape.circle,
                      color: widget.nativeConnected ? p.okGreen : p.warnAmber,
                    ),
                  ),
                  const SizedBox(width: 6),
                  Text(
                    statusBadge,
                    style: TextStyle(
                      color: p.textPrimary,
                      fontSize: 11,
                      fontWeight: FontWeight.w600,
                    ),
                  ),
                ],
              ),
            ),
          ],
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
                            borderRadius: BorderRadius.circular(
                              PrismTheme.pillRadius,
                            ),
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

        // 2. Zero-Copy Recording Telemetry Card (live relay stats)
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
                          color: recList.isEmpty ? p.textMuted : p.liveRed,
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
                    '${recList.length} 路录制中 · 0% 重编码',
                    style: TextStyle(
                      color: p.textMuted,
                      fontSize: 11.5,
                      fontFeatures: PrismTheme.tabularFeatures,
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              if (recList.isEmpty)
                Container(
                  width: double.infinity,
                  padding: const EdgeInsets.all(12),
                  decoration: BoxDecoration(
                    color: p.pillIdleBg,
                    borderRadius: BorderRadius.circular(18),
                  ),
                  child: Text(
                    '当前无活跃录制；进入直播舞台点击「直录」即可启动零拷贝 FLV/HLS 落盘。',
                    style: TextStyle(color: p.textMuted, fontSize: 12),
                  ),
                )
              else
                for (final sid in recList) ...[
                  Container(
                    margin: const EdgeInsets.only(bottom: 8),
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
                                sid,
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
                                _recordingStats[sid] != null
                                    ? '${_recordingStats[sid]!.activeLineId} · ${_formatBytes(_recordingStats[sid]!.bytesTransferred)} · 切线 ${_recordingStats[sid]!.failoverCount}'
                                    : 'Rust StreamTee 直写中',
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
                          onTap: () async {
                            await widget.client?.stopZeroCopyRecord(sid);
                            widget.onNotify?.call('已停止录制：$sid');
                            await _refreshVaultState();
                          },
                          child: Container(
                            padding: const EdgeInsets.symmetric(
                              horizontal: 12,
                              vertical: 7,
                            ),
                            decoration: BoxDecoration(
                              color: p.cardElevated,
                              borderRadius: BorderRadius.circular(
                                PrismTheme.pillRadius,
                              ),
                              border: Border.all(color: p.specularBorder),
                            ),
                            child: Text(
                              '停止',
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
                  Text(
                    '已存 ${_authSessions.length} 个',
                    style: TextStyle(color: p.textMuted, fontSize: 12),
                  ),
                ],
              ),
              const SizedBox(height: 12),
              for (final plat in _mergedPassportPlatforms) ...[
                Builder(
                  builder: (_) {
                    final match = _authSessions
                        .where((s) => s.platformId == plat.$1)
                        .toList();
                    final valid =
                        match.isNotEmpty &&
                        match.first.status == AuthSessionStatus.valid;
                    return Padding(
                      padding: const EdgeInsets.only(bottom: 8),
                      child: _PassportRow(
                        dotColor: valid ? p.okGreen : p.warnAmber,
                        title: plat.$2,
                        trailing: valid ? '会话有效' : '打开验证 →',
                        highlightColor: valid ? null : p.warnAmber,
                        onTap: () => _openPassportSheet(plat.$1, plat.$2),
                      ),
                    );
                  },
                ),
              ],
            ],
          ),
        ),
        const SizedBox(height: 12),

        // 4. Quick Utility Grid: IPTV EPG + v5 Migration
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
                        '$_iptvSubCount 个订阅源 · EPG',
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
                      Icon(Icons.bolt_rounded, size: 20, color: p.textPrimary),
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

        // 5. Installed Plugins & Local Importer (QuickJS-NG Sandbox)
        PrismOpticalSurface(
          padding: const EdgeInsets.all(16),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Row(
                children: [
                  Expanded(
                    child: Text(
                      '扩展插件（QuickJS-NG）',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(
                        color: p.textPrimary,
                        fontSize: 14.5,
                        fontWeight: FontWeight.w700,
                      ),
                    ),
                  ),
                  const SizedBox(width: 8),
                  ExpressivePressable(
                    pressedScale: 0.94,
                    onTap: _openImportPluginSheet,
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 11,
                        vertical: 5,
                      ),
                      decoration: BoxDecoration(
                        color: p.pillActiveBg,
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
                      ),
                      child: Text(
                        '+ 导入插件',
                        style: TextStyle(
                          color: p.pillActiveFg,
                          fontSize: 11.5,
                          fontWeight: FontWeight.w700,
                        ),
                      ),
                    ),
                  ),
                ],
              ),
              const SizedBox(height: 8),
              if (_plugins.isEmpty)
                Text(
                  '暂未安装扩展插件。可将本地站点封装为 manifest.json + script.js 导入（私密分级插件仅在解锁「私密空间」后可见并自动卸载）。',
                  style: TextStyle(
                    color: p.textMuted,
                    fontSize: 12,
                    height: 1.45,
                  ),
                )
              else
                for (final pl in _plugins)
                  Padding(
                    padding: const EdgeInsets.only(top: 6),
                    child: Row(
                      children: [
                        Expanded(
                          child: Column(
                            crossAxisAlignment: CrossAxisAlignment.start,
                            children: [
                              Text(
                                '${pl.name} · v${pl.version}',
                                style: TextStyle(
                                  color: p.textPrimary,
                                  fontSize: 13,
                                  fontWeight: FontWeight.w600,
                                ),
                              ),
                              Text(
                                pl.contentRating == ContentRating.nsfw
                                    ? '私密隔离 · ${pl.id}'
                                    : pl.id,
                                style: TextStyle(
                                  color: p.textMuted,
                                  fontSize: 11.5,
                                ),
                              ),
                            ],
                          ),
                        ),
                        if (pl.authSpec != null)
                          IconButton(
                            tooltip: '配置通行证',
                            icon: Icon(
                              Icons.key_rounded,
                              size: 18,
                              color: p.warnAmber,
                            ),
                            onPressed: () => _openPassportSheet(pl.id, pl.name),
                          ),
                        IconButton(
                          tooltip: '删除插件',
                          icon: Icon(
                            Icons.delete_outline_rounded,
                            size: 18,
                            color: p.textMuted,
                          ),
                          onPressed: () async {
                            await widget.client?.deletePlugin(pl.id);
                            await _refreshVaultState();
                            widget.onNotify?.call('已删除插件 ${pl.name}');
                          },
                        ),
                        Switch(
                          value: pl.enabled,
                          onChanged: (v) async {
                            await widget.client?.setPluginEnabled(
                              pl.id,
                              v,
                              policy: widget.policy,
                              isTvMode: widget.isTvMode,
                            );
                            await _refreshVaultState();
                          },
                        ),
                      ],
                    ),
                  ),
            ],
          ),
        ),
        const SizedBox(height: 12),

        // 6. Network & SSRF Preset Row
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
                        _customProxyUrl.isNotEmpty &&
                                _proxyPreset != NetworkProxyPreset.direct
                            ? '代理：$_customProxyUrl'
                            : _proxyPreset.description,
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

        // 7. Stealth Private Space Vault Card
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
                        borderRadius: BorderRadius.circular(
                          PrismTheme.pillRadius,
                        ),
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
