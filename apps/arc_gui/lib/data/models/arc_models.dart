/// Immutable domain models mirroring the `arc-ipc` JSON-RPC 2.0 schema.
library;

class ArcWhoami {
  const ArcWhoami({
    required this.identityFingerprint,
    required this.shortTag,
    required this.handle,
    required this.displayName,
    required this.deviceName,
    required this.endpointId,
    required this.listenAddrs,
    required this.contactCount,
  });

  final String identityFingerprint;
  final String shortTag;
  final String handle;
  final String displayName;
  final String deviceName;
  final String endpointId;
  final List<String> listenAddrs;
  final int contactCount;

  factory ArcWhoami.fromJson(Map<String, dynamic> json) => ArcWhoami(
        identityFingerprint: (json['identityFingerprint'] as String?) ?? '',
        shortTag: (json['shortTag'] as String?) ?? '',
        handle: (json['handle'] as String?) ?? '@unknown',
        displayName: (json['displayName'] as String?) ?? 'Arc Device',
        deviceName: (json['deviceName'] as String?) ?? 'device',
        endpointId: (json['endpointId'] as String?) ?? '',
        listenAddrs: ((json['listenAddrs'] as List<dynamic>?) ?? const [])
            .whereType<String>()
            .toList(),
        contactCount: (json['contactCount'] as num?)?.toInt() ?? 0,
      );
}

class ArcDaemonStatus {
  const ArcDaemonStatus({
    required this.running,
    required this.version,
    required this.uptimeSecs,
    required this.activeTransfers,
    this.pid,
    this.networkMode,
  });

  final bool running;
  final int? pid;
  final String version;
  final int uptimeSecs;
  final int activeTransfers;
  final String? networkMode;

  factory ArcDaemonStatus.fromJson(Map<String, dynamic> json) => ArcDaemonStatus(
        running: (json['running'] as bool?) ?? false,
        pid: (json['pid'] as num?)?.toInt(),
        version: (json['version'] as String?) ?? '0.1.0',
        uptimeSecs: (json['uptimeSecs'] as num?)?.toInt() ?? 0,
        activeTransfers: (json['activeTransfers'] as num?)?.toInt() ?? 0,
        networkMode: json['networkMode'] as String?,
      );
}

class ArcTransferItem {
  const ArcTransferItem({
    required this.transferId,
    required this.state,
    required this.bytesTransferred,
    required this.totalBytes,
    required this.throughputBps,
    required this.stalled,
    this.etaSecs,
    this.route,
  });

  final String transferId;
  final String state;
  final int bytesTransferred;
  final int totalBytes;
  final int throughputBps;
  final int? etaSecs;
  final bool stalled;
  final String? route;

  double get progress =>
      totalBytes <= 0 ? 1.0 : (bytesTransferred / totalBytes).clamp(0.0, 1.0);

  bool get isActive =>
      state == 'queued' ||
      state == 'transferring' ||
      state == 'paused' ||
      state == 'verifying';

  factory ArcTransferItem.fromJson(Map<String, dynamic> json) => ArcTransferItem(
        transferId: (json['transferId'] as String?) ?? '',
        state: (json['state'] as String?) ?? 'queued',
        bytesTransferred: (json['bytesTransferred'] as num?)?.toInt() ?? 0,
        totalBytes: (json['totalBytes'] as num?)?.toInt() ?? 0,
        throughputBps: (json['throughputBps'] as num?)?.toInt() ?? 0,
        etaSecs: (json['etaSecs'] as num?)?.toInt(),
        stalled: (json['stalled'] as bool?) ?? false,
        route: json['route'] as String?,
      );
}

class ArcSendResult {
  const ArcSendResult({
    required this.transferId,
    required this.state,
    this.ticket,
  });

  final String transferId;
  final String state;
  final String? ticket;

  factory ArcSendResult.fromJson(Map<String, dynamic> json) => ArcSendResult(
        transferId: (json['transferId'] as String?) ?? '',
        state: (json['state'] as String?) ?? 'queued',
        ticket: json['ticket'] as String?,
      );
}

class ArcGetResult {
  const ArcGetResult({
    required this.transferId,
    required this.outDir,
    required this.filesReceived,
    required this.bytesReceived,
    this.dedupBytes,
  });

  final String transferId;
  final String outDir;
  final int filesReceived;
  final int bytesReceived;
  final int? dedupBytes;

  factory ArcGetResult.fromJson(Map<String, dynamic> json) => ArcGetResult(
        transferId: (json['transferId'] as String?) ?? '',
        outDir: (json['outDir'] as String?) ?? '',
        filesReceived: (json['filesReceived'] as num?)?.toInt() ?? 0,
        bytesReceived: (json['bytesReceived'] as num?)?.toInt() ?? 0,
        dedupBytes: (json['dedupBytes'] as num?)?.toInt(),
      );
}

class ArcOfferItem {
  const ArcOfferItem({
    required this.offerId,
    required this.fromLabel,
    required this.state,
    required this.fileCount,
    required this.totalBytes,
    required this.topNames,
    required this.expiresAtUnix,
    this.note,
  });

  final String offerId;
  final String fromLabel;
  final String state;
  final int fileCount;
  final int totalBytes;
  final List<String> topNames;
  final String? note;
  final int expiresAtUnix;

  factory ArcOfferItem.fromJson(Map<String, dynamic> json) => ArcOfferItem(
        offerId: (json['offerId'] as String?) ?? '',
        fromLabel: (json['fromLabel'] as String?) ?? 'unknown',
        state: (json['state'] as String?) ?? 'pending',
        fileCount: (json['fileCount'] as num?)?.toInt() ?? 0,
        totalBytes: (json['totalBytes'] as num?)?.toInt() ?? 0,
        topNames: ((json['topNames'] as List<dynamic>?) ?? const [])
            .whereType<String>()
            .toList(),
        note: json['note'] as String?,
        expiresAtUnix: (json['expiresAtUnix'] as num?)?.toInt() ?? 0,
      );
}

