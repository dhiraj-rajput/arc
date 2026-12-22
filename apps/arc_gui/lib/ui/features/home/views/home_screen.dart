import 'dart:async';

import 'package:flutter/material.dart';
import 'package:go_router/go_router.dart';

import '../../../../data/repositories/arc_repository.dart';

/// Home dashboard summarizing identity, daemon connectivity, active transfers, and quick actions.
class HomeScreen extends StatelessWidget {
  const HomeScreen({super.key, required this.repository});

  final ArcRepository repository;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: repository,
      builder: (context, _) {
        final who = repository.whoami;
        final st = repository.status;
        final activeCount = repository.transfers.where((t) => t.isActive).length;
        final offerCount = repository.offers.length;

        return Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 960),
            child: ListView(
              padding: const EdgeInsets.all(20),
              children: [
                Wrap(
                  spacing: 12,
                  runSpacing: 8,
                  alignment: WrapAlignment.spaceBetween,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Semantics(
                          header: true,
                          child: Text(
                            'Arc P2P Transfer',
                            style: Theme.of(context).textTheme.headlineMedium,
                          ),
                        ),
                        const SizedBox(height: 4),
                        Text(
                          repository.transportLabel,
                          style: Theme.of(context).textTheme.bodyMedium,
                        ),
                      ],
                    ),
                    FilledButton.tonalIcon(
                      onPressed: repository.loading
                          ? null
                          : () => unawaited(repository.refreshAll()),
                      icon: const Icon(Icons.refresh),
                      label: const Text('Refresh'),
                    ),
                  ],
                ),
                if (repository.lastError != null) ...[
                  const SizedBox(height: 12),
                  Semantics(
                    container: true,
                    liveRegion: true,
                    child: Card(
                      color: Theme.of(context).colorScheme.errorContainer,
                      child: Padding(
                        padding: const EdgeInsets.all(14),
                        child: Row(
                          children: [
                            Icon(
                              Icons.error_outline,
                              color: Theme.of(context).colorScheme.onErrorContainer,
                              semanticLabel: 'Error',
                            ),
                            const SizedBox(width: 10),
                            Expanded(
                              child: Text(
                                'Engine connection notice: ${repository.lastError}',
                                style: TextStyle(
                                  color: Theme.of(context).colorScheme.onErrorContainer,
                                ),
                              ),
                            ),
                          ],
                        ),
                      ),
                    ),
                  ),
                ],
                const SizedBox(height: 16),
                Wrap(
                  spacing: 12,
                  runSpacing: 12,
                  children: [
                    _StatCard(
                      title: 'Identity',
                      value: who?.handle ?? 'Connecting…',
                      subtitle: who?.deviceName ?? 'Unknown device',
                      icon: Icons.verified_user_outlined,
                    ),
                    _StatCard(
                      title: 'Engine Status',
                      value: (st?.running ?? false) ? 'Online' : 'Offline',
                      subtitle:
                          'Mode: ${st?.networkMode ?? 'hybrid'} · v${st?.version ?? '0.1.0'}',
                      icon: Icons.cloud_done_outlined,
                    ),
                    _StatCard(
                      title: 'Active Transfers',
                      value: '$activeCount',
                      subtitle: '$offerCount pending offer(s)',
                      icon: Icons.swap_horiz,
                    ),
                  ],
                ),
                const SizedBox(height: 20),
                Semantics(
                  header: true,
                  child: Text(
                    'Quick Actions',
                    style: Theme.of(context).textTheme.titleMedium,
                  ),
                ),
                const SizedBox(height: 8),
                Wrap(
                  spacing: 12,
                  runSpacing: 12,
                  children: [
                    FilledButton.icon(
                      onPressed: () => context.go('/share'),
                      icon: const Icon(Icons.upload_file),
                      label: const Text('Share Files'),
                    ),
                    FilledButton.tonalIcon(
                      onPressed: () => context.go('/receive'),
                      icon: const Icon(Icons.download),
                      label: const Text('Receive Ticket / Offers'),
                    ),
                    OutlinedButton.icon(
                      onPressed: () => context.go('/transfers/games'),
                      icon: const Icon(Icons.sports_esports_outlined),
                      label: const Text('Open Waiting Room'),
                    ),
                  ],
                ),
              ],
            ),
          ),
        );
      },
    );
  }
}

class _StatCard extends StatelessWidget {
  const _StatCard({
    required this.title,
    required this.value,
    required this.subtitle,
    required this.icon,
  });

  final String title;
  final String value;
  final String subtitle;
  final IconData icon;

  @override
  Widget build(BuildContext context) {
    return MergeSemantics(
      child: ConstrainedBox(
        constraints: const BoxConstraints(minWidth: 220, maxWidth: 320),
        child: Card(
          child: Padding(
            padding: const EdgeInsets.all(16),
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Row(
                  children: [
                    Icon(
                      icon,
                      size: 20,
                      color: Theme.of(context).colorScheme.primary,
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Text(
                        title,
                        style: Theme.of(context).textTheme.labelLarge,
                      ),
                    ),
                  ],
                ),
                const SizedBox(height: 10),
                Text(value, style: Theme.of(context).textTheme.titleLarge),
                const SizedBox(height: 4),
                Text(subtitle, style: Theme.of(context).textTheme.bodySmall),
              ],
            ),
          ),
        ),
      ),
    );
  }
}
