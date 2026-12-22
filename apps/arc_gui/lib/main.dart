import 'dart:async';
import 'dart:io';

import 'package:flutter/material.dart';

import 'app_router.dart';
import 'data/repositories/arc_repository.dart';
import 'data/services/arc_backend.dart';
import 'data/services/fake_arc_backend.dart';
import 'data/services/ffi_arc_backend.dart';
import 'data/services/ipc_arc_backend.dart';
import 'ui/core/arc_theme.dart';

/// Selects the appropriate `ArcBackend` for the active platform:
/// - Desktop (Linux, macOS, Windows): connects to `arcd` over local IPC.
/// - Mobile (Android, iOS): loads `crates/arc-ffi` in-process via `dart:ffi`.
ArcBackend createPlatformBackend() {
  if (Platform.isAndroid || Platform.isIOS) {
    try {
      final dataDir = Directory.systemTemp.createTempSync('arc-mobile-').path;
      return FfiArcBackend.open(dataDir: dataDir);
    } catch (_) {
      return FakeArcBackend();
    }
  }
  return IpcArcBackend();
}

void main() {
  final repository = ArcRepository(backend: createPlatformBackend());
  unawaited(repository.refreshAll());
  runApp(ArcGuiApp(repository: repository));
}

/// Root Flutter widget for Arc Desktop and Mobile.
class ArcGuiApp extends StatefulWidget {
  const ArcGuiApp({super.key, required this.repository});

  final ArcRepository repository;

  @override
  State<ArcGuiApp> createState() => _ArcGuiAppState();
}

class _ArcGuiAppState extends State<ArcGuiApp> {
  late final _router = createArcRouter(widget.repository);

  @override
  Widget build(BuildContext context) {
    return MaterialApp.router(
      title: 'Arc File Sharing',
      theme: ArcTheme.light(),
      darkTheme: ArcTheme.dark(),
      themeMode: ThemeMode.system,
      routerConfig: _router,
    );
  }
}
