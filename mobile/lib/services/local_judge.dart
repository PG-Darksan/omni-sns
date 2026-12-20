// 端末内（オフライン）の分類判定（Android / Dart 版）。
//
// v1.8.15 までは外部 API（TypeSafe の Jev）にアイコン画像と名前を送って判定していたが、
// v1.8.16 からは名前辞書とキーワードによる点数計算だけで判定し、通信・費用は発生しない。
//
// このファイルは Windows 版 `src-tauri/src/local_judge.rs` の忠実な移植であり、
// 辞書 `assets/name_gender_dict.json` と共通テストケース
// `test/fixtures/local_judge_cases.json` を両方で共有している。
// アルゴリズムを変えるときは両方を同時に直すこと。
//
// 注意: Dart の String.length は UTF-16 単位なので、Rust の chars().count() に相当する
// 長さ計算・文字単位の処理はすべて runes（コードポイント）で行う。

import 'dart:convert';

import 'package:flutter/services.dart' show rootBundle;

/// 合計点がこれ以上なら「女の子」と判定する。
const double kFemaleMinScore = 2.0;

/// 合計点がこれ以下なら「女の子ではない」と判定する（間は「判定できない」）。
const double kNotFemaleMaxScore = -1.5;

const double _displayExact = 3.0;
const double _displayAffix = 2.0;
const double _usernameExact = 2.5;
const double _usernameAffix = 2.0;
const double _kanjiEnding = 2.0;
const double _honorificFemale = 0.5;
const double _honorificMale = -1.0;
const double _nameCap = 4.0;
const double _usernameCap = 3.0;
const double _keywordCap = 4.0;
const double _businessNamePenalty = -4.0;
const double _businessScore = -10.0;
const int _maxDisplayTokens = 8;
const int _maxUsernameTokens = 6;

enum LocalVerdict { match, noMatch, unknown }

class LocalJudgement {
  const LocalJudgement(this.verdict, this.score);

  final LocalVerdict verdict;
  final double score;
}

enum _Gender { female, male, unisex }

double _sign(_Gender g) => switch (g) {
      _Gender.female => 1.0,
      _Gender.male => -1.0,
      _Gender.unisex => 0.0,
    };

enum _Source { display, username }

double _exactWeight(_Source s) =>
    s == _Source.display ? _displayExact : _usernameExact;

double _affixWeight(_Source s) =>
    s == _Source.display ? _displayAffix : _usernameAffix;

/// コードポイント数（Rust の chars().count() 相当）。
int _charLen(String s) => s.runes.length;

/// コードポイント順の比較（Rust の str の比較と同じ順序）。
int _cpCompare(String a, String b) {
  final ra = a.runes.toList();
  final rb = b.runes.toList();
  final n = ra.length < rb.length ? ra.length : rb.length;
  for (var i = 0; i < n; i++) {
    final d = ra[i] - rb[i];
    if (d != 0) return d;
  }
  return ra.length - rb.length;
}

/// 長い順（同じ長さはコードポイント順）。Rust 版と処理順をそろえる。
int _longestFirst(String a, String b) {
  final d = _charLen(b) - _charLen(a);
  if (d != 0) return d;
  return _cpCompare(a, b);
}

void _insertGender(Map<String, _Gender> map, String key, _Gender g) {
  final prev = map[key];
  if (prev == null) {
    map[key] = g;
  } else if (prev != g) {
    map[key] = _Gender.unisex;
  }
}

class _Affix {
  const _Affix(this.name, this.len, this.gender);

  final String name;
  final int len;
  final _Gender gender;
}

class _Weighted {
  const _Weighted(this.text, this.weight);

  final String text;
  final double weight;
}

class LocalJudge {
  LocalJudge._({
    required Map<String, _Gender> kana,
    required Map<String, _Gender> kanaCollapsed,
    required List<_Affix> kanaAffix,
    required Map<String, _Gender> kanji,
    required List<_Affix> kanjiAffix,
    required Map<String, _Gender> latin,
    required Set<int> femaleEndings,
    required Set<int> maleEndings,
    required List<String> endingStopwords,
    required List<_Weighted> honorifics,
    required List<_Weighted> keywords,
    required List<_Weighted> latinKeywords,
    required List<_Weighted> acronymKeywords,
    required List<String> businessPhrases,
    required List<String> businessWords,
    required List<String> businessNamePhrases,
    required List<String> businessNeutral,
    required List<String> businessUsernameParts,
    required List<MapEntry<String, List<String>>> categorySynonyms,
  })  : _kana = kana,
        _kanaCollapsed = kanaCollapsed,
        _kanaAffix = kanaAffix,
        _kanji = kanji,
        _kanjiAffix = kanjiAffix,
        _latin = latin,
        _femaleEndings = femaleEndings,
        _maleEndings = maleEndings,
        _endingStopwords = endingStopwords,
        _honorifics = honorifics,
        _keywords = keywords,
        _latinKeywords = latinKeywords,
        _acronymKeywords = acronymKeywords,
        _businessPhrases = businessPhrases,
        _businessWords = businessWords,
        _businessNamePhrases = businessNamePhrases,
        _businessNeutral = businessNeutral,
        _businessUsernameParts = businessUsernameParts,
        _categorySynonyms = categorySynonyms;