class ArcOfferManifest {
  const ArcOfferManifest({
    required this.offerId,
    required this.names,
    required this.namesComplete,
    required this.totalBytes,
    required this.fileCount,
  });

  final String offerId;
  final List<String> names;
  final bool namesComplete;
  final int totalBytes;
  final int fileCount;

  factory ArcOfferManifest.fromJson(Map<String, dynamic> json) =>
      ArcOfferManifest(
        offerId: (json['offerId'] as String?) ?? '',
        names: ((json['names'] as List<dynamic>?) ?? const [])
            .whereType<String>()
            .toList(),
        namesComplete: (json['namesComplete'] as bool?) ?? false,
        totalBytes: (json['totalBytes'] as num?)?.toInt() ?? 0,
        fileCount: (json['fileCount'] as num?)?.toInt() ?? 0,
      );
}

class ArcApprovalItem {
  const ArcApprovalItem({
    required this.transferId,
    required this.rootHash,
    required this.waitingPeers,
  });

  final String transferId;
  final String rootHash;
  final List<String> waitingPeers;

  factory ArcApprovalItem.fromJson(Map<String, dynamic> json) => ArcApprovalItem(
        transferId: (json['transferId'] as String?) ?? '',
        rootHash: (json['rootHash'] as String?) ?? '',
        waitingPeers: ((json['waitingPeers'] as List<dynamic>?) ?? const [])
            .whereType<String>()
            .toList(),
      );
}

class ArcContactSummary {
  const ArcContactSummary({
    required this.handle,
    required this.fingerprint,
    required this.policy,
    required this.deviceCount,
    required this.fullyTrusted,
  });

  final String handle;
  final String fingerprint;
  final String policy;
  final int deviceCount;
  final bool fullyTrusted;

  factory ArcContactSummary.fromJson(Map<String, dynamic> json) =>
      ArcContactSummary(
        handle: (json['handle'] as String?) ?? '',
        fingerprint: (json['fingerprint'] as String?) ?? '',
        policy: (json['policy'] as String?) ?? 'ask',
        deviceCount: (json['deviceCount'] as num?)?.toInt() ?? 1,
        fullyTrusted: (json['fullyTrusted'] as bool?) ?? false,
      );
}

class ArcHistoryEntry {
  const ArcHistoryEntry({
    required this.transferId,
    required this.direction,
    required this.peerOrTicket,
    required this.rootHash,
    required this.files,
    required this.totalBytes,
    required this.destPath,
    required this.completedAtUnix,
    required this.status,
  });

  final String transferId;
  final String direction;
  final String peerOrTicket;
  final String rootHash;
  final int files;
  final int totalBytes;
  final String destPath;
  final int completedAtUnix;
  final String status;

  factory ArcHistoryEntry.fromJson(Map<String, dynamic> json) => ArcHistoryEntry(
        transferId: (json['transferId'] as String?) ?? '',
        direction: (json['direction'] as String?) ?? 'get',
        peerOrTicket: (json['peerOrTicket'] as String?) ?? '',
        rootHash: (json['rootHash'] as String?) ?? '',
        files: (json['files'] as num?)?.toInt() ?? 0,
        totalBytes: (json['totalBytes'] as num?)?.toInt() ?? 0,
        destPath: (json['destPath'] as String?) ?? '',
        completedAtUnix: (json['completedAtUnix'] as num?)?.toInt() ?? 0,
        status: (json['status'] as String?) ?? 'completed',
      );
}

class ArcDoctorCheck {
  const ArcDoctorCheck({
    required this.name,
    required this.status,
    required this.detail,
  });

  final String name;
  final String status;
  final String detail;

  factory ArcDoctorCheck.fromJson(Map<String, dynamic> json) => ArcDoctorCheck(
        name: (json['name'] as String?) ?? '',
        status: (json['status'] as String?) ?? 'ok',
        detail: (json['detail'] as String?) ?? '',
      );
}

class ArcBenchmarkResult {
  const ArcBenchmarkResult({
    required this.workload,
    required this.cc,
    required this.filesPerRun,
    required this.bytesPerRun,
    required this.medianTransferMbS,
    required this.medianE2eMbS,
  });

  final String workload;
  final String cc;
  final int filesPerRun;
  final int bytesPerRun;
  final double medianTransferMbS;
  final double medianE2eMbS;

  factory ArcBenchmarkResult.fromJson(Map<String, dynamic> json) =>
      ArcBenchmarkResult(
        workload: (json['workload'] as String?) ?? 'large',
        cc: (json['cc'] as String?) ?? 'cubic',
        filesPerRun: (json['filesPerRun'] as num?)?.toInt() ?? 1,
        bytesPerRun: (json['bytesPerRun'] as num?)?.toInt() ?? 0,
        medianTransferMbS: (json['medianTransferMbS'] as num?)?.toDouble() ?? 0,
        medianE2eMbS: (json['medianE2eMbS'] as num?)?.toDouble() ?? 0,
      );
}

/// Human-friendly byte formatter shared across all views.
String formatBytes(int bytes) {
  if (bytes < 1024) return '$bytes B';
  if (bytes < 1024 * 1024) return '${(bytes / 1024).toStringAsFixed(1)} KiB';
  if (bytes < 1024 * 1024 * 1024) {
    return '${(bytes / (1024 * 1024)).toStringAsFixed(1)} MiB';
  }
  return '${(bytes / (1024 * 1024 * 1024)).toStringAsFixed(2)} GiB';
}
