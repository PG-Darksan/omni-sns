/// 一度フォロー（または鍵垢へフォロー申請）したユーザーの履歴ストア。
///
/// プラットフォーム × アカウント (`instanceId`) 単位で保持し、
/// ユーザー設定 (`shareFollowHistoryAcrossAccounts`) に応じて
/// アカウント横断共有 / アカウント別分離の両モードを切り替えられる。
class FollowHistoryEntry {
  const FollowHistoryEntry({
    required this.ts,
    this.status = 'f',
  });

  /// UNIX 秒
  final int ts;

  /// `'f'` (followed) または `'r'` (requested)
  final String status;

  Map<String, dynamic> toJson() => {
        'ts': ts,
        's': status,
      };

  static FollowHistoryEntry? fromJson(dynamic raw) {
    if (raw is! Map) return null;
    final rawTs = (raw['ts'] as num?)?.toInt() ?? 0;
    final ts = normalizeFollowHistoryTs(rawTs, 0);
    if (ts <= 0) return null;
    final status = normalizeFollowHistoryStatus(raw['s']?.toString());
    return FollowHistoryEntry(ts: ts, status: status);
  }
}

class FollowHistoryTargetInput {
  const FollowHistoryTargetInput({
    required this.handle,
    this.ts,
    this.status,
    this.force = false,
  });

  final String handle;
  final int? ts;
  final String? status;
  final bool force;
}

class FollowHistorySummary {
  const FollowHistorySummary({
    this.totalUniqueTargets = 0,
    this.totalRecords = 0,
    this.currentAccountTargets = 0,
    this.platformCount = 0,
  });

  final int totalUniqueTargets;
  final int totalRecords;
  final int currentAccountTargets;
  final int platformCount;
}

const int maxFollowHistoryTargetsPerActor = 3000;
const int _maxActorsPerPlatform = 64;
const int _maxPlatforms = 64;

String normalizeFollowHistoryStatus(String? raw) {
  final s = (raw ?? '').trim().toLowerCase();
  if (s == 'r' || s == 'req' || s == 'requested' || s == 'pending') {
    return 'r';
  }
  return 'f';
}

int normalizeFollowHistoryTs(int? raw, int fallbackSecs) {
  if (raw == null || raw <= 0) return fallbackSecs;
  if (raw > 10000000000) return raw ~/ 1000;
  return raw;
}

final RegExp _platformKeyRe = RegExp(r'^[a-z0-9._:-]+$');
final RegExp _targetHandleRe = RegExp(r'^[a-z0-9._:@-]+$');

String? normalizeFollowHistoryPlatformKey(String? raw) {
  if (raw == null) return null;
  final clean = raw.trim().toLowerCase();
  if (clean.isEmpty || clean.length > 80) return null;
  return _platformKeyRe.hasMatch(clean) ? clean : null;
}

String? normalizeFollowHistoryTargetHandle(String? raw) {
  if (raw == null) return null;
  var clean = raw.trim().toLowerCase();
  while (clean.startsWith('@')) {
    clean = clean.substring(1);
  }
  if (clean.isEmpty || clean.length > 80) return null;
  return _targetHandleRe.hasMatch(clean) ? clean : null;
}

bool _hostMatchesDomain(String host, String domain) {
  return host == domain ||
      (host.length > domain.length &&
          host.endsWith(domain) &&
          host[host.length - domain.length - 1] == '.');
}