  static const assetPath = 'assets/name_gender_dict.json';

  final Map<String, _Gender> _kana;
  final Map<String, _Gender> _kanaCollapsed;

  /// 3文字以上の名前（長い順）。姓名連結などの前方・後方一致に使う。
  final List<_Affix> _kanaAffix;
  final Map<String, _Gender> _kanji;

  /// 2文字以上の漢字名（長い順）。「佐藤花子」のような姓＋名の後方一致に使う。
  final List<_Affix> _kanjiAffix;
  final Map<String, _Gender> _latin;
  final Set<int> _femaleEndings;
  final Set<int> _maleEndings;
  final List<String> _endingStopwords;
  final List<_Weighted> _honorifics;
  final List<_Weighted> _keywords;
  final List<_Weighted> _latinKeywords;
  final List<_Weighted> _acronymKeywords;
  final List<String> _businessPhrases;
  final List<String> _businessWords;
  final List<String> _businessNamePhrases;
  final List<String> _businessNeutral;
  final List<String> _businessUsernameParts;
  final List<MapEntry<String, List<String>>> _categorySynonyms;

  static Future<LocalJudge>? _loading;

  /// アプリ同梱の辞書から作った共有インスタンス。
  static Future<LocalJudge> load() {
    return _loading ??= rootBundle
        .loadString(assetPath)
        .then(LocalJudge.fromJson);
  }

