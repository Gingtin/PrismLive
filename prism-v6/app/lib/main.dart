import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import 'bridge/ffi_prism_core_client.dart';
import 'bridge/platform_bridge.dart';
import 'bridge/prism_core_client.dart';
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
  ThemeMode _themeMode = ThemeMode.dark;
  late PrismAesthetic _aesthetic = widget.initialAesthetic;
  Color _dynamicSeed = const Color(0xFF38BDF8);

  PrismCoreClient? _client;
  String? _coreVersion;
  String? _appFilesDir;
  bool _nativeConnected = false;
  late bool _enablePreviewSeed =
      widget.enablePreviewSeed ?? (widget.clientOverride == null);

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
        _enablePreviewSeed = widget.enablePreviewSeed ?? false;
      });
      return;
    }

    final isWidgetTest = WidgetsBinding.instance.runtimeType
        .toString()
        .contains('TestWidgets');
    if (isWidgetTest) {
      final stub = StubPrismCoreClient();
      final ver = await stub.initCore();
      if (!mounted) return;
      setState(() {
        _client = stub;
        _coreVersion = ver;
        _nativeConnected = false;
        _enablePreviewSeed = widget.enablePreviewSeed ?? true;
      });
      return;
    }

    try {
      final ffiClient = await FfiPrismCoreClient.open();
      final filesDir = await PrismPlatformBridge.getAppFilesDir();
      final ver = await ffiClient.initCore();
      if (filesDir != null && filesDir.isNotEmpty) {
        final dbPath = '$filesDir${Platform.pathSeparator}prism_v6.sqlite';
        ffiClient.configureDatabasePath(dbPath);
        final keyHex = await PrismPlatformBridge.getOrCreateVaultMasterKeyHex(
          filesDir: filesDir,
        );
        if (keyHex != null && keyHex.length == 64) {
          await ffiClient.configureAuthVault(dbPath, keyHex);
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
        _nativeConnected = true;
        _enablePreviewSeed = false;
      });
    } on Object catch (e) {
      debugPrint('FfiPrismCoreClient unavailable, using stub fallback: $e');
      final stub = StubPrismCoreClient();
      final ver = await stub.initCore();
      if (!mounted) return;
      setState(() {
        _client = stub;
        _coreVersion = ver;
        _nativeConnected = false;
        _enablePreviewSeed = widget.enablePreviewSeed ?? true;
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

  void _setAesthetic(PrismAesthetic next) {
    setState(() {
      _aesthetic = next;
      _themeMode = next == PrismAesthetic.titaniumLight
          ? ThemeMode.light
          : ThemeMode.dark;
    });
  }

  @override
  Widget build(BuildContext context) {
    final activeTheme = PrismTheme.build(_aesthetic, dynamicSeed: _dynamicSeed);
    return MaterialApp(
      title: 'PrismLive',
      debugShowCheckedModeBanner: false,
      theme: activeTheme,
      darkTheme: activeTheme,
      themeMode: _themeMode,
      home: PrismShell(
        key: ValueKey<Object?>(_client),
        themeMode: _themeMode,
        aesthetic: _aesthetic,
        animateArtwork: widget.animateArtwork,
        client: _client,
        coreVersion: _coreVersion,
        appFilesDir: _appFilesDir,
        nativeConnected: _nativeConnected,
        enablePreviewSeed: _enablePreviewSeed,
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
