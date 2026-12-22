import 'package:flutter/material.dart';

import '../../../../data/models/arc_models.dart';
import '../../../../data/repositories/arc_repository.dart';

/// Searchable transfer history screen.
class HistoryScreen extends StatefulWidget {
  const HistoryScreen({super.key, required this.repository});

  final ArcRepository repository;

  @override
  State<HistoryScreen> createState() => _HistoryScreenState();
}

class _HistoryScreenState extends State<HistoryScreen> {
  final _searchCtrl = TextEditingController();
  String _query = '';

  @override
  void dispose() {
    _searchCtrl.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.repository,
      builder: (context, _) {
        final q = _query.trim().toLowerCase();
        final entries = widget.repository.history.where((e) {
          if (q.isEmpty) return true;
          return e.peerOrTicket.toLowerCase().contains(q) ||
              e.destPath.toLowerCase().contains(q) ||
              e.transferId.toLowerCase().contains(q);
        }).toList();

        return Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 860),
            child: ListView(
              padding: const EdgeInsets.all(20),
              children: [
                Semantics(
                  header: true,
                  child: Text(
                    'Transfer History',
                    style: Theme.of(context).textTheme.headlineSmall,
                  ),
                ),
                const SizedBox(height: 12),
                TextField(
                  controller: _searchCtrl,
                  decoration: InputDecoration(
                    labelText: 'Search peer, path, or transfer ID',
                    prefixIcon: const Icon(Icons.search),
                    suffixIcon: _query.isNotEmpty
                        ? IconButton(
                            tooltip: 'Clear search',
                            icon: const Icon(Icons.clear),
                            onPressed: () {
                              _searchCtrl.clear();
                              setState(() => _query = '');
                            },
                          )
                        : null,
                    border: const OutlineInputBorder(),
                  ),
                  onChanged: (v) => setState(() => _query = v),
                ),
                const SizedBox(height: 12),
                Semantics(
                  container: true,
                  liveRegion: true,
                  child: Text(
                    entries.isEmpty
                        ? 'No matching transfer history.'
                        : 'Showing ${entries.length} transfer record(s).',
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                ),
                const SizedBox(height: 8),
                for (final entry in entries)
                  Card(
                    child: ListTile(
                      leading: Icon(
                        entry.direction == 'send'
                            ? Icons.north_east
                            : Icons.south_west,
                        semanticLabel:
                            entry.direction == 'send' ? 'Sent' : 'Received',
                      ),
                      title: Text('${entry.peerOrTicket} (${entry.status})'),
                      subtitle: Text(
                        '${entry.files} file(s) · ${formatBytes(entry.totalBytes)} · ${entry.destPath}',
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