/// URL からフォロー履歴のプラットフォームキーを決定する（Windows/Rust 版と同一規則）。
String? detectFollowHistoryPlatformKeyFromUrl(String? rawUrl) {
  if (rawUrl == null || rawUrl.trim().isEmpty) return null;
  final uri = Uri.tryParse(rawUrl.trim());
  if (uri == null) return null;
  final scheme = uri.scheme.toLowerCase();
  if (scheme != 'http' && scheme != 'https') return null;
  var host = uri.host.toLowerCase();
  while (host.endsWith('.')) {
    host = host.substring(0, host.length - 1);
  }
  if (host.isEmpty || host == 'localhost' || host == '127.0.0.1') return null;

  final firstLabel = host.split('.').first;
  const blockedPrefixes = {
    'mail',
    'accounts',
    'login',
    'auth',
    'oauth',
    'sso',
    'id',
    'signin',
    'signup',
    'checkout',
    'pay',
  };
  if (blockedPrefixes.contains(firstLabel)) return null;

  if (_hostMatchesDomain(host, 'google.com') ||
      _hostMatchesDomain(host, 'googleapis.com') ||
      _hostMatchesDomain(host, 'gstatic.com') ||
      host == 'appleid.apple.com' ||
      _hostMatchesDomain(host, 'microsoftonline.com') ||
      _hostMatchesDomain(host, 'live.com') ||
      _hostMatchesDomain(host, 'recaptcha.net') ||
      _hostMatchesDomain(host, 'hcaptcha.com') ||
      _hostMatchesDomain(host, 'stripe.com') ||
      _hostMatchesDomain(host, 'paypal.com') ||
      _hostMatchesDomain(host, 'cloudflare.com')) {
    return null;
  }

  if (_hostMatchesDomain(host, 'instagram.com')) return 'instagram';
  if (_hostMatchesDomain(host, 'threads.com') ||
      _hostMatchesDomain(host, 'threads.net')) {
    return 'threads';
  }
  if (_hostMatchesDomain(host, 'bsky.app')) return 'bluesky';
  if (_hostMatchesDomain(host, 'tiktok.com')) return 'tiktok';
  if (_hostMatchesDomain(host, 'facebook.com') ||
      _hostMatchesDomain(host, 'messenger.com')) {
    return 'facebook';
  }
  if (_hostMatchesDomain(host, 'mixi.social')) return 'mixi2';
  if (_hostMatchesDomain(host, 'mixi.jp')) return 'mixi';
  if (_hostMatchesDomain(host, 'reddit.com')) return 'reddit';
  if (host.startsWith('pinterest.') || host.contains('.pinterest.')) {
    return 'pinterest';
  }
  if (_hostMatchesDomain(host, 'tumblr.com')) return 'tumblr';
  if (_hostMatchesDomain(host, 'weibo.com') ||
      _hostMatchesDomain(host, 'weibo.cn')) {
    return 'weibo';
  }
  if (_hostMatchesDomain(host, 'vk.com')) return 'vk';
  if (_hostMatchesDomain(host, 'pixiv.net')) return 'pixiv';
  if (_hostMatchesDomain(host, 'twitch.tv')) return 'twitch';
  if (_hostMatchesDomain(host, 'linkedin.com')) return 'linkedin';
  if (_hostMatchesDomain(host, 'behance.net')) return 'behance';
  if (_hostMatchesDomain(host, 'dribbble.com')) return 'dribbble';
  if (_hostMatchesDomain(host, 'deviantart.com')) return 'deviantart';
  if (_hostMatchesDomain(host, 'ameblo.jp') ||
      _hostMatchesDomain(host, 'ameba.jp')) {
    return 'ameba';
  }
  if (_hostMatchesDomain(host, 'x.com') ||
      _hostMatchesDomain(host, 'twitter.com')) {
    return 'x';
  }

  final safeHost = host.replaceAll(RegExp(r'[^a-z0-9.-]'), '');
  if (safeHost.isEmpty) return null;
  final capped = safeHost.length > 64 ? safeHost.substring(0, 64) : safeHost;
  return 'host:$capped';
}

class FollowHistoryStore {
  FollowHistoryStore({
    Map<String, Map<String, Map<String, FollowHistoryEntry>>>? platforms,
  }) : platforms = platforms ?? <String, Map<String, Map<String, FollowHistoryEntry>>>{};

  /// `platformKey -> actorId (instanceId) -> targetHandle -> FollowHistoryEntry`
  final Map<String, Map<String, Map<String, FollowHistoryEntry>>> platforms;

  static void _pruneActorMap(Map<String, FollowHistoryEntry> map) {
    if (map.length <= maxFollowHistoryTargetsPerActor) return;
    final items = map.entries.toList()
      ..sort((a, b) => a.value.ts.compareTo(b.value.ts));
    final dropCount = map.length - maxFollowHistoryTargetsPerActor;
    for (var i = 0; i < dropCount; i++) {
      map.remove(items[i].key);
    }
  }