  factory LocalJudge.fromJson(String json) {
    final raw = jsonDecode(json) as Map<String, dynamic>;
    List<String> strings(String key) =>
        (raw[key] as List<dynamic>).cast<String>().toList();
    Map<String, double> weights(String key) => {
          for (final e in (raw[key] as Map<String, dynamic>).entries)
            e.key: (e.value as num).toDouble(),
        };

    final kana = <String, _Gender>{};
    final kanaCollapsed = <String, _Gender>{};
    for (final (list, g) in [
      (strings('female_kana'), _Gender.female),
      (strings('male_kana'), _Gender.male),
      (strings('unisex_kana'), _Gender.unisex),
    ]) {
      for (final name in list) {
        _insertGender(kana, name, g);
        _insertGender(kanaCollapsed, _collapseLongVowels(name), g);
      }
    }
    final kanaAffix = <_Affix>[
      for (final e in kana.entries)
        if (_charLen(e.key) >= 3) _Affix(e.key, _charLen(e.key), e.value),
    ]..sort(_compareAffix);

    final kanji = <String, _Gender>{};
    for (final (list, g) in [
      (strings('female_kanji'), _Gender.female),
      (strings('male_kanji'), _Gender.male),
      (strings('unisex_kanji'), _Gender.unisex),
    ]) {
      for (final name in list) {
        _insertGender(kanji, name, g);
      }
    }
    final kanjiAffix = <_Affix>[
      for (final e in kanji.entries)
        if (_charLen(e.key) >= 2) _Affix(e.key, _charLen(e.key), e.value),
    ]..sort(_compareAffix);

    final latin = <String, _Gender>{};
    for (final (list, g) in [
      (strings('female_latin'), _Gender.female),
      (strings('male_latin'), _Gender.male),
    ]) {
      for (final name in list) {
        _insertGender(latin, name.toLowerCase(), g);
      }
    }

    Set<int> firstChars(List<String> list) => {
          for (final s in list)
            if (s.isNotEmpty) s.runes.first,
        };

    final honorifics = <_Weighted>[
      for (final s in strings('honorific_suffixes_female'))
        _Weighted(s, _honorificFemale),
      for (final s in strings('honorific_suffixes_neutral')) _Weighted(s, 0.0),
      for (final s in strings('honorific_suffixes_male'))
        _Weighted(s, _honorificMale),
    ]..sort((a, b) => _longestFirst(a.text, b.text));

    final keywords = <_Weighted>[
      for (final e in weights('keywords').entries)
        _Weighted(normalizeWidth(e.key), e.value),
    ]..sort((a, b) => _longestFirst(a.text, b.text));
    final latinKeywords = <_Weighted>[
      for (final e in weights('latin_keywords').entries)
        _Weighted(e.key.toLowerCase(), e.value),
    ]..sort((a, b) => _longestFirst(a.text, b.text));
    final acronymKeywords = <_Weighted>[
      for (final e in weights('acronym_keywords').entries)
        _Weighted(e.key, e.value),
    ]..sort((a, b) => _longestFirst(a.text, b.text));

    List<String> lowerAll(List<String> list) =>
        [for (final s in list) normalizeWidth(s).toLowerCase()];

    final synonymsRaw = raw['category_synonyms'] as Map<String, dynamic>;
    final categorySynonyms = <MapEntry<String, List<String>>>[
      for (final e in synonymsRaw.entries)
        MapEntry(
          _normalizeForCategory(e.key),
          [
            for (final w in (e.value as List<dynamic>).cast<String>())
              if (_normalizeForCategory(w).isNotEmpty) _normalizeForCategory(w),
          ],
        ),
    ]..sort((a, b) => _cpCompare(a.key, b.key));

    return LocalJudge._(
      kana: kana,
      kanaCollapsed: kanaCollapsed,
      kanaAffix: kanaAffix,
      kanji: kanji,
      kanjiAffix: kanjiAffix,
      latin: latin,
      femaleEndings: firstChars(strings('female_kanji_endings')),
      maleEndings: firstChars(strings('male_kanji_endings')),
      endingStopwords: strings('kanji_ending_stopwords'),
      honorifics: honorifics,
      keywords: keywords,
      latinKeywords: latinKeywords,
      acronymKeywords: acronymKeywords,
      businessPhrases: lowerAll(strings('business_phrases')),
      businessWords: lowerAll(strings('business_words')),
      businessNamePhrases: lowerAll(strings('business_name_phrases')),
      businessNeutral: lowerAll(strings('business_neutral'))
        ..sort(_longestFirst),
      businessUsernameParts: lowerAll(strings('business_username_parts')),
      categorySynonyms: categorySynonyms,
    );
  }

  static int _compareAffix(_Affix a, _Affix b) {
    final d = b.len - a.len;
    if (d != 0) return d;
    return _cpCompare(a.name, b.name);
  }

  /// 「女の子（女性個人アカウント）」かどうかを判定する。
  LocalJudgement judgeFemale(String username, String displayName, String bio) {
    final (hardBusiness, weakBusiness) =
        _businessState(username, displayName, bio);
    if (hardBusiness) {
      return const LocalJudgement(LocalVerdict.noMatch, _businessScore);
    }
    final names = (_scoreDisplay(displayName) + _scoreUsername(username))
        .clamp(-_nameCap, _nameCap)
        .toDouble();
    final score = names + _scoreKeywords(displayName, bio) + weakBusiness;
    final verdict = score >= kFemaleMinScore
        ? LocalVerdict.match
        : score <= kNotFemaleMaxScore
            ? LocalVerdict.noMatch
            : LocalVerdict.unknown;
    return LocalJudgement(verdict, score);
  }

  /// 「女の子」以外の自由入力分類は、分類名（とプリセットの関連語）が名前・ユーザー名・自己紹介に
  /// 含まれるかで判定する。
  LocalJudgement judgeCategory(
    String category,
    String username,
    String displayName,
    String bio,
  ) {
    final words = _categoryKeywords(category);
    if (words.isEmpty) return const LocalJudgement(LocalVerdict.unknown, 0.0);
    final text = _normalizeForCategory('$displayName\n$username\n$bio');
    final matched = words.any(
      (w) => _isAscii(w) ? _containsWordStart(text, w) : text.contains(w),
    );
    return matched
        ? const LocalJudgement(LocalVerdict.match, 1.0)
        : const LocalJudgement(LocalVerdict.noMatch, 0.0);
  }

  static final RegExp _categorySeparator = RegExp(r'[\s・、,/|。]');

  List<String> _categoryKeywords(String category) {
    final norm = _normalizeForCategory(category.trim());
    final out = <String>[];
    void push(String raw) {
      final w = raw.trim();
      if (w.isNotEmpty && !out.contains(w)) out.add(w);
    }

    for (final part in norm.split(_categorySeparator)) {
      push(part);
    }
    for (final entry in _categorySynonyms) {
      if (entry.key == norm) {
        for (final w in entry.value) {
          push(w);
        }
      }
    }
    return out;
  }

