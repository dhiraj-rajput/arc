import 'dart:async';

import 'package:flutter/material.dart';
import 'package:flutter/services.dart';

import '../../../../data/models/arc_models.dart';
import '../../../../data/repositories/arc_repository.dart';

/// Share screen for creating tickets or pushing direct offers with optional `--approve` and rate cap.
class ShareScreen extends StatefulWidget {
  const ShareScreen({super.key, required this.repository});

  final ArcRepository repository;

  @override
  State<ShareScreen> createState() => _ShareScreenState();
}

class _ShareScreenState extends State<ShareScreen> {
  final _pathsCtrl = TextEditingController();
  final _toCtrl = TextEditingController();
  final _noteCtrl = TextEditingController();
  final _rateCtrl = TextEditingController();
  bool _requireApproval = false;
  bool _sending = false;
  ArcSendResult? _lastResult;
  String? _error;

  @override
  void dispose() {
    _pathsCtrl.dispose();
    _toCtrl.dispose();
    _noteCtrl.dispose();
    _rateCtrl.dispose();
    super.dispose();
  }

  Future<void> _submit() async {
    final paths = _pathsCtrl.text
        .split('\n')
        .map((e) => e.trim())
        .where((e) => e.isNotEmpty)
        .toList();
    if (paths.isEmpty) {
      setState(() => _error = 'Enter at least one file or folder path to share.');
      return;
    }
    int? rateBps;
    final rawRate = _rateCtrl.text.trim();
    if (rawRate.isNotEmpty) {
      final mb = double.tryParse(rawRate);
      if (mb == null || mb < 0) {
        setState(() => _error = 'Rate limit must be a non-negative number (MiB/s).');
        return;
      }
      rateBps = (mb * 1024 * 1024).round();
    }

    setState(() {
      _sending = true;
      _error = null;
    });
    try {
      final result = await widget.repository.send(
        paths: paths,
        to: _toCtrl.text.trim().isEmpty ? null : _toCtrl.text.trim(),
        note: _noteCtrl.text.trim().isEmpty ? null : _noteCtrl.text.trim(),
        approve: _requireApproval,
        limitRateBps: rateBps,
      );
      if (!mounted) return;
      setState(() => _lastResult = result);
    } catch (err) {
      if (!mounted) return;
      setState(() => _error = err.toString());
    } finally {
      if (mounted) setState(() => _sending = false);
    }
  }

  @override
  Widget build(BuildContext context) {
    final noteField = TextField(
      controller: _noteCtrl,
      decoration: const InputDecoration(
        labelText: 'Optional Note',
        border: OutlineInputBorder(),
      ),
    );
    final rateField = TextField(
      controller: _rateCtrl,
      keyboardType: TextInputType.number,
      decoration: const InputDecoration(
        labelText: 'Max Rate (MiB/s)',
        hintText: '0 = max',
        border: OutlineInputBorder(),
      ),
    );

    return Center(
      child: ConstrainedBox(
        constraints: const BoxConstraints(maxWidth: 760),
        child: ListView(
          padding: const EdgeInsets.all(20),
          children: [
            Semantics(
              header: true,
              child: Text(
                'Share Files or Folders',
                style: Theme.of(context).textTheme.headlineSmall,
              ),
            ),
            const SizedBox(height: 12),
            TextField(
              key: const Key('share_paths_field'),
              controller: _pathsCtrl,
              maxLines: 3,
              decoration: const InputDecoration(
                labelText: 'File or Folder Paths (one per line)',
                hintText: '/path/to/archive.zip',
                border: OutlineInputBorder(),
              ),
            ),
            const SizedBox(height: 12),
            TextField(
              key: const Key('share_to_field'),
              controller: _toCtrl,
              decoration: const InputDecoration(
                labelText: 'Recipient Handle or Endpoint ID (leave empty for ticket)',
                hintText: '@sam-7F3A',
                border: OutlineInputBorder(),
              ),
            ),
            const SizedBox(height: 12),
            LayoutBuilder(
              builder: (context, constraints) {
                final narrow = constraints.maxWidth < 520 ||
                    MediaQuery.textScalerOf(context).scale(14) > 20;
                if (narrow) {
                  return Column(
                    children: [
                      noteField,
                      const SizedBox(height: 12),
                      rateField,
                    ],
                  );
                }
                return Row(
                  children: [
                    Expanded(flex: 2, child: noteField),
                    const SizedBox(width: 12),
                    Expanded(child: rateField),
                  ],
                );
              },
            ),
            const SizedBox(height: 8),
            SwitchListTile(
              contentPadding: EdgeInsets.zero,
              title: const Text('Require Sender Approval (--approve)'),
              subtitle: const Text(
                'Hold incoming peer downloads until you click Allow on the Receive tab.',
              ),
              value: _requireApproval,
              onChanged: (v) => setState(() => _requireApproval = v),
            ),
            const SizedBox(height: 12),
            Align(
              alignment: Alignment.centerLeft,
              child: FilledButton.icon(
                key: const Key('share_submit_btn'),
                onPressed: _sending ? null : _submit,
                icon: const Icon(Icons.send),
                label: Text(_sending ? 'Preparing…' : 'Create Share'),
              ),
            ),
            if (_error != null) ...[
              const SizedBox(height: 12),
              Semantics(
                container: true,
                liveRegion: true,
                child: Row(
                  children: [
                    Icon(
                      Icons.error_outline,
                      color: Theme.of(context).colorScheme.error,
                      semanticLabel: 'Error',
                    ),
                    const SizedBox(width: 8),
                    Expanded(
                      child: Text(
                        _error!,
                        style: TextStyle(color: Theme.of(context).colorScheme.error),
                      ),
                    ),
                  ],
                ),
              ),
            ],
            if (_lastResult != null) ...[
              const SizedBox(height: 16),
              Semantics(
                container: true,
                liveRegion: true,
                child: Card(
                  child: Padding(
                    padding: const EdgeInsets.all(16),
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          'Share Ready (${_lastResult!.state})',
                          style: Theme.of(context).textTheme.titleMedium,
                        ),
                        const SizedBox(height: 6),
                        SelectableText('Transfer ID: ${_lastResult!.transferId}'),
                        if (_lastResult!.ticket != null) ...[
                          const SizedBox(height: 8),
                          SelectableText('Ticket: ${_lastResult!.ticket}'),
                          const SizedBox(height: 8),
                          OutlinedButton.icon(
                            onPressed: () {
                              unawaited(
                                Clipboard.setData(
                                  ClipboardData(text: _lastResult!.ticket!),
                                ),
                              );
                              ScaffoldMessenger.of(context).showSnackBar(
                                const SnackBar(
                                  content: Text('Ticket copied to clipboard'),
                                ),
                              );
                            },
                            icon: const Icon(Icons.copy),
                            label: const Text('Copy Ticket'),
                          ),
                        ],
                      ],
                    ),
                  ),
                ),
              ),
            ],
          ],
        ),
      ),
    );
  }
}
