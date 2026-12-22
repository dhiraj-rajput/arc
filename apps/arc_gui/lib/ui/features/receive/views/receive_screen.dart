import 'dart:async';

import 'package:flutter/material.dart';

import '../../../../data/models/arc_models.dart';
import '../../../../data/repositories/arc_repository.dart';

/// Receive screen: paste share tickets, browse pre-download folder offers, and resolve approvals.
class ReceiveScreen extends StatefulWidget {
  const ReceiveScreen({super.key, required this.repository});

  final ArcRepository repository;

  @override
  State<ReceiveScreen> createState() => _ReceiveScreenState();
}

class _ReceiveScreenState extends State<ReceiveScreen> {
  final _ticketCtrl = TextEditingController();
  final _outDirCtrl = TextEditingController();
  bool _fetching = false;
  String? _statusMsg;

  @override
  void dispose() {
    _ticketCtrl.dispose();
    _outDirCtrl.dispose();
    super.dispose();
  }

  Future<void> _fetchTicket() async {
    final ticket = _ticketCtrl.text.trim();
    if (ticket.isEmpty) {
      setState(() => _statusMsg = 'Paste an arc1_ share ticket first.');
      return;
    }
    setState(() {
      _fetching = true;
      _statusMsg = null;
    });
    try {
      final res = await widget.repository.getByTicket(
        ticket: ticket,
        outDir: _outDirCtrl.text.trim().isEmpty ? null : _outDirCtrl.text.trim(),
      );
      if (!mounted) return;
      final dedup = (res.dedupBytes ?? 0) > 0
          ? ' (reused ${formatBytes(res.dedupBytes!)} via local dedup)'
          : '';
      setState(
        () => _statusMsg =
            'Received ${res.filesReceived} file(s) (${formatBytes(res.bytesReceived)}) into ${res.outDir}$dedup',
      );
    } catch (err) {
      if (!mounted) return;
      setState(() => _statusMsg = 'Error: $err');
    } finally {
      if (mounted) setState(() => _fetching = false);
    }
  }