  (bool, double) _businessState(
    String username,
    String displayName,
    String bio,
  ) {
    String stripNeutral(String s) {
      var t = s;
      for (final n in _businessNeutral) {
        if (t.contains(n)) t = t.replaceAll(n, ' ');
      }
      return t;
    }

    final text = stripNeutral(
      '${normalizeWidth(displayName)}\n${normalizeWidth(bio)}'.toLowerCase(),
    );
    var hard = _businessPhrases.any(text.contains) ||
        _businessWords.any((w) => _containsWord(text, w));
    final ulower = username.toLowerCase();
    hard = hard || _businessUsernameParts.any(ulower.contains);

    final display = stripNeutral(normalizeWidth(displayName).toLowerCase());
    hard = hard || _endsWithShopChar(display);

    final weak = _businessNamePhrases.any(
      (p) => _isAscii(p) ? _containsWord(display, p) : display.contains(p),
    );
    return (hard, weak ? _businessNamePenalty : 0.0);
  }

  double _scoreDisplay(String displayName) {
    final norm = normalizeWidth(displayName);
    var sum = 0.0;
    for (final tok in _tokenize(norm).take(_maxDisplayTokens)) {
      sum += switch (tok.kind) {
        _TokenKind.kana => _scoreKanaToken(tok.text, _Source.display, false),
        _TokenKind.kanji => _scoreKanjiToken(tok.text),
        _TokenKind.latin => _scoreLatinToken(tok.text, _Source.display),
      };
    }
    return sum.clamp(-_nameCap, _nameCap).toDouble();
  }

  static final RegExp _nonLowerAscii = RegExp(r'[^a-z]');

  double _scoreUsername(String username) {
    final lower = normalizeWidth(username).toLowerCase();
    var sum = 0.0;
    for (final tok in lower
        .split(_nonLowerAscii)
        .where((t) => t.isNotEmpty)
        .take(_maxUsernameTokens)) {
      sum += _scoreLatinToken(tok, _Source.username);
    }
    return sum.clamp(-_usernameCap, _usernameCap).toDouble();
  }

  double _scoreLatinToken(String token, _Source source) {
    final t = _collapseRepeats(token);
    if (_charLen(t) < 3) return 0.0;
    final g = _latin[t];
    if (g != null) return _sign(g) * _exactWeight(source);
    final kana = romajiToKana(t);
    if (kana == null) return 0.0;
    return _scoreKanaToken(kana, source, true);
  }

  double _scoreKanaToken(String token, _Source source, bool romaji) {
    final exact = _lookupKanaExact(token, romaji);
    if (exact != null) return _sign(exact) * _exactWeight(source);
    final (base, honor) = _stripHonorific(token);
    if (base.isEmpty) return honor;
    if (base != token) {
      final g = _lookupKanaExact(base, romaji);
      if (g != null) return honor + _sign(g) * _exactWeight(source);
    }
    if (_charLen(base) >= 4) {
      final g = _lookupKanaAffix(base);
      if (g != null) return honor + _sign(g) * _affixWeight(source);
    }
    return honor;
  }

  _Gender? _lookupKanaExact(String token, bool romaji) {
    final g = _kana[token];
    if (g != null) return g;
    if (romaji) return _kanaCollapsed[_collapseLongVowels(token)];
    return null;
  }

  _Gender? _lookupKanaAffix(String token) {
    final n = _charLen(token);
    var foundLen = 0;
    _Gender? found;
    for (final a in _kanaAffix) {
      if (found != null && a.len < foundLen) break;
      if (a.len + 2 > n) continue;
      if (token.endsWith(a.name) || token.startsWith(a.name)) {
        found = (found != null && found != a.gender) ? _Gender.unisex : a.gender;
        foundLen = a.len;
      }
    }
    return found;
  }

  (String, double) _stripHonorific(String token) {
    for (final h in _honorifics) {
      if (token.endsWith(h.text)) {
        return (token.substring(0, token.length - h.text.length), h.weight);
      }
    }
    return (token, 0.0);
  }

  static final int _kimi = '君'.runes.first;
  static final int _sama = '様'.runes.first;

