import 'package:flutter/material.dart';

import 'screens/prism_shell.dart';
import 'theme/apple_hig_theme.dart';

void main() {
  WidgetsFlutterBinding.ensureInitialized();
  runApp(const PrismLiveApp());
}

class PrismLiveApp extends StatefulWidget {
  const PrismLiveApp({super.key});

  @override
  State<PrismLiveApp> createState() => _PrismLiveAppState();
}

class _PrismLiveAppState extends State<PrismLiveApp> {
  ThemeMode _themeMode = ThemeMode.system;

  @override
  Widget build(BuildContext context) {
    return MaterialApp(
      title: 'PrismLive',
      debugShowCheckedModeBanner: false,
      theme: AppleHigTheme.light(),
      darkTheme: AppleHigTheme.dark(),
      themeMode: _themeMode,
      home: PrismShell(
        themeMode: _themeMode,
        onThemeModeChanged: (mode) => setState(() => _themeMode = mode),
      ),
    );
  }
}