  /// 新規追加・状態変化があったエントリだけを返す。
  List<(String, FollowHistoryEntry)> recordTargets({
    required String platformKey,
    required String actorId,
    required List<FollowHistoryTargetInput> targets,
    int? nowSecs,
  }) {
    final pkey = normalizeFollowHistoryPlatformKey(platformKey);
    final aid = actorId.trim();
    if (pkey == null || aid.isEmpty || aid.length > 128 || targets.isEmpty) {
      return const [];
    }
    if (!platforms.containsKey(pkey) && platforms.length >= _maxPlatforms) {
      return const [];
    }
    final platformMap = platforms.putIfAbsent(
      pkey,
      () => <String, Map<String, FollowHistoryEntry>>{},
    );
    if (!platformMap.containsKey(aid) &&
        platformMap.length >= _maxActorsPerPlatform) {
      return const [];
    }
    final actorMap = platformMap.putIfAbsent(
      aid,
      () => <String, FollowHistoryEntry>{},
    );

    final effectiveNow =
        nowSecs ?? (DateTime.now().millisecondsSinceEpoch ~/ 1000);
    final changed = <(String, FollowHistoryEntry)>[];
    final limit = targets.length > 64 ? 64 : targets.length;
    for (var i = 0; i < limit; i++) {
      final item = targets[i];
      final handle = normalizeFollowHistoryTargetHandle(item.handle);
      if (handle == null) continue;
      final status = normalizeFollowHistoryStatus(item.status);
      final ts = normalizeFollowHistoryTs(item.ts, effectiveNow);
      final prev = actorMap[handle];

      final shouldWrite = prev == null ||
          (item.force
              ? (prev.status != status || ts > prev.ts)
              : (prev.status != status));
      if (shouldWrite) {
        final nextTs = prev == null ? ts : (prev.ts > ts ? prev.ts : ts);
        final entry = FollowHistoryEntry(ts: nextTs, status: status);
        actorMap[handle] = entry;
        changed.add((handle, entry));
      }
    }

    if (changed.isNotEmpty) {
      _pruneActorMap(actorMap);
    }
    return changed;
  }

  Map<String, dynamic> buildJsSnapshot({
    required String platformKey,
    required String viewerActorId,
    required bool shareAcrossAccounts,
    required Map<String, String> actorLabels,
    bool cleared = false,
  }) {
    final pkey = normalizeFollowHistoryPlatformKey(platformKey);
    if (pkey == null) {
      return {
        'platformKey': '',
        'shared': shareAcrossAccounts,
        'cleared': cleared,
        'self': <String, dynamic>{},
        'other': <String, dynamic>{},
      };
    }

    final selfMap = <String, dynamic>{};
    final otherAgg = <String, (int, String, List<String>)>{};
    final actors = platforms[pkey];
    if (actors != null) {
      final mine = actors[viewerActorId];
      if (mine != null) {
        for (final e in mine.entries) {
          selfMap[e.key] = [e.value.ts, e.value.status];
        }
      }
      if (shareAcrossAccounts) {
        for (final actorEntry in actors.entries) {
          if (actorEntry.key == viewerActorId) continue;
          final label = actorLabels[actorEntry.key] ?? '別アカウント';
          for (final t in actorEntry.value.entries) {
            final cur = otherAgg[t.key];
            if (cur == null) {
              otherAgg[t.key] = (t.value.ts, t.value.status, <String>[label]);
            } else {
              final nextTs = t.value.ts >= cur.$1 ? t.value.ts : cur.$1;
              final nextStatus = t.value.ts >= cur.$1 ? t.value.status : cur.$2;
              final labels = cur.$3;
              if (!labels.contains(label) && labels.length < 3) {
                labels.add(label);
              }
              otherAgg[t.key] = (nextTs, nextStatus, labels);
            }
          }
        }
      }
    }

    final otherMap = <String, dynamic>{};
    for (final e in otherAgg.entries) {
      final labels = List<String>.from(e.value.$3)..sort();
      otherMap[e.key] = [e.value.$1, e.value.$2, labels];
    }

    return {
      'platformKey': pkey,
      'shared': shareAcrossAccounts,
      'cleared': cleared,
      'self': selfMap,
      'other': otherMap,
    };
  }

  Map<String, dynamic>? buildJsDeltaForViewer({
    required String platformKey,
    required String sourceActorId,
    required String viewerActorId,
    required bool shareAcrossAccounts,
    required List<(String, FollowHistoryEntry)> changedHandles,
    required Map<String, String> actorLabels,
  }) {
    if (changedHandles.isEmpty) return null;
    final pkey = normalizeFollowHistoryPlatformKey(platformKey);
    if (pkey == null) return null;

    if (viewerActorId == sourceActorId) {
      final selfMap = <String, dynamic>{};
      for (final (handle, entry) in changedHandles) {
        selfMap[handle] = [entry.ts, entry.status];
      }
      return {
        'platformKey': pkey,
        'shared': shareAcrossAccounts,
        'self': selfMap,
        'other': <String, dynamic>{},
      };
    }

    if (!shareAcrossAccounts) return null;
    final actors = platforms[pkey];
    if (actors == null) return null;

    final otherMap = <String, dynamic>{};
    for (final (handle, _) in changedHandles) {
      var bestTs = 0;
      var bestStatus = 'f';
      final labels = <String>[];
      for (final actorEntry in actors.entries) {
        if (actorEntry.key == viewerActorId) continue;
        final rec = actorEntry.value[handle];
        if (rec == null) continue;
        if (rec.ts >= bestTs) {
          bestTs = rec.ts;
          bestStatus = rec.status;
        }
        final lbl = actorLabels[actorEntry.key] ?? '別アカウント';
        if (!labels.contains(lbl) && labels.length < 3) {
          labels.add(lbl);
        }
      }
      if (bestTs > 0) {
        labels.sort();
        otherMap[handle] = [bestTs, bestStatus, labels];
      }
    }
    if (otherMap.isEmpty) return null;

    return {
      'platformKey': pkey,
      'shared': true,
      'self': <String, dynamic>{},
      'other': otherMap,
    };
  }

