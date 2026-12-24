import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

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
  });

  final PrismAesthetic initialAesthetic;
  final bool animateArtwork;

  @override
  State<PrismLiveApp> createState() => _PrismLiveAppState();
}

class _PrismLiveAppState extends State<PrismLiveApp> {
  ThemeMode _themeMode = ThemeMode.dark;
  late PrismAesthetic _aesthetic = widget.initialAesthetic;
  Color _dynamicSeed = const Color(0xFF38BDF8);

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
        themeMode: _themeMode,
        aesthetic: _aesthetic,
        animateArtwork: widget.animateArtwork,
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