  double _scoreKanjiToken(String token) {
    final chars = token.runes.toList();
    var honor = 0.0;
    if (chars.length > 1) {
      final last = chars.last;
      if (last == _kimi) {
        honor = _honorificMale;
        chars.removeLast();
      } else if (last == _sama) {
        chars.removeLast();
      }
    }
    final t = String.fromCharCodes(chars);
    final n = chars.length;
    final exact = _kanji[t];
    if (exact != null) return honor + _sign(exact) * _displayExact;
    if (n >= 3 && n <= 6) {
      var foundLen = 0;
      _Gender? found;
      for (final a in _kanjiAffix) {
        if (found != null && a.len < foundLen) break;
        if (a.len >= n || n - a.len > 3) continue;
        if (t.endsWith(a.name)) {
          found =
              (found != null && found != a.gender) ? _Gender.unisex : a.gender;
          foundLen = a.len;
        }
      }
      if (found != null) return honor + _sign(found) * _displayExact;
    }
    if (n >= 2 && n <= 5 && !_endingStopwords.any(t.endsWith)) {
      final last = chars[n - 1];
      if (_femaleEndings.contains(last)) return honor + _kanjiEnding;
      if (_maleEndings.contains(last)) return honor - _kanjiEnding;
    }
    return honor;
  }

  double _scoreKeywords(String displayName, String bio) {
    var text = '${normalizeWidth(displayName)}\n${normalizeWidth(bio)}';
    var sum = 0.0;
    for (final k in _keywords) {
      if (text.contains(k.text)) {
        sum += k.weight;
        text = text.replaceAll(k.text, ' ');
      }
    }
    final lower = text.toLowerCase();
    for (final k in _latinKeywords) {
      if (_containsWord(lower, k.text)) sum += k.weight;
    }
    for (final k in _acronymKeywords) {
      if (_containsAcronym(text, k.text)) sum += k.weight;
    }
    return sum.clamp(-_keywordCap, _keywordCap).toDouble();
  }
}

// ───────────────────────── 文字列ユーティリティ ─────────────────────────

final List<int> _halfKana =
    '。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン'
        .runes
        .toList();
final Set<int> _voiceable = 'カキクケコサシスセソタチツテトハヒフヘホ'.runes.toSet();
final Set<int> _semiVoiceable = 'ハヒフヘホ'.runes.toSet();
final int _katakanaU = 'ウ'.runes.first;
final int _katakanaVu = 'ヴ'.runes.first;

/// 全角英数記号→半角、全角スペース→半角、半角カタカナ→全角カタカナ（濁点・半濁点を合成）。
String normalizeWidth(String s) {
  final out = <int>[];
  for (final cp in s.runes) {
    if (cp >= 0xFF01 && cp <= 0xFF5E) {
      out.add(cp - 0xFEE0);
    } else if (cp == 0x3000) {
      out.add(0x20);
    } else if (cp >= 0xFF61 && cp <= 0xFF9D) {
      out.add(_halfKana[cp - 0xFF61]);
    } else if (cp == 0xFF9E || cp == 0xFF9F) {
      if (out.isNotEmpty) {
        final prev = out.removeLast();
        out.add(_combineSoundMark(prev, cp == 0xFF9F));
      }
    } else {
      out.add(cp);
    }
  }
  return String.fromCharCodes(out);
}

int _combineSoundMark(int prev, bool semi) {
  if (semi) {
    return _semiVoiceable.contains(prev) ? prev + 2 : prev;
  }
  if (_voiceable.contains(prev)) return prev + 1;
  if (prev == _katakanaU) return _katakanaVu;
  return prev;
}

int _kataToHira(int cp) => (cp >= 0x30A1 && cp <= 0x30F6) ? cp - 0x60 : cp;

String _normalizeForCategory(String s) => String.fromCharCodes(
      normalizeWidth(s).runes.map(_kataToHira),
    ).toLowerCase();

final Set<int> _rowA = 'あかがさざただなはばぱまやらわぁゃゎ'.runes.toSet();
final Set<int> _rowI = 'いきぎしじちぢにひびぴみりぃ'.runes.toSet();
final Set<int> _rowU = 'うくぐすずつづぬふぶぷむゆるぅゅゔ'.runes.toSet();
final Set<int> _rowE = 'えけげせぜてでねへべぺめれぇ'.runes.toSet();
final Set<int> _rowO = 'おこごそぞとどのほぼぽもよろをぉょ'.runes.toSet();

String? _vowelOf(int cp) {
  if (_rowA.contains(cp)) return 'a';
  if (_rowI.contains(cp)) return 'i';
  if (_rowU.contains(cp)) return 'u';
  if (_rowE.contains(cp)) return 'e';
  if (_rowO.contains(cp)) return 'o';
  return null;
}

