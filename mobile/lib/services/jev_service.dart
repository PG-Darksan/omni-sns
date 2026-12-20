import 'dart:async';
import 'dart:convert';

import 'package:flutter/foundation.dart';
import 'package:shared_preferences/shared_preferences.dart';

import 'local_judge.dart';

/// よく使う分類プリセット
const List<String> kJevPresetCategories = <String>[
  '女の子',
  'カフェ・グルメ',
  'イラスト・絵師',
  'ペット・動物',
  'ファッション・美容',
  '写真・カメラ',
];

/// フォロー中・フォロワー一覧の1行ぶんの判定材料。
class JevAccountCandidate {
  const JevAccountCandidate({
    required this.username,
    this.displayName = '',
    this.bio = '',
    this.platform = 'instagram',
  });

  final String username;
  final String displayName;
  final String bio;
  final String platform;
}

typedef LocalJudgeLoader = Future<LocalJudge> Function();

/// 分類フィルタ（端末内判定）の設定と判定を受け持つサービス（Android / Dart 版）。
///
/// クラス名・保存キーは外部 API（Jev / TypeSafe）を使っていた頃のまま。v1.8.16 からは
/// [LocalJudge] で端末内だけで判定し、通信・費用・API キーは一切使わない。
class JevService extends ChangeNotifier {
  JevService({
    LocalJudgeLoader? judgeLoader,
    bool inMemoryOnly = false,
  })  : _judgeLoader = judgeLoader ?? LocalJudge.load,
        _inMemoryOnly = inMemoryOnly,
        _loaded = inMemoryOnly;

  /// 分類欄の初期値（未入力）。ユーザーが分類を入力するまでフィルタは動作しない。
  static const defaultCategory = '';

  /// v1.8.9 以前の初期値。保存データの移行判定にのみ使用する。
  static const legacyDefaultCategory = '女の子';

  static const _settingsPrefKey = 'omnisns_jev_settings_v1';

  /// 2: 分類欄の自動入力をやめた版（v1.8.10）/ 3: 端末内判定に切り替えた版（v1.8.16）
  static const _settingsSchemaVersion = 3;

  /// 外部 API 時代の判定キャッシュ。端末内判定では不要なので読み込み時に削除する。
  static const _legacyCachePrefKey = 'omnisns_jev_cache_v1';
  static const _maxRecentCategories = 10;

  final LocalJudgeLoader _judgeLoader;
  final bool _inMemoryOnly;
  bool _loaded;
  Future<void>? _loading;
  LocalJudge? _judge;

  bool _enabled = false;
  String _category = defaultCategory;
  List<String> _recentCategories = <String>[];
  bool _showUnknown = false;

  bool get enabled => _enabled;
  bool get hasCategory => _category.trim().isNotEmpty;
  bool get isActive => _enabled && hasCategory;
  String get category => _category;

  /// 表示用の分類名（未入力なら「未設定」）。
  String get categoryLabel => hasCategory ? _category : '未設定';
  List<String> get recentCategories => List.unmodifiable(_recentCategories);

  /// 「女の子」判定で、手がかりが足りず判定できなかったアカウントも表示するか。
  bool get showUnknown => _showUnknown;

  /// 現在の分類が「女の子」プリセット（名前辞書による判定）か。
  bool get isFemaleMode => isFemalePresetCategory(_category);

  static String normalizeCategory(String raw) {
    final cleaned = raw.replaceAll(RegExp(r'\s+'), ' ').trim();
    if (cleaned.isEmpty) return '';
    final runes = cleaned.runes.toList();
    return runes.length > 60 ? String.fromCharCodes(runes.take(60)) : cleaned;
  }

  static bool isFemalePresetCategory(String category) {
    final norm = normalizeCategory(category).toLowerCase();
    const presets = <String>{
      '女の子',
      'おんなのこ',
      '女性',
      '女子',
      '女性のみ',
      '女の子のみ',
      '女性個人',
      '女性アカウント',
      '女性個人アカウント',
      'female',
      'girl',
      'girls',
      'woman',
      'women',
    };
    return presets.contains(norm);
  }

  static String categoryCacheToken(String category) {
    if (isFemalePresetCategory(category)) return '__preset_female__';
    return normalizeCategory(category).toLowerCase();
  }

  Future<void> ensureLoaded() {
    if (_loaded) return Future.value();
    return _loading ??= _load();
  }