  FollowHistorySummary summary({String? currentActorId}) {
    var totalRecords = 0;
    var currentAccountTargets = 0;
    var platformCount = 0;
    final uniqueTargets = <String>{};

    for (final pEntry in platforms.entries) {
      var hasAny = false;
      for (final aEntry in pEntry.value.entries) {
        if (aEntry.value.isEmpty) continue;
        hasAny = true;
        totalRecords += aEntry.value.length;
        if (currentActorId != null && aEntry.key == currentActorId) {
          currentAccountTargets += aEntry.value.length;
        }
        for (final handle in aEntry.value.keys) {
          uniqueTargets.add('${pEntry.key}\u0000$handle');
        }
      }
      if (hasAny) platformCount += 1;
    }

    return FollowHistorySummary(
      totalUniqueTargets: uniqueTargets.length,
      totalRecords: totalRecords,
      currentAccountTargets: currentAccountTargets,
      platformCount: platformCount,
    );
  }

  int clearAll() {
    final removed = summary().totalRecords;
    platforms.clear();
    return removed;
  }

  int clearActor(String actorId) {
    var removed = 0;
    final emptyPlatforms = <String>[];
    for (final pEntry in platforms.entries) {
      final removedMap = pEntry.value.remove(actorId);
      if (removedMap != null) {
        removed += removedMap.length;
      }
      if (pEntry.value.isEmpty) {
        emptyPlatforms.add(pEntry.key);
      }
    }
    for (final pkey in emptyPlatforms) {
      platforms.remove(pkey);
    }
    return removed;
  }

  Map<String, dynamic> toJson() {
    final outPlatforms = <String, dynamic>{};
    for (final pEntry in platforms.entries) {
      final outActors = <String, dynamic>{};
      for (final aEntry in pEntry.value.entries) {
        if (aEntry.value.isEmpty) continue;
        final outTargets = <String, dynamic>{};
        for (final tEntry in aEntry.value.entries) {
          outTargets[tEntry.key] = tEntry.value.toJson();
        }
        outActors[aEntry.key] = outTargets;
      }
      if (outActors.isNotEmpty) {
        outPlatforms[pEntry.key] = outActors;
      }
    }
    return {
      'version': 1,
      'platforms': outPlatforms,
    };
  }

  factory FollowHistoryStore.fromJson(Map<String, dynamic> json) {
    final store = FollowHistoryStore();
    final rawPlatforms = json['platforms'];
    if (rawPlatforms is! Map) return store;

    var pCount = 0;
    for (final pEntry in rawPlatforms.entries) {
      if (pCount >= _maxPlatforms) break;
      final pkey = normalizeFollowHistoryPlatformKey(pEntry.key.toString());
      if (pkey == null || pEntry.value is! Map) continue;
      final rawActors = pEntry.value as Map;
      final cleanActors = <String, Map<String, FollowHistoryEntry>>{};
      var aCount = 0;
      for (final aEntry in rawActors.entries) {
        if (aCount >= _maxActorsPerPlatform) break;
        final aid = aEntry.key.toString().trim();
        if (aid.isEmpty || aid.length > 128 || aEntry.value is! Map) continue;
        final rawTargets = aEntry.value as Map;
        final cleanTargets = <String, FollowHistoryEntry>{};
        for (final tEntry in rawTargets.entries) {
          final handle =
              normalizeFollowHistoryTargetHandle(tEntry.key.toString());
          final parsed = FollowHistoryEntry.fromJson(tEntry.value);
          if (handle != null && parsed != null) {
            cleanTargets[handle] = parsed;
          }
        }
        _pruneActorMap(cleanTargets);
        if (cleanTargets.isNotEmpty) {
          cleanActors[aid] = cleanTargets;
          aCount += 1;
        }
      }
      if (cleanActors.isNotEmpty) {
        store.platforms[pkey] = cleanActors;
        pCount += 1;
      }
    }
    return store;
  }
}
