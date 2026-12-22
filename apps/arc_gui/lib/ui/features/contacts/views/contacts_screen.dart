import 'package:flutter/material.dart';

import '../../../../data/repositories/arc_repository.dart';

/// Contacts & CPace/SAS pairing screen.
class ContactsScreen extends StatefulWidget {
  const ContactsScreen({super.key, required this.repository});

  final ArcRepository repository;

  @override
  State<ContactsScreen> createState() => _ContactsScreenState();
}

class _ContactsScreenState extends State<ContactsScreen> {
  Map<String, dynamic>? _pairingSession;

  Future<void> _startPair() async {
    final session = await widget.repository.startPairing();
    if (!mounted) return;
    setState(() => _pairingSession = session);
  }

  @override
  Widget build(BuildContext context) {
    return ListenableBuilder(
      listenable: widget.repository,
      builder: (context, _) {
        final contacts = widget.repository.contacts;
        final rawWords = _pairingSession?['words'];
        return Center(
          child: ConstrainedBox(
            constraints: const BoxConstraints(maxWidth: 820),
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
                        'Contacts (${contacts.length})',
                        style: Theme.of(context).textTheme.headlineSmall,
                      ),
                    ),
                    FilledButton.icon(
                      key: const Key('start_pairing_btn'),
                      onPressed: _startPair,
                      icon: const Icon(Icons.qr_code),
                      label: const Text('Pair New Device'),
                    ),
                  ],
                ),
                if (_pairingSession != null) ...[
                  const SizedBox(height: 12),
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
                              'Pairing Code: ${_pairingSession!['code'] ?? '—'}',
                              style: Theme.of(context).textTheme.titleLarge,
                            ),
                            if (rawWords is List<dynamic>)
                              Text(
                                'Verification Words: ${rawWords.join(' · ')}',
                              ),
                          ],
                        ),
                      ),
                    ),
                  ),
                ],
                const SizedBox(height: 14),
                if (contacts.isEmpty)
                  const Text('No paired contacts yet.')
                else
                  for (final c in contacts)
                    Card(
                      child: ListTile(
                        leading: Icon(
                          c.fullyTrusted ? Icons.verified : Icons.person_outline,
                          semanticLabel: c.fullyTrusted
                              ? 'Verified contact'
                              : 'Unverified contact',
                        ),
                        title: Text(c.handle),
                        subtitle: Text(
                          'Policy: ${c.policy} · ${c.deviceCount} device(s) · '
                          '${c.fingerprint.substring(0, c.fingerprint.length.clamp(0, 12))}',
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