const int _longMark = 0x30FC; // ー
final int _hiraA = 'あ'.runes.first;
final int _hiraI = 'い'.runes.first;
final int _hiraU = 'う'.runes.first;
final int _hiraO = 'お'.runes.first;

/// かなの長音記号「ー」を直前の母音に合わせて置き換える（ゆーか→ゆうか、けーこ→けいこ）。
String _expandLongVowelMarks(String token) {
  final out = <int>[];
  int? prev;
  for (final cp in token.runes) {
    if (cp == _longMark) {
      final v = prev == null ? null : _vowelOf(prev);
      final rep = switch (v) {
        'a' => _hiraA,
        'i' || 'e' => _hiraI,
        'u' || 'o' => _hiraU,
        _ => null,
      };
      if (rep != null) out.add(rep);
      continue;
    }
    out.add(cp);
    prev = cp;
  }
  return String.fromCharCodes(out);
}

/// ローマ字表記で省かれがちな長音（おう・うう・おお）を縮めた形。辞書照合の補助にだけ使う。
String _collapseLongVowels(String kana) {
  final out = <int>[];
  String? prevVowel;
  for (final cp in kana.runes) {
    if (cp == _hiraU && (prevVowel == 'o' || prevVowel == 'u')) continue;
    if (cp == _hiraO && prevVowel == 'o') continue;
    out.add(cp);
    prevVowel = _vowelOf(cp);
  }
  return String.fromCharCodes(out);
}

/// 同じ文字が3つ以上続く部分を1文字にする（yuiii→yui）。
String _collapseRepeats(String s) {
  final chars = s.runes.toList();
  final out = <int>[];
  var i = 0;
  while (i < chars.length) {
    final c = chars[i];
    var j = i;
    while (j < chars.length && chars[j] == c) {
      j++;
    }
    final run = j - i;
    if (run >= 3) {
      out.add(c);
    } else {
      for (var k = 0; k < run; k++) {
        out.add(c);
      }
    }
    i = j;
  }
  return String.fromCharCodes(out);
}

enum _TokenKind { latin, kana, kanji }

class _Token {
  _Token(this.kind, this.text);

  final _TokenKind kind;
  String text;
}

bool _isAsciiUpper(int cp) => cp >= 0x41 && cp <= 0x5A;
bool _isAsciiLower(int cp) => cp >= 0x61 && cp <= 0x7A;
bool _isAsciiDigit(int cp) => cp >= 0x30 && cp <= 0x39;
bool _isAsciiAlpha(int cp) => _isAsciiUpper(cp) || _isAsciiLower(cp);
bool _isAsciiAlnum(int cp) => _isAsciiAlpha(cp) || _isAsciiDigit(cp);
bool _isAscii(String s) => s.codeUnits.every((u) => u < 0x80);

final int _iterationMark = '々'.runes.first;

(_TokenKind, int)? _classifyChar(int cp) {
  if (_isAsciiUpper(cp)) return (_TokenKind.latin, cp + 0x20);
  if (_isAsciiLower(cp)) return (_TokenKind.latin, cp);
  if ((cp >= 0x3041 && cp <= 0x3096) || cp == _longMark) {
    return (_TokenKind.kana, cp);
  }
  if (cp >= 0x30A1 && cp <= 0x30F6) return (_TokenKind.kana, _kataToHira(cp));
  if (cp == _iterationMark ||
      (cp >= 0x3400 && cp <= 0x4DBF) ||
      (cp >= 0x4E00 && cp <= 0x9FFF) ||
      (cp >= 0xF900 && cp <= 0xFAFF)) {
    return (_TokenKind.kanji, cp);
  }
  return null;
}

/// 文字種（英字・かな・漢字）が続く範囲ごとに区切る。記号・数字・絵文字・空白は区切りになる。
List<_Token> _tokenize(String s) {
  final tokens = <_Token>[];
  _TokenKind? curKind;
  var cur = <int>[];
  void flush() {
    if (curKind != null) tokens.add(_Token(curKind!, String.fromCharCodes(cur)));
    curKind = null;
    cur = <int>[];
  }

  for (final cp in s.runes) {
    final c = _classifyChar(cp);
    if (c == null) {
      flush();
      continue;
    }
    final (kind, ch) = c;
    if (curKind != kind) {
      flush();
      curKind = kind;
    }
    cur.add(ch);
  }
  flush();
  for (final t in tokens) {
    if (t.kind == _TokenKind.kana) t.text = _expandLongVowelMarks(t.text);
  }
  tokens.removeWhere((t) => t.text.isEmpty);
  return tokens;
}

