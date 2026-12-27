import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'bridge/ffi_prism_core_client.dart';
import 'bridge/platform_bridge.dart';
import 'bridge/prism_core_client.dart';
import 'models/prism_preferences.dart';
import 'screens/prism_shell.dart';
import 'theme/prism_theme.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  SystemChrome.setEnabledSystemUIMode(SystemUiMode.edgeToEdge);
  SystemChrome.setSystemUIOverlayStyle(
    const SystemUiOverlayStyle(
      statusBarColor: Colors.transparent,
      systemNavigationBarColor: Colors.transparent,
      statusBarIconBrightness: Brightness.light,
      systemNavigationBarIconBrightness: Brightness.light,
    ),
  );
  runApp(const PrismLiveApp());
}

class PrismLiveApp extends StatefulWidget {
  const PrismLiveApp({
    super.key,
    this.initialAesthetic = PrismAesthetic.obsidianCinema,
    this.animateArtwork = true,
    this.clientOverride,
    this.enablePreviewSeed,
  });

  final PrismAesthetic initialAesthetic;
  final bool animateArtwork;
  final PrismCoreClient? clientOverride;
  final bool? enablePreviewSeed;

  @override
  State<PrismLiveApp> createState() => _PrismLiveAppState();
}

class _PrismLiveAppState extends State<PrismLiveApp>
    with WidgetsBindingObserver {
  bool get _isWidgetTest =>
      WidgetsBinding.instance.runtimeType.toString().contains('TestWidgets');

  ThemeMode _themeMode = ThemeMode.dark;
  late PrismAesthetic _aesthetic = widget.initialAesthetic;
  Color _dynamicSeed = const Color(0xFF38BDF8);

  PrismCoreClient? _client;
  String? _coreVersion;
  String? _appFilesDir;
  String? _bootstrapError;
  String? _vaultWarning;
  bool _bootstrapping = true;
  bool _nativeConnected = false;
  bool _vaultReady = false;
  PrismUiPreferences _prefs = const PrismUiPreferences();
  late bool _enablePreviewSeed =
      widget.enablePreviewSeed ??
      (_isWidgetTest && widget.clientOverride == null);

  @override
  void initState() {
    super.initState();
    WidgetsBinding.instance.addObserver(this);
    _bootstrapCore();
  }

  Future<void> _bootstrapCore() async {
    if (widget.clientOverride != null) {
      final c = widget.clientOverride!;
      final ver = await c.initCore();
      if (!mounted) return;
      setState(() {
        _client = c;
        _coreVersion = ver;
        _nativeConnected = c is! StubPrismCoreClient;
        _bootstrapping = false;
        _bootstrapError = null;
        _enablePreviewSeed = widget.enablePreviewSeed ?? false;
      });
      return;
    }

    if (_isWidgetTest) {
      final stub = StubPrismCoreClient();
      final ver = await stub.initCore();
      if (!mounted) return;
      setState(() {
        _client = stub;
        _coreVersion = ver;
        _nativeConnected = false;
        _bootstrapping = false;
        _bootstrapError = null;
        _enablePreviewSeed = widget.enablePreviewSeed ?? true;
      });
      return;
    }

    if (mounted) {
      setState(() {
        _bootstrapping = true;
        _bootstrapError = null;
        _vaultWarning = null;
      });
    }

    FfiPrismCoreClient? ffiClient;
    try {
      ffiClient = await FfiPrismCoreClient.open();
      final filesDir = await PrismPlatformBridge.getAppFilesDir();
      final ver = await ffiClient.initCore();
      String? vaultWarning;
      var vaultReady = false;
      if (filesDir != null && filesDir.isNotEmpty) {
        final dbPath = '$filesDir${Platform.pathSeparator}prism_v6.sqlite';
        ffiClient.configureDatabasePath(dbPath);
        try {
          final keyHex = await PrismPlatformBridge.getOrCreateVaultMasterKeyHex(
            filesDir: filesDir,
          );
          if (keyHex != null && keyHex.length == 64) {
            await ffiClient.configureAuthVault(dbPath, keyHex);
            vaultReady = true;
          } else {
            vaultWarning = '系统安全密钥不可用，账号通行证保险库未启用';
          }
        } on Object catch (vaultErr) {
          vaultWarning = '通行证保险库初始化警告：$vaultErr';
        }
      }
      var prefs = await PrismUiPreferences.load(filesDir);
      if (vaultReady) {
        try {
          final legacyKey = prefs.translation.cloudApiKey.trim();
          if (legacyKey.isNotEmpty) {
            await ffiClient.setAppSecret('translate_cloud_api_key', legacyKey);
            await prefs.save(filesDir, stripSecrets: true);
          } else {
            final vaultKey = await ffiClient.getAppSecret(
              'translate_cloud_api_key',
            );
            if (vaultKey != null && vaultKey.isNotEmpty) {
              prefs = prefs.copyWith(
                translation: prefs.translation.copyWith(cloudApiKey: vaultKey),
              );
            }
          }
        } on Object catch (secErr) {
          debugPrint('Failed to sync translation secret with vault: $secErr');
        }
      }
      try {
        final savedPolicy = await ffiClient.getContentFilterPolicy();
        final syncedPolicy = (prefs.isTvMode && !savedPolicy.tvSafeLock)
            ? savedPolicy.copyWith(tvSafeLock: true)
            : savedPolicy;
        if (syncedPolicy.tvSafeLock != savedPolicy.tvSafeLock) {
          await ffiClient.setContentFilterPolicy(syncedPolicy);
        }
        await ffiClient.loadPluginsFromStore(
          policy: syncedPolicy,
          isTvMode: prefs.isTvMode,
        );
      } on Object catch (polErr) {
        debugPrint('Failed to sync saved policy on boot: $polErr');
      }
      final proxy = prefs.effectiveProxyUrl();
      if (proxy != null || prefs.proxyRoutingMode == 'direct') {
        try {
          await ffiClient.setNetworkProxy(
            proxy,
            routingMode: prefs.proxyRoutingMode,
          );
        } on Object catch (proxyErr) {
          vaultWarning = vaultWarning == null
              ? '已保存代理配置无效，暂未启用代理：$proxyErr'
              : '$vaultWarning；代理配置无效：$proxyErr';
        }
      }
      if (!mounted) {
        await ffiClient.dispose();
        return;
      }
      setState(() {
        _client = ffiClient;
        _coreVersion = ver;
        _appFilesDir = filesDir;
        _prefs = prefs;
        _aesthetic = prefs.aesthetic;
        _themeMode = prefs.aesthetic == PrismAesthetic.titaniumLight
            ? ThemeMode.light
            : ThemeMode.dark;
        _nativeConnected = true;
        _vaultReady = vaultReady;
        _bootstrapping = false;
        _bootstrapError = null;
        _vaultWarning = vaultWarning;
        _enablePreviewSeed = false;
      });
    } on Object catch (e) {
      if (ffiClient != null) {
        await ffiClient.dispose();
      }
      if (!mounted) return;
      setState(() {
        _client = null;
        _nativeConnected = false;
        _bootstrapping = false;
        _bootstrapError = '$e';
        _enablePreviewSeed = false;
      });
    }
  }

  @override
  void didChangeAppLifecycleState(AppLifecycleState state) {
    final c = _client;
    if (c == null) return;
    if (state == AppLifecycleState.paused) {
      unawaited(c.onAppPause());
    } else if (state == AppLifecycleState.resumed) {
      unawaited(c.onAppResume());
    }
  }

  @override
  void dispose() {
    WidgetsBinding.instance.removeObserver(this);
    final c = _client;
    if (c != null && widget.clientOverride == null) {
      unawaited(c.onAppShutdown().whenComplete(c.dispose));
    }
    super.dispose();
  }

  void _updatePreferences(PrismUiPreferences next) {
    setState(() {
      _prefs = next;
      _aesthetic = next.aesthetic;
      _themeMode = next.aesthetic == PrismAesthetic.titaniumLight
          ? ThemeMode.light
          : ThemeMode.dark;
    });
    if (!_isWidgetTest || _appFilesDir != null) {
      unawaited(next.save(_appFilesDir, stripSecrets: _vaultReady));
    }
  }

  void _setAesthetic(PrismAesthetic next) {
    _updatePreferences(_prefs.copyWith(aesthetic: next));
  }

  @override
  Widget build(BuildContext context) {
    final activeTheme = PrismTheme.build(_aesthetic, dynamicSeed: _dynamicSeed);
    final waitForNative =
        !_isWidgetTest && widget.clientOverride == null && _client == null;

    return MaterialApp(
      title: 'PrismLive',
      debugShowCheckedModeBanner: false,
      theme: activeTheme,
      darkTheme: activeTheme,
      themeMode: _themeMode,
      home: waitForNative
          ? _BootstrapScreen(
              bootstrapping: _bootstrapping,
              errorMessage: _bootstrapError,
              onRetry: _bootstrapCore,
            )
          : PrismShell(
              key: ValueKey<Object?>(_client),
              themeMode: _themeMode,
              aesthetic: _aesthetic,
              animateArtwork: widget.animateArtwork,
              client: _client,
              coreVersion: _coreVersion,
              appFilesDir: _appFilesDir,
              nativeConnected: _nativeConnected,
              enablePreviewSeed: _enablePreviewSeed,
              vaultWarning: _vaultWarning,
              uiPreferences: _prefs,
              onUiPreferencesChanged: _updatePreferences,
              onThemeModeChanged: (mode) => setState(() => _themeMode = mode),
              onAestheticChanged: _setAesthetic,
              onDynamicSeedChanged: (seed) {
                if (_aesthetic == PrismAesthetic.monetExpressive &&
                    seed != _dynamicSeed) {
                  setState(() => _dynamicSeed = seed);
                } else {
                  _dynamicSeed = seed;
                }
              },
            ),
    );
  }
}

