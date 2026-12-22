import 'package:flutter/material.dart';
import 'package:go_router/go_router.dart';

/// Adaptive breakpoint separating compact mobile navigation from wide desktop navigation.
const double kWideLayoutBreakpoint = 720.0;

/// Primary navigation destinations shared between `NavigationRail` (desktop/tablet)
/// and `NavigationBar` + `NavigationDrawer` (mobile/compact windows).
class ArcNavDestination {
  const ArcNavDestination({
    required this.label,
    required this.icon,
    required this.selectedIcon,
    required this.tooltip,
  });

  final String label;
  final IconData icon;
  final IconData selectedIcon;
  final String tooltip;
}

const List<ArcNavDestination> kArcDestinations = [
  ArcNavDestination(
    label: 'Home',
    icon: Icons.home_outlined,
    selectedIcon: Icons.home,
    tooltip: 'Home dashboard',
  ),
  ArcNavDestination(
    label: 'Share',
    icon: Icons.upload_file_outlined,
    selectedIcon: Icons.upload_file,
    tooltip: 'Share files and folders',
  ),
  ArcNavDestination(
    label: 'Receive',
    icon: Icons.download_outlined,
    selectedIcon: Icons.download,
    tooltip: 'Receive tickets, offers, and approvals',
  ),
  ArcNavDestination(
    label: 'Transfers',
    icon: Icons.sync_alt_outlined,
    selectedIcon: Icons.sync_alt,
    tooltip: 'Active transfers and Waiting Room games',
  ),
  ArcNavDestination(
    label: 'Contacts',
    icon: Icons.people_outline,
    selectedIcon: Icons.people,
    tooltip: 'Paired contacts and devices',
  ),
  ArcNavDestination(
    label: 'History',
    icon: Icons.history_outlined,
    selectedIcon: Icons.history,
    tooltip: 'Transfer history and verification',
  ),
  ArcNavDestination(
    label: 'Doctor',
    icon: Icons.health_and_safety_outlined,
    selectedIcon: Icons.health_and_safety,
    tooltip: 'Diagnostics, benchmark, and settings',
  ),
];

/// Adaptive shell using `LayoutBuilder` to switch cleanly between `NavigationRail` and `NavigationBar`.
class AdaptiveShell extends StatelessWidget {
  const AdaptiveShell({
    super.key,
    required this.navigationShell,
  });

  final StatefulNavigationShell navigationShell;

  void _onSelect(int index) {
    navigationShell.goBranch(
      index,
      initialLocation: index == navigationShell.currentIndex,
    );
  }

  @override
  Widget build(BuildContext context) {
    return LayoutBuilder(
      builder: (context, constraints) {
        final isWide = constraints.maxWidth >= kWideLayoutBreakpoint;
        if (isWide) {
          final isExtended = constraints.maxWidth >= 1080;
          return Scaffold(
            body: Row(
              children: [
                SingleChildScrollView(
                  child: ConstrainedBox(
                    constraints: BoxConstraints(minHeight: constraints.maxHeight),
                    child: IntrinsicHeight(
                      child: NavigationRail(
                        selectedIndex: navigationShell.currentIndex,
                        onDestinationSelected: _onSelect,
                        extended: isExtended,
                        labelType: isExtended
                            ? NavigationRailLabelType.none
                            : NavigationRailLabelType.all,
                        leading: Padding(
                          padding: const EdgeInsets.symmetric(vertical: 12),
                          child: Semantics(
                            header: true,
                            label: 'Arc File Sharing',
                            excludeSemantics: true,
                            child: Row(
                              mainAxisSize: MainAxisSize.min,
                              children: [
                                Icon(
                                  Icons.bolt,
                                  color: Theme.of(context).colorScheme.primary,
                                ),
                                if (isExtended) ...[
                                  const SizedBox(width: 8),
                                  Text(
                                    'Arc',
                                    style: Theme.of(context).textTheme.titleLarge,
                                  ),
                                ],
                              ],
                            ),
                          ),
                        ),
                        destinations: [
                          for (final dest in kArcDestinations)
                            NavigationRailDestination(
                              icon: Icon(dest.icon),
                              selectedIcon: Icon(dest.selectedIcon),
                              label: Text(dest.label),
                            ),
                        ],
                      ),
                    ),
                  ),
                ),
                const VerticalDivider(width: 1),
                Expanded(child: navigationShell),
              ],
            ),
          );
        }

        // Compact mobile shell: 4 primary tabs + a "More" destination backed by NavigationDrawer
        // so Contacts/History/Doctor always expose accurate selected state.
        final current = navigationShell.currentIndex;
        final barIndex = current < 4 ? current : 4;
        return Scaffold(
          appBar: AppBar(
            title: Text(kArcDestinations[current].label),
            actions: [
              IconButton(
                tooltip: 'Transfer history',
                isSelected: current == 5,
                icon: const Icon(Icons.history_outlined),
                selectedIcon: const Icon(Icons.history),
                onPressed: () => _onSelect(5),
              ),
              IconButton(
                tooltip: 'Doctor & settings',
                isSelected: current == 6,
                icon: const Icon(Icons.health_and_safety_outlined),
                selectedIcon: const Icon(Icons.health_and_safety),
                onPressed: () => _onSelect(6),
              ),
            ],
          ),
          drawer: NavigationDrawer(
            selectedIndex: current,
            onDestinationSelected: (idx) {
              Navigator.of(context).pop();
              _onSelect(idx);
            },
            children: [
              Padding(
                padding: const EdgeInsets.fromLTRB(20, 16, 20, 8),
                child: Semantics(
                  header: true,
                  child: Text(
                    'Arc File Sharing',
                    style: Theme.of(context).textTheme.titleLarge,
                  ),
                ),
              ),
              for (final dest in kArcDestinations)
                NavigationDrawerDestination(
                  icon: Icon(dest.icon),
                  selectedIcon: Icon(dest.selectedIcon),
                  label: Text(dest.label),
                ),
            ],
          ),
          body: navigationShell,
          bottomNavigationBar: Builder(
            builder: (navCtx) => NavigationBar(
              selectedIndex: barIndex,
              onDestinationSelected: (idx) {
                if (idx < 4) {
                  _onSelect(idx);
                } else {
                  Scaffold.of(navCtx).openDrawer();
                }
              },
              destinations: [
                for (final dest in kArcDestinations.take(4))
                  NavigationDestination(
                    icon: Icon(dest.icon),
                    selectedIcon: Icon(dest.selectedIcon),
                    label: dest.label,
                    tooltip: dest.tooltip,
                  ),
                const NavigationDestination(
                  icon: Icon(Icons.menu),
                  selectedIcon: Icon(Icons.menu_open),
                  label: 'More',
                  tooltip: 'Contacts, History, and Doctor',
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}