bool _isVowel(String c) =>
    c == 'a' || c == 'i' || c == 'u' || c == 'e' || c == 'o';

const Map<String, String> _romajiSyllables = <String, String>{
  'kya': 'きゃ', 'kyu': 'きゅ', 'kyo': 'きょ',
  'gya': 'ぎゃ', 'gyu': 'ぎゅ', 'gyo': 'ぎょ',
  'sha': 'しゃ', 'shi': 'し', 'shu': 'しゅ', 'she': 'しぇ', 'sho': 'しょ',
  'sya': 'しゃ', 'syu': 'しゅ', 'syo': 'しょ',
  'zya': 'じゃ', 'zyu': 'じゅ', 'zyo': 'じょ',
  'jya': 'じゃ', 'jyu': 'じゅ', 'jyo': 'じょ',
  'cha': 'ちゃ', 'chi': 'ち', 'chu': 'ちゅ', 'che': 'ちぇ', 'cho': 'ちょ',
  'tya': 'ちゃ', 'tyu': 'ちゅ', 'tyo': 'ちょ',
  'cya': 'ちゃ', 'cyu': 'ちゅ', 'cyo': 'ちょ',
  'tsu': 'つ',
  'nya': 'にゃ', 'nyu': 'にゅ', 'nyo': 'にょ',
  'hya': 'ひゃ', 'hyu': 'ひゅ', 'hyo': 'ひょ',
  'bya': 'びゃ', 'byu': 'びゅ', 'byo': 'びょ',
  'pya': 'ぴゃ', 'pyu': 'ぴゅ', 'pyo': 'ぴょ',
  'mya': 'みゃ', 'myu': 'みゅ', 'myo': 'みょ',
  'rya': 'りゃ', 'ryu': 'りゅ', 'ryo': 'りょ',
  'ka': 'か', 'ki': 'き', 'ku': 'く', 'ke': 'け', 'ko': 'こ',
  'ga': 'が', 'gi': 'ぎ', 'gu': 'ぐ', 'ge': 'げ', 'go': 'ご',
  'sa': 'さ', 'si': 'し', 'su': 'す', 'se': 'せ', 'so': 'そ',
  'za': 'ざ', 'zi': 'じ', 'zu': 'ず', 'ze': 'ぜ', 'zo': 'ぞ',
  'ja': 'じゃ', 'ji': 'じ', 'ju': 'じゅ', 'je': 'じぇ', 'jo': 'じょ',
  'ta': 'た', 'ti': 'ち', 'tu': 'つ', 'te': 'て', 'to': 'と',
  'da': 'だ', 'di': 'ぢ', 'du': 'づ', 'de': 'で', 'do': 'ど',
  'na': 'な', 'ni': 'に', 'nu': 'ぬ', 'ne': 'ね', 'no': 'の',
  'ha': 'は', 'hi': 'ひ', 'hu': 'ふ', 'he': 'へ', 'ho': 'ほ',
  'fa': 'ふぁ', 'fi': 'ふぃ', 'fu': 'ふ', 'fe': 'ふぇ', 'fo': 'ふぉ',
  'ba': 'ば', 'bi': 'び', 'bu': 'ぶ', 'be': 'べ', 'bo': 'ぼ',
  'pa': 'ぱ', 'pi': 'ぴ', 'pu': 'ぷ', 'pe': 'ぺ', 'po': 'ぽ',
  'ma': 'ま', 'mi': 'み', 'mu': 'む', 'me': 'め', 'mo': 'も',
  'ya': 'や', 'yu': 'ゆ', 'yo': 'よ',
  'ra': 'ら', 'ri': 'り', 'ru': 'る', 're': 'れ', 'ro': 'ろ',
  'wa': 'わ', 'wo': 'を',
};

const Map<String, String> _vowelKana = <String, String>{
  'a': 'あ',
  'i': 'い',
  'u': 'う',
  'e': 'え',
  'o': 'お',
};

