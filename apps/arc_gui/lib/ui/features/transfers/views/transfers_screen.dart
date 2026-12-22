import 'dart:async';

import 'package:flutter/material.dart';
import 'package:go_router/go_router.dart';

import '../../../../data/models/arc_models.dart';
import '../../../../data/repositories/arc_repository.dart';

/// Active transfers screen with pause/resume/cancel controls and Waiting Room launch bar.
class TransfersScreen extends StatelessWidget {
  const TransfersScreen({super.key, required this.repository});

  final ArcRepository repository;

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: repository,
      builder: (context, _) {
        final transfers = repository.transfers;
        return Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 860),
            child: ListView(
              padding: const EdgeInsets.all(20),
              children: [
                Wrap(
                  spacing: 12,
                  runSpacing: 8,
                  alignment: WrapAlignment.spaceBetween,
                  crossAxisAlignment: WrapCrossAlignment.center,
                  children: [
                    Semantics(
                      header: true,
                      child: Text(
                        'Transfers (${transfers.length})',
                        style: Theme.of(context).textTheme.headlineSmall,
                      ),
                    ),
                    FilledButton.tonalIcon(
                      key: const Key('open_waiting_room_btn'),
                      onPressed: () => context.go('/transfers/games'),
                      icon: const Icon(Icons.sports_esports),
                      label: const Text('Play While Waiting'),
                    ),
                  ],
                ),
                const SizedBox(height: 14),
                if (transfers.isEmpty)
                  const Card(
                    child: Padding(
                      padding: EdgeInsets.all(20),
                      child: Text('No active transfers right now.'),
                    ),
                  )
                else
                  for (final tr in transfers)
                    Card(
                      child: Padding(
                        padding: const EdgeInsets.all(16),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Wrap(
                              spacing: 8,
                              runSpacing: 8,
                              alignment: WrapAlignment.spaceBetween,
                              crossAxisAlignment: WrapCrossAlignment.center,
                              children: [
                                Text(
                                  '${tr.transferId} · ${tr.state}',
                                  style: Theme.of(context).textTheme.titleMedium,
                                ),
                                if (tr.route != null)
                                  Semantics(
                                    label: 'Route: ${tr.route}',
                                    excludeSemantics: true,
                                    child: Chip(label: Text(tr.route!)),
                                  ),
                              ],
                            ),
                            const SizedBox(height: 8),
                            LinearProgressIndicator(
                              value: tr.progress,
                              semanticsLabel: 'Transfer ${tr.transferId} progress',
                              semanticsValue: '${(tr.progress * 100).round()}%',
                            ),
                            const SizedBox(height: 8),
                            Text(
                              '${formatBytes(tr.bytesTransferred)} / ${formatBytes(tr.totalBytes)} · '
                              '${formatBytes(tr.throughputBps)}/s'
                              '${tr.etaSecs != null ? ' · ETA ${tr.etaSecs}s' : ''}',
                            ),
                            const SizedBox(height: 10),
                            Wrap(
                              spacing: 8,
                              runSpacing: 8,
                              children: [
                                if (tr.state == 'paused')
                                  Semantics(
                                    label: 'Resume transfer ${tr.transferId}',
                                    button: true,
                                    excludeSemantics: true,
                                    child: FilledButton.tonal(
                                      onPressed: () => unawaited(
                                        repository.resumeTransfer(tr.transferId),
                                      ),
                                      child: const Text('Resume'),
                                    ),
                                  )
                                else if (tr.isActive)
                                  Semantics(
                                    label: 'Pause transfer ${tr.transferId}',
                                    button: true,
                                    excludeSemantics: true,
                                    child: FilledButton.tonal(
                                      onPressed: () => unawaited(
                                        repository.pauseTransfer(tr.transferId),
                                      ),
                                      child: const Text('Pause'),
                                    ),
                                  ),
                                if (tr.isActive)
                                  Semantics(
                                    label: 'Cancel transfer ${tr.transferId}',
                                    button: true,
                                    excludeSemantics: true,
                                    child: TextButton(
                                      onPressed: () => unawaited(
                                        repository.cancelTransfer(tr.transferId),
                                      ),
                                      child: const Text('Cancel'),
                                    ),
                                  ),
                              ],
                            ),
                          ],
                        ),
                      ),
                    ),
              ],
            ),
          ),
        );
      },
    );
  }
}