  Future<void> _load() async {
    var needsResave = false;
    try {
      final prefs = await SharedPreferences.getInstance();
      final rawSettings = prefs.getString(_settingsPrefKey);
      if (rawSettings != null && rawSettings.isNotEmpty) {
        final json = jsonDecode(rawSettings) as Map<String, dynamic>;
        _enabled = (json['enabled'] as bool?) ?? false;
        _category =
            normalizeCategory((json['category'] as String?) ?? defaultCategory);
        _showUnknown = (json['showUnknown'] as bool?) ?? false;
        final rawRecents = json['recentCategories'];
        if (rawRecents is List) {
          _recentCategories = rawRecents
              .whereType<String>()
              .map(normalizeCategory)
              .where((c) => c.isNotEmpty)
              .toSet()
              .take(_maxRecentCategories)
              .toList();
        }
        final schema = (json['v'] as num?)?.toInt() ?? 1;
        // 外部 API 時代は API キーがないとフィルタが動かなかった。
        // キー未設定で ON のままだった人が、更新しただけで急に絞り込まれないよう OFF に戻す。
        final legacyKey = (json['apiKey'] as String?)?.trim() ?? '';
        final wasActive = _enabled && legacyKey.isNotEmpty && _category.isNotEmpty;
        // 旧バージョンは分類欄に「女の子」を自動で入れて保存していた。
        // フィルタを使っていない場合は自動入力分とみなし、分類欄を空に戻す。
        if (schema < 2 && _category == legacyDefaultCategory && !wasActive) {
          _category = defaultCategory;
          _recentCategories.remove(legacyDefaultCategory);
        }
        if (schema < 3) {
          _enabled = wasActive;
          needsResave = true;
        }
        if (_recentCategories.isEmpty && _category.isNotEmpty) {
          _recentCategories = <String>[_category];
        }
      }
      if (prefs.containsKey(_legacyCachePrefKey)) {
        await prefs.remove(_legacyCachePrefKey);
      }
    } catch (e) {
      debugPrint('分類フィルタ設定の読み込みに失敗: $e');
    } finally {
      _loaded = true;
      notifyListeners();
    }
    if (needsResave && !_inMemoryOnly) await _saveSettings();
  }

  /// 設定を更新し、判定結果が変わり得る変更（分類・判定できないアカウントの扱い）があったかを返す。
  Future<bool> updateSettings({
    bool? enabled,
    String? category,
    bool? showUnknown,
  }) async {
    await ensureLoaded();
    final prevCatToken = categoryCacheToken(_category);
    final prevShowUnknown = _showUnknown;

    if (category != null) {
      final norm = normalizeCategory(category);
      _category = norm;
      if (norm.isNotEmpty) {
        _recentCategories.removeWhere(
          (x) => x.toLowerCase() == norm.toLowerCase(),
        );
        _recentCategories.insert(0, norm);
        if (_recentCategories.length > _maxRecentCategories) {
          _recentCategories =
              _recentCategories.take(_maxRecentCategories).toList();
        }
      }
    }
    if (enabled != null) _enabled = enabled;
    if (showUnknown != null) _showUnknown = showUnknown;
    notifyListeners();
    if (!_inMemoryOnly) await _saveSettings();

    return prevCatToken != categoryCacheToken(_category) ||
        prevShowUnknown != _showUnknown;
  }

  Map<String, dynamic> jsConfigPayload({bool resetJudged = false}) {
    return <String, dynamic>{
      'enabled': isActive,
      'category': _category,
      'showUnknown': _showUnknown,
      'resetJudged': resetJudged,
    };
  }

  /// 候補アカウント群が現在の分類に一致するかを端末内で判定し、`username -> 表示するか` を返す。
  Future<Map<String, bool>> judgeAccounts(
    List<JevAccountCandidate> candidates,
  ) async {
    await ensureLoaded();
    if (!isActive || candidates.isEmpty) return const <String, bool>{};
    final judge = _judge ??= await _judgeLoader();

    final femaleMode = isFemaleMode;
    final category = _category;
    final showUnknown = _showUnknown;
    final result = <String, bool>{};
    for (final c in candidates) {
      final user = c.username.trim();
      if (user.isEmpty) continue;
      final j = femaleMode
          ? judge.judgeFemale(c.username, c.displayName, c.bio)
          : judge.judgeCategory(category, c.username, c.displayName, c.bio);
      result[c.username] = switch (j.verdict) {
        LocalVerdict.match => true,
        LocalVerdict.noMatch => false,
        LocalVerdict.unknown => showUnknown,
      };
    }
    return result;
  }

  Future<void> _saveSettings() async {
    try {
      final prefs = await SharedPreferences.getInstance();
      await prefs.setString(
        _settingsPrefKey,
        jsonEncode({
          'v': _settingsSchemaVersion,
          'enabled': _enabled,
          'category': _category,
          'recentCategories': _recentCategories,
          'showUnknown': _showUnknown,
        }),
      );
    } catch (e) {
      debugPrint('分類フィルタ設定の保存に失敗: $e');
    }
  }
}
