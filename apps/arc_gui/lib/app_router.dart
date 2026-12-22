import 'package:go_router/go_router.dart';

import 'data/repositories/arc_repository.dart';
import 'ui/core/adaptive_shell.dart';
import 'ui/features/contacts/views/contacts_screen.dart';
import 'ui/features/doctor/views/doctor_screen.dart';
import 'ui/features/games/waiting_room_screen.dart';
import 'ui/features/history/views/history_screen.dart';
import 'ui/features/home/views/home_screen.dart';
import 'ui/features/receive/views/receive_screen.dart';
import 'ui/features/share/views/share_screen.dart';
import 'ui/features/transfers/views/transfers_screen.dart';

/// Builds the declarative `GoRouter` tree with a persistent adaptive navigation shell.
GoRouter createArcRouter(ArcRepository repository) {
  return GoRouter(
    initialLocation: '/home',
    routes: [
      StatefulShellRoute.indexedStack(
        builder: (context, state, navigationShell) =>
            AdaptiveShell(navigationShell: navigationShell),
        branches: [
          StatefulShellBranch(
            routes: [
              GoRoute(
                path: '/home',
                builder: (context, state) => HomeScreen(repository: repository),
              ),
            ],
          ),
          StatefulShellBranch(
            routes: [
              GoRoute(
                path: '/share',
                builder: (context, state) => ShareScreen(repository: repository),
              ),
            ],
          ),
          StatefulShellBranch(
            routes: [
              GoRoute(
                path: '/receive',
                builder: (context, state) => ReceiveScreen(repository: repository),
              ),
            ],
          ),
          StatefulShellBranch(
            routes: [
              GoRoute(
                path: '/transfers',
                builder: (context, state) => TransfersScreen(repository: repository),
                routes: [
                  GoRoute(
                    path: 'games',
                    builder: (context, state) => WaitingRoomScreen(repository: repository),
                  ),
                ],
              ),
            ],
          ),
          StatefulShellBranch(
            routes: [
              GoRoute(
                path: '/contacts',
                builder: (context, state) => ContactsScreen(repository: repository),
              ),
            ],
          ),
          StatefulShellBranch(
            routes: [
              GoRoute(
                path: '/history',
                builder: (context, state) => HistoryScreen(repository: repository),
              ),
            ],
          ),
          StatefulShellBranch(
            routes: [
              GoRoute(
                path: '/doctor',
                builder: (context, state) => DoctorScreen(repository: repository),
              ),
            ],
          ),
        ],
      ),
    ],
  );
}