class _BootstrapScreen extends StatelessWidget {
  const _BootstrapScreen({
    required this.bootstrapping,
    required this.errorMessage,
    required this.onRetry,
  });

  final bool bootstrapping;
  final String? errorMessage;
  final VoidCallback onRetry;

  @override
  Widget build(BuildContext context) {
    final p = PrismPalette.of(context);
    return Scaffold(
      backgroundColor: p.canvas,
      body: SafeArea(
        child: Center(
          child: Padding(
            padding: const EdgeInsets.symmetric(horizontal: 28),
            child: bootstrapping
                ? Column(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      CircularProgressIndicator(
                        color: p.pillActiveBg,
                        strokeWidth: 2.5,
                      ),
                      const SizedBox(height: 18),
                      Text(
                        '正在初始化 Prism Rust 核心…',
                        style: TextStyle(
                          color: p.textPrimary,
                          fontSize: 15,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ],
                  )
                : Container(
                    padding: const EdgeInsets.all(22),
                    decoration: BoxDecoration(
                      color: p.card,
                      borderRadius: BorderRadius.circular(24),
                      border: Border.all(color: p.specularBorder),
                    ),
                    child: Column(
                      mainAxisSize: MainAxisSize.min,
                      crossAxisAlignment: CrossAxisAlignment.stretch,
                      children: [
                        Icon(
                          Icons.error_outline_rounded,
                          size: 36,
                          color: p.liveRed,
                        ),
                        const SizedBox(height: 12),
                        Text(
                          '原生 Rust 核心启动失败',
                          textAlign: TextAlign.center,
                          style: TextStyle(
                            color: p.textPrimary,
                            fontSize: 17,
                            fontWeight: FontWeight.w700,
                          ),
                        ),
                        const SizedBox(height: 8),
                        Text(
                          errorMessage ?? '未知初始化错误',
                          textAlign: TextAlign.center,
                          style: TextStyle(
                            color: p.textMuted,
                            fontSize: 12.5,
                            height: 1.45,
                          ),
                        ),
                        const SizedBox(height: 18),
                        FilledButton(
                          onPressed: onRetry,
                          style: FilledButton.styleFrom(
                            backgroundColor: p.pillActiveBg,
                            foregroundColor: p.pillActiveFg,
                            padding: const EdgeInsets.symmetric(vertical: 13),
                          ),
                          child: const Text(
                            '重新初始化核心',
                            style: TextStyle(fontWeight: FontWeight.w700),
                          ),
                        ),
                      ],
                    ),
                  ),
          ),
        ),
      ),
    );
  }
}
