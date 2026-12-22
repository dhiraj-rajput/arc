import 'package:flutter/material.dart';

import '../../../../data/repositories/arc_repository.dart';

/// Diagnostics, loopback benchmark, and global bandwidth throttling settings screen.
class DoctorScreen extends StatefulWidget {
  const DoctorScreen({super.key, required this.repository});

  final ArcRepository repository;

  @override
  State<DoctorScreen> createState() => _DoctorScreenState();
}

class _DoctorScreenState extends State<DoctorScreen> {
  final _uploadLimitCtrl = TextEditingController(text: '0');
  final _downloadLimitCtrl = TextEditingController(text: '0');
  bool _runningBench = false;

  @override
  void dispose() {
    _uploadLimitCtrl.dispose();
    _downloadLimitCtrl.dispose();
    super.dispose();
  }

  Future<void> _runBench() async {
    setState(() => _runningBench = true);
    try {
      await widget.repository.runBenchmark();
    } finally {
      if (mounted) setState(() => _runningBench = false);
    }
  }

  Future<void> _saveLimits() async {
    final upMb = double.tryParse(_uploadLimitCtrl.text.trim()) ?? 0;
    final downMb = double.tryParse(_downloadLimitCtrl.text.trim()) ?? 0;
    await widget.repository.setBandwidthLimit(
      'transfer.max-upload-bps',
      (upMb.clamp(0, 10000) * 1024 * 1024).round(),
    );
    await widget.repository.setBandwidthLimit(
      'transfer.max-download-bps',
      (downMb.clamp(0, 10000) * 1024 * 1024).round(),
    );
    if (!mounted) return;
    ScaffoldMessenger.of(context).showSnackBar(
      const SnackBar(content: Text('Bandwidth limits updated live')),
    );
  }

  @override
  Widget build(BuildContext context) {
    final isDark = Theme.of(context).brightness == Brightness.dark;
    final uploadField = TextField(
      controller: _uploadLimitCtrl,
      keyboardType: TextInputType.number,
      decoration: const InputDecoration(
        labelText: 'Max Upload (MiB/s)',
        border: OutlineInputBorder(),
      ),
    );
    final downloadField = TextField(
      controller: _downloadLimitCtrl,
      keyboardType: TextInputType.number,
      decoration: const InputDecoration(
        labelText: 'Max Download (MiB/s)',
        border: OutlineInputBorder(),
      ),
    );

    return ListenableBuilder(
      listenable: widget.repository,
      builder: (context, _) {
        final checks = widget.repository.doctorChecks;
        final bench = widget.repository.lastBenchmark;
        return Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 820),
            child: ListView(
              padding: const EdgeInsets.all(20),
              children: [
                Semantics(
                  header: true,
                  child: Text(
                    'Doctor & Diagnostics',
                    style: Theme.of(context).textTheme.headlineSmall,
                  ),
                ),
                const SizedBox(height: 12),
                for (final c in checks)
                  Builder(
                    builder: (ctx) {
                      final (icon, color, statusLabel) = switch (c.status) {
                        'ok' => (
                            Icons.check_circle,
                            isDark ? Colors.green.shade300 : Colors.green.shade800,
                            'Passed',
                          ),
                        'warn' => (
                            Icons.warning_amber,
                            isDark ? Colors.amber.shade300 : Colors.orange.shade900,
                            'Warning',
                          ),
                        _ => (
                            Icons.error,
                            Theme.of(ctx).colorScheme.error,
                            'Failed',
                          ),
                      };
                      return Card(
                        child: ListTile(
                          leading: Icon(
                            icon,
                            color: color,
                            semanticLabel: statusLabel,
                          ),
                          title: Text('${c.name} ($statusLabel)'),
                          subtitle: Text(c.detail),
                        ),
                      );
                    },
                  ),
                const Divider(height: 32),
                Semantics(
                  header: true,
                  child: Text(
                    'Loopback Benchmark',
                    style: Theme.of(context).textTheme.titleLarge,
                  ),
                ),
                const SizedBox(height: 8),
                Align(
                  alignment: Alignment.centerLeft,
                  child: FilledButton.icon(
                    key: const Key('run_bench_btn'),
                    onPressed: _runningBench ? null : _runBench,
                    icon: const Icon(Icons.speed),
                    label: Text(_runningBench ? 'Running…' : 'Run Loopback Benchmark'),
                  ),
                ),
                if (bench != null) ...[
                  const SizedBox(height: 10),
                  Semantics(
                    container: true,
                    liveRegion: true,
                    child: Card(
                      child: Padding(
                        padding: const EdgeInsets.all(14),
                        child: Text(
                          'Workload: ${bench.workload} (${bench.cc}) · '
                          'Transfer median: ${bench.medianTransferMbS.toStringAsFixed(1)} MB/s · '
                          'E2E median: ${bench.medianE2eMbS.toStringAsFixed(1)} MB/s',
                        ),
                      ),
                    ),
                  ),
                ],
                const Divider(height: 32),
                Semantics(
                  header: true,
                  child: Text(
                    'Global Bandwidth Caps (MiB/s, 0 = unlimited)',
                    style: Theme.of(context).textTheme.titleLarge,
                  ),
                ),
                const SizedBox(height: 10),
                LayoutBuilder(
                  builder: (ctx, constraints) {
                    final narrow = constraints.maxWidth < 520 ||
                        MediaQuery.textScalerOf(ctx).scale(14) > 20;
                    if (narrow) {
                      return Column(
                        children: [
                          uploadField,
                          const SizedBox(height: 12),
                          downloadField,
                        ],
                      );
                    }
                    return Row(
                      children: [
                        Expanded(child: uploadField),
                        const SizedBox(width: 12),
                        Expanded(child: downloadField),
                      ],
                    );
                  },
                ),
                const SizedBox(height: 10),
                Align(
                  alignment: Alignment.centerLeft,
                  child: FilledButton.tonal(
                    onPressed: _saveLimits,
                    child: const Text('Apply Limits'),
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