/// ローマ字（ヘボン式・訓令式の混在可）をひらがなに変換する。変換できない文字があれば null。
String? romajiToKana(String input) {
  final lowered = _collapseRepeats(input.toLowerCase())
      .split('')
      .map((c) => c == 'l' ? 'r' : c)
      .toList();
  // oh＋子音/末尾 → ou（ohno→ouno）、m＋b/p → n（jumpei→junpei）
  final s = <String>[];
  for (var i = 0; i < lowered.length; i++) {
    final c = lowered[i];
    final next = i + 1 < lowered.length ? lowered[i + 1] : null;
    if (c == 'h' &&
        i > 0 &&
        lowered[i - 1] == 'o' &&
        (next == null || (!_isVowel(next) && next != 'y'))) {
      s.add('u');
      continue;
    }
    if (c == 'm' && (next == 'b' || next == 'p')) {
      s.add('n');
      continue;
    }
    s.add(c);
  }
  if (s.isEmpty ||
      !s.every((c) => c.length == 1 && _isAsciiLower(c.codeUnitAt(0)))) {
    return null;
  }
  String? at(int i) => i < s.length ? s[i] : null;
  final out = StringBuffer();
  var i = 0;
  while (i < s.length) {
    final c = s[i];
    if (_isVowel(c)) {
      out.write(_vowelKana[c]);
      i++;
      continue;
    }
    if (c == 'n') {
      final nx = at(i + 1);
      if (nx == null) {
        out.write('ん');
        i++;
        continue;
      }
      if (nx == 'n') {
        final after = at(i + 2);
        out.write('ん');
        i += (after == null || (!_isVowel(after) && after != 'y')) ? 2 : 1;
        continue;
      }
      if (!_isVowel(nx) && nx != 'y') {
        out.write('ん');
        i++;
        continue;
      }
    }
    final nx = at(i + 1);
    if (nx != null && nx == c && !_isVowel(c)) {
      out.write('っ');
      i++;
      continue;
    }
    if (c == 't' && at(i + 1) == 'c' && at(i + 2) == 'h') {
      out.write('っ');
      i++;
      continue;
    }
    var matched = false;
    for (final len in const [3, 2]) {
      if (i + len <= s.length) {
        final key = s.sublist(i, i + len).join();
        final k = _romajiSyllables[key];
        if (k != null) {
          out.write(k);
          i += len;
          matched = true;
          break;
        }
      }
    }
    if (!matched) return null;
  }
  return out.toString();
}

/// 英数字の単語境界で `word` を含むか（前後が英数字でない）。`hay` は小文字化済みであること。
bool _containsWord(String hay, String word) {
  if (word.isEmpty) return false;
  var start = 0;
  while (true) {
    final abs = hay.indexOf(word, start);
    if (abs < 0) return false;
    final end = abs + word.length;
    final beforeOk = abs == 0 || !_isAsciiAlnum(hay.codeUnitAt(abs - 1));
    final afterOk = end >= hay.length || !_isAsciiAlnum(hay.codeUnitAt(end));
    if (beforeOk && afterOk) return true;
    start = end;
  }
}

/// 単語の先頭が境界になっている位置で `word` を含むか（catlover は cat に一致、bobcat は一致しない）。
bool _containsWordStart(String hay, String word) {
  if (word.isEmpty) return false;
  var start = 0;
  while (true) {
    final abs = hay.indexOf(word, start);
    if (abs < 0) return false;
    if (abs == 0 || !_isAsciiAlnum(hay.codeUnitAt(abs - 1))) return true;
    start = abs + word.length;
  }
}

/// 大文字の略語（OL / JK など）を、前後が英字でない位置で含むか。
bool _containsAcronym(String hay, String word) {
  if (word.isEmpty) return false;
  var start = 0;
  while (true) {
    final abs = hay.indexOf(word, start);
    if (abs < 0) return false;
    final end = abs + word.length;
    final beforeOk = abs == 0 || !_isAsciiAlpha(hay.codeUnitAt(abs - 1));
    final afterOk = end >= hay.length || !_isAsciiAlpha(hay.codeUnitAt(end));
    if (beforeOk && afterOk) return true;
    start = end;
  }
}

final int _shopChar = '店'.runes.first;
final int _yaChar = '屋'.runes.first;
final int _buChar = '部'.runes.first;

/// 表示名の最後の文字（記号を除く）が「店」「屋」ならお店とみなす（「部屋」は除く）。
bool _endsWithShopChar(String displayLower) {
  final letters =
      displayLower.runes.where((cp) => _classifyChar(cp) != null).toList();
  if (letters.isEmpty) return false;
  final last = letters.last;
  if (last == _shopChar) return true;
  if (last == _yaChar) {
    return !(letters.length >= 2 && letters[letters.length - 2] == _buChar);
  }
  return false;
}