  Future<void> _browseAndAccept(ArcOfferItem offer) async {
    try {
      final manifest = await widget.repository.fetchOfferManifest(offer.offerId);
      if (!mounted) return;
      final selected = <int>{for (var i = 0; i < manifest.names.length; i++) i};
      final confirmed = await showDialog<List<int>>(
        context: context,
        builder: (ctx) => StatefulBuilder(
          builder: (ctx, setDialogState) => AlertDialog(
            title: Text('Browse Offer from ${offer.fromLabel}'),
            content: ConstrainedBox(
              constraints: const BoxConstraints(maxWidth: 440, maxHeight: 360),
              child: ListView.builder(
                shrinkWrap: true,
                itemCount: manifest.names.length,
                itemBuilder: (_, idx) => CheckboxListTile(
                  value: selected.contains(idx),
                  title: Text(manifest.names[idx]),
                  onChanged: (checked) => setDialogState(() {
                    if (checked == true) {
                      selected.add(idx);
                    } else {
                      selected.remove(idx);
                    }
                  }),
                ),
              ),
            ),
            actions: [
              TextButton(
                onPressed: () => Navigator.of(ctx).pop(),
                child: const Text('Cancel'),
              ),
              FilledButton(
                onPressed: selected.isEmpty
                    ? null
                    : () => Navigator.of(ctx).pop(selected.toList()..sort()),
                child: Text('Download (${selected.length})'),
              ),
            ],
          ),
        ),
      );
      if (confirmed != null) {
        await widget.repository.acceptOffer(offer.offerId, selection: confirmed);
      }
    } catch (err) {
      if (!mounted) return;
      setState(() => _statusMsg = 'Manifest error: $err');
    }
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.repository,
      builder: (context, _) {
        final offers = widget.repository.offers;
        final approvals = widget.repository.approvals;
        return Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 820),
            child: ListView(
              padding: const EdgeInsets.all(20),
              children: [
                Semantics(
                  header: true,
                  child: Text(
                    'Receive by Ticket',
                    style: Theme.of(context).textTheme.headlineSmall,
                  ),
                ),
                const SizedBox(height: 12),
                TextField(
                  key: const Key('receive_ticket_field'),
                  controller: _ticketCtrl,
                  decoration: const InputDecoration(
                    labelText: 'Share Ticket (arc1_...)',
                    border: OutlineInputBorder(),
                  ),
                ),
                const SizedBox(height: 10),
                TextField(
                  controller: _outDirCtrl,
                  decoration: const InputDecoration(
                    labelText: 'Destination Folder (optional)',
                    border: OutlineInputBorder(),
                  ),
                ),
                const SizedBox(height: 12),
                Align(
                  alignment: Alignment.centerLeft,
                  child: FilledButton.icon(
                    key: const Key('receive_fetch_btn'),
                    onPressed: _fetching ? null : _fetchTicket,
                    icon: const Icon(Icons.download),
                    label: Text(_fetching ? 'Downloading…' : 'Download Ticket'),
                  ),
                ),
                if (_statusMsg != null) ...[
                  const SizedBox(height: 10),
                  Semantics(
                    container: true,
                    liveRegion: true,
                    child: Text(_statusMsg!),
                  ),
                ],
                const Divider(height: 32),
                Semantics(
                  header: true,
                  child: Text(
                    'Incoming Offers (${offers.length})',
                    style: Theme.of(context).textTheme.titleLarge,
                  ),
                ),
                const SizedBox(height: 8),
                if (offers.isEmpty)
                  const Text('No pending offers.')
                else
                  for (final offer in offers)
                    Card(
                      child: Padding(
                        padding: const EdgeInsets.all(16),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              '${offer.fromLabel} — ${offer.fileCount} file(s)',
                              style: Theme.of(context).textTheme.titleMedium,
                            ),
                            const SizedBox(height: 4),
                            Text(
                              '${formatBytes(offer.totalBytes)}${offer.note != null ? ' · ${offer.note}' : ''}',
                              style: Theme.of(context).textTheme.bodyMedium,
                            ),
                            const SizedBox(height: 12),
                            Wrap(
                              spacing: 8,
                              runSpacing: 8,
                              children: [
                                Semantics(
                                  label: 'Browse offer from ${offer.fromLabel}',
                                  button: true,
                                  excludeSemantics: true,
                                  child: OutlinedButton(
                                    onPressed: () => unawaited(_browseAndAccept(offer)),
                                    child: const Text('Browse'),
                                  ),
                                ),
                                Semantics(
                                  label: 'Accept offer from ${offer.fromLabel}',
                                  button: true,
                                  excludeSemantics: true,
                                  child: FilledButton(
                                    onPressed: () => unawaited(
                                      widget.repository.acceptOffer(offer.offerId),
                                    ),
                                    child: const Text('Accept'),
                                  ),
                                ),
                                Semantics(
                                  label: 'Decline offer from ${offer.fromLabel}',
                                  button: true,
                                  excludeSemantics: true,
                                  child: TextButton(
                                    onPressed: () => unawaited(
                                      widget.repository.declineOffer(offer.offerId),
                                    ),
                                    child: const Text('Decline'),
                                  ),
                                ),
                              ],
                            ),
                          ],
                        ),
                      ),
                    ),
                const Divider(height: 32),
                Semantics(
                  header: true,
                  child: Text(
                    'Pending Sender Approvals (${approvals.length})',
                    style: Theme.of(context).textTheme.titleLarge,
                  ),
                ),
                const SizedBox(height: 8),
                if (approvals.isEmpty)
                  const Text('No pending approval gates.')
                else
                  for (final item in approvals)
                    Card(
                      child: Padding(
                        padding: const EdgeInsets.all(16),
                        child: Column(
                          crossAxisAlignment: CrossAxisAlignment.start,
                          children: [
                            Text(
                              'Transfer ${item.transferId}',
                              style: Theme.of(context).textTheme.titleMedium,
                            ),
                            const SizedBox(height: 4),
                            Text('${item.waitingPeers.length} peer(s) waiting'),
                            const SizedBox(height: 12),
                            Wrap(
                              spacing: 8,
                              runSpacing: 8,
                              children: [
                                Semantics(
                                  label: 'Allow transfer ${item.transferId}',
                                  button: true,
                                  excludeSemantics: true,
                                  child: FilledButton(
                                    onPressed: () => unawaited(
                                      widget.repository.respondApproval(
                                        item.transferId,
                                        allow: true,
                                      ),
                                    ),
                                    child: const Text('Allow'),
                                  ),
                                ),
                                Semantics(
                                  label: 'Deny transfer ${item.transferId}',
                                  button: true,
                                  excludeSemantics: true,
                                  child: TextButton(
                                    onPressed: () => unawaited(
                                      widget.repository.respondApproval(
                                        item.transferId,
                                        allow: false,
                                      ),
                                    ),
                                    child: const Text('Deny'),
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
