//! 端末内（オフライン）の分類判定。
//!
//! v1.8.15 までは外部 API（TypeSafe の Jev）にアイコン画像と名前を送って判定していたが、
//! v1.8.16 からは名前辞書とキーワードによる点数計算だけで判定し、通信・費用は発生しない。
//!
//! 辞書は `mobile/assets/name_gender_dict.json`（Android 版と共通）を埋め込んで使う。
//! Android 版（`mobile/lib/services/local_judge.dart`）は同じアルゴリズムの移植であり、
//! 共通テストケース `mobile/test/fixtures/local_judge_cases.json` で結果の一致を確認している。
//! アルゴリズムを変えるときは両方を同時に直すこと。

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde::Deserialize;

const DICT_JSON: &str = include_str!("../../mobile/assets/name_gender_dict.json");

/// 合計点がこれ以上なら「女の子」と判定する。
pub const FEMALE_MIN_SCORE: f64 = 2.0;
/// 合計点がこれ以下なら「女の子ではない」と判定する（間は「判定できない」）。
pub const NOT_FEMALE_MAX_SCORE: f64 = -1.5;

const DISPLAY_EXACT: f64 = 3.0;
const DISPLAY_AFFIX: f64 = 2.0;
const USERNAME_EXACT: f64 = 2.5;
const USERNAME_AFFIX: f64 = 2.0;
const KANJI_ENDING: f64 = 2.0;
const HONORIFIC_FEMALE: f64 = 0.5;
const HONORIFIC_MALE: f64 = -1.0;
const NAME_CAP: f64 = 4.0;
const USERNAME_CAP: f64 = 3.0;
const KEYWORD_CAP: f64 = 4.0;
const BUSINESS_NAME_PENALTY: f64 = -4.0;
const BUSINESS_SCORE: f64 = -10.0;
const MAX_DISPLAY_TOKENS: usize = 8;
const MAX_USERNAME_TOKENS: usize = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Match,
    NoMatch,
    Unknown,
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // score は調整・テスト用
pub struct Judgement {
    pub verdict: Verdict,
    pub score: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gender {
    Female,
    Male,
    Unisex,
}

impl Gender {
    fn sign(self) -> f64 {
        match self {
            Gender::Female => 1.0,
            Gender::Male => -1.0,
            Gender::Unisex => 0.0,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Display,
    Username,
}

impl Source {
    fn exact(self) -> f64 {
        match self {
            Source::Display => DISPLAY_EXACT,
            Source::Username => USERNAME_EXACT,
        }
    }
    fn affix(self) -> f64 {
        match self {
            Source::Display => DISPLAY_AFFIX,
            Source::Username => USERNAME_AFFIX,
        }
    }
}

#[derive(Deserialize)]
struct RawDict {
    female_kana: Vec<String>,
    male_kana: Vec<String>,
    unisex_kana: Vec<String>,
    female_kanji: Vec<String>,
    male_kanji: Vec<String>,
    unisex_kanji: Vec<String>,
    female_latin: Vec<String>,
    male_latin: Vec<String>,
    female_kanji_endings: Vec<String>,
    male_kanji_endings: Vec<String>,
    kanji_ending_stopwords: Vec<String>,
    honorific_suffixes_female: Vec<String>,
    honorific_suffixes_neutral: Vec<String>,
    honorific_suffixes_male: Vec<String>,
    keywords: HashMap<String, f64>,
    latin_keywords: HashMap<String, f64>,
    acronym_keywords: HashMap<String, f64>,
    business_phrases: Vec<String>,
    business_words: Vec<String>,
    business_name_phrases: Vec<String>,
    business_neutral: Vec<String>,
    business_username_parts: Vec<String>,
    category_synonyms: HashMap<String, Vec<String>>,
}

pub struct LocalJudge {
    kana: HashMap<String, Gender>,
    kana_collapsed: HashMap<String, Gender>,
    /// 3文字以上の名前（長い順）。姓名連結などの前方・後方一致に使う。
    kana_affix: Vec<(String, usize, Gender)>,
    kanji: HashMap<String, Gender>,
    /// 2文字以上の漢字名（長い順）。「佐藤花子」のような姓＋名の後方一致に使う。
    kanji_affix: Vec<(String, usize, Gender)>,
    latin: HashMap<String, Gender>,
    female_endings: HashSet<char>,
    male_endings: HashSet<char>,
    ending_stopwords: Vec<String>,
    honorifics: Vec<(String, f64)>,
    keywords: Vec<(String, f64)>,
    latin_keywords: Vec<(String, f64)>,
    acronym_keywords: Vec<(String, f64)>,
    business_phrases: Vec<String>,
    business_words: Vec<String>,
    business_name_phrases: Vec<String>,
    business_neutral: Vec<String>,
    business_username_parts: Vec<String>,
    category_synonyms: Vec<(String, Vec<String>)>,
}

fn char_len(s: &str) -> usize {
    s.chars().count()
}

/// 長い順（同じ長さはコードポイント順）に並べる。Dart 版と処理順をそろえるため。
fn sort_longest_first<T>(items: &mut [(String, T)]) {
    items.sort_by(|a, b| char_len(&b.0).cmp(&char_len(&a.0)).then_with(|| a.0.cmp(&b.0)));
}

fn sorted_strings_longest_first(items: Vec<String>) -> Vec<String> {
    let mut pairs: Vec<(String, ())> = items.into_iter().map(|s| (s, ())).collect();
    sort_longest_first(&mut pairs);
    pairs.into_iter().map(|(s, _)| s).collect()
}

fn insert_gender(map: &mut HashMap<String, Gender>, key: String, g: Gender) {
    match map.get(&key) {
        Some(prev) if *prev != g => {
            map.insert(key, Gender::Unisex);
        }
        Some(_) => {}
        None => {
            map.insert(key, g);
        }
    }
}

impl LocalJudge {
    /// 埋め込み辞書から作った共有インスタンス。
    pub fn shared() -> &'static LocalJudge {
        static INSTANCE: OnceLock<LocalJudge> = OnceLock::new();
        INSTANCE.get_or_init(|| LocalJudge::from_json(DICT_JSON).expect("name_gender_dict.json が不正です"))
    }

    pub fn from_json(json: &str) -> Result<Self, String> {
        let raw: RawDict = serde_json::from_str(json).map_err(|e| e.to_string())?;

        let mut kana = HashMap::new();
        let mut kana_collapsed = HashMap::new();
        let mut kana_affix = Vec::new();
        for (list, g) in [
            (&raw.female_kana, Gender::Female),
            (&raw.male_kana, Gender::Male),
            (&raw.unisex_kana, Gender::Unisex),
        ] {
            for name in list {
                insert_gender(&mut kana, name.clone(), g);
                insert_gender(&mut kana_collapsed, collapse_long_vowels(name), g);
            }
        }
        for (name, g) in &kana {
            let n = char_len(name);
            if n >= 3 {
                kana_affix.push((name.clone(), n, *g));
            }
        }
        kana_affix.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut kanji = HashMap::new();
        for (list, g) in [
            (&raw.female_kanji, Gender::Female),
            (&raw.male_kanji, Gender::Male),
            (&raw.unisex_kanji, Gender::Unisex),
        ] {
            for name in list {
                insert_gender(&mut kanji, name.clone(), g);
            }
        }
        let mut kanji_affix: Vec<(String, usize, Gender)> = kanji
            .iter()
            .filter(|(k, _)| char_len(k) >= 2)
            .map(|(k, g)| (k.clone(), char_len(k), *g))
            .collect();
        kanji_affix.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut latin = HashMap::new();
        for (list, g) in [(&raw.female_latin, Gender::Female), (&raw.male_latin, Gender::Male)] {
            for name in list {
                insert_gender(&mut latin, name.to_lowercase(), g);
            }
        }

        let first_chars = |list: &Vec<String>| -> HashSet<char> {
            list.iter().filter_map(|s| s.chars().next()).collect()
        };

        let mut honorifics: Vec<(String, f64)> = Vec::new();
        for (list, w) in [
            (&raw.honorific_suffixes_female, HONORIFIC_FEMALE),
            (&raw.honorific_suffixes_neutral, 0.0),
            (&raw.honorific_suffixes_male, HONORIFIC_MALE),
        ] {
            for s in list {
                honorifics.push((s.clone(), w));
            }
        }
        sort_longest_first(&mut honorifics);

        let mut keywords: Vec<(String, f64)> =
            raw.keywords.into_iter().map(|(k, v)| (normalize_width(&k), v)).collect();
        sort_longest_first(&mut keywords);
        let mut latin_keywords: Vec<(String, f64)> =
            raw.latin_keywords.into_iter().map(|(k, v)| (k.to_lowercase(), v)).collect();
        sort_longest_first(&mut latin_keywords);
        let mut acronym_keywords: Vec<(String, f64)> = raw.acronym_keywords.into_iter().collect();
        sort_longest_first(&mut acronym_keywords);

        let lower_all = |list: Vec<String>| -> Vec<String> {
            list.into_iter().map(|s| normalize_width(&s).to_lowercase()).collect()
        };

        let mut category_synonyms: Vec<(String, Vec<String>)> = raw
            .category_synonyms
            .into_iter()
            .map(|(k, words)| {
                (
                    normalize_for_category(&k),
                    words.iter().map(|w| normalize_for_category(w)).filter(|w| !w.is_empty()).collect(),
                )
            })
            .collect();
        category_synonyms.sort_by(|a, b| a.0.cmp(&b.0));

        Ok(Self {
            kana,
            kana_collapsed,
            kana_affix,
            kanji,
            kanji_affix,
            latin,
            female_endings: first_chars(&raw.female_kanji_endings),
            male_endings: first_chars(&raw.male_kanji_endings),
            ending_stopwords: raw.kanji_ending_stopwords,
            honorifics,
            keywords,
            latin_keywords,
            acronym_keywords,
            business_phrases: lower_all(raw.business_phrases),
            business_words: lower_all(raw.business_words),
            business_name_phrases: lower_all(raw.business_name_phrases),
            business_neutral: sorted_strings_longest_first(lower_all(raw.business_neutral)),
            business_username_parts: lower_all(raw.business_username_parts),
            category_synonyms,
        })
    }

    /// 「女の子（女性個人アカウント）」かどうかを判定する。
    pub fn judge_female(&self, username: &str, display_name: &str, bio: &str) -> Judgement {
        let (hard_business, weak_business) = self.business_state(username, display_name, bio);
        if hard_business {
            return Judgement {
                verdict: Verdict::NoMatch,
                score: BUSINESS_SCORE,
            };
        }
        let names = (self.score_display(display_name) + self.score_username(username))
            .clamp(-NAME_CAP, NAME_CAP);
        let score = names + self.score_keywords(display_name, bio) + weak_business;
        let verdict = if score >= FEMALE_MIN_SCORE {
            Verdict::Match
        } else if score <= NOT_FEMALE_MAX_SCORE {
            Verdict::NoMatch
        } else {
            Verdict::Unknown
        };
        Judgement { verdict, score }
    }

    /// 「女の子」以外の自由入力分類は、分類名（とプリセットの関連語）が名前・ユーザー名・自己紹介に
    /// 含まれるかで判定する。
    pub fn judge_category(&self, category: &str, username: &str, display_name: &str, bio: &str) -> Judgement {
        let words = self.category_keywords(category);
        if words.is_empty() {
            return Judgement {
                verdict: Verdict::Unknown,
                score: 0.0,
            };
        }
        let text = normalize_for_category(&format!("{display_name}\n{username}\n{bio}"));
        let matched = words.iter().any(|w| {
            if w.is_ascii() {
                contains_word_start(&text, w)
            } else {
                text.contains(w.as_str())
            }
        });
        Judgement {
            verdict: if matched { Verdict::Match } else { Verdict::NoMatch },
            score: if matched { 1.0 } else { 0.0 },
        }
    }

    fn category_keywords(&self, category: &str) -> Vec<String> {
        let norm = normalize_for_category(category.trim());
        let mut out: Vec<String> = Vec::new();
        let mut push = |w: &str| {
            let w = w.trim();
            if !w.is_empty() && !out.iter().any(|x| x == w) {
                out.push(w.to_string());
            }
        };
        for part in norm.split(|c: char| {
            c.is_whitespace() || matches!(c, '・' | '、' | ',' | '/' | '|' | '。')
        }) {
            push(part);
        }
        for (key, words) in &self.category_synonyms {
            if *key == norm {
                for w in words {
                    push(w);
                }
            }
        }
        out
    }

    fn business_state(&self, username: &str, display_name: &str, bio: &str) -> (bool, f64) {
        let strip_neutral = |s: String| -> String {
            let mut t = s;
            for n in &self.business_neutral {
                if t.contains(n.as_str()) {
                    t = t.replace(n.as_str(), " ");
                }
            }
            t
        };
        let text = strip_neutral(format!("{}\n{}", normalize_width(display_name), normalize_width(bio)).to_lowercase());
        let mut hard = self.business_phrases.iter().any(|p| text.contains(p.as_str()))
            || self.business_words.iter().any(|w| contains_word(&text, w));
        let ulower = username.to_lowercase();
        hard = hard || self.business_username_parts.iter().any(|p| ulower.contains(p.as_str()));

        let display = strip_neutral(normalize_width(display_name).to_lowercase());
        hard = hard || ends_with_shop_char(&display);

        let weak = self.business_name_phrases.iter().any(|p| {
            if p.is_ascii() {
                contains_word(&display, p)
            } else {
                display.contains(p.as_str())
            }
        });
        (hard, if weak { BUSINESS_NAME_PENALTY } else { 0.0 })
    }

    fn score_display(&self, display_name: &str) -> f64 {
        let norm = normalize_width(display_name);
        let mut sum = 0.0;
        for tok in tokenize(&norm).into_iter().take(MAX_DISPLAY_TOKENS) {
            sum += match tok.kind {
                TokenKind::Kana => self.score_kana_token(&tok.text, Source::Display, false),
                TokenKind::Kanji => self.score_kanji_token(&tok.text),
                TokenKind::Latin => self.score_latin_token(&tok.text, Source::Display),
            };
        }
        sum.clamp(-NAME_CAP, NAME_CAP)
    }

    fn score_username(&self, username: &str) -> f64 {
        let lower = normalize_width(username).to_lowercase();
        let mut sum = 0.0;
        for tok in lower
            .split(|c: char| !c.is_ascii_lowercase())
            .filter(|t| !t.is_empty())
            .take(MAX_USERNAME_TOKENS)
        {
            sum += self.score_latin_token(tok, Source::Username);
        }
        sum.clamp(-USERNAME_CAP, USERNAME_CAP)
    }

    fn score_latin_token(&self, token: &str, source: Source) -> f64 {
        let t = collapse_repeats(token);
        if char_len(&t) < 3 {
            return 0.0;
        }
        if let Some(g) = self.latin.get(&t) {
            return g.sign() * source.exact();
        }
        match romaji_to_kana(&t) {
            Some(kana) => self.score_kana_token(&kana, source, true),
            None => 0.0,
        }
    }

    fn score_kana_token(&self, token: &str, source: Source, romaji: bool) -> f64 {
        if let Some(g) = self.lookup_kana_exact(token, romaji) {
            return g.sign() * source.exact();
        }
        let (base, honor) = self.strip_honorific(token);
        if base.is_empty() {
            return honor;
        }
        if base != token {
            if let Some(g) = self.lookup_kana_exact(&base, romaji) {
                return honor + g.sign() * source.exact();
            }
        }
        if char_len(&base) >= 4 {
            if let Some(g) = self.lookup_kana_affix(&base) {
                return honor + g.sign() * source.affix();
            }
        }
        honor
    }

    fn lookup_kana_exact(&self, token: &str, romaji: bool) -> Option<Gender> {
        if let Some(g) = self.kana.get(token) {
            return Some(*g);
        }
        if romaji {
            return self.kana_collapsed.get(&collapse_long_vowels(token)).copied();
        }
        None
    }

    fn lookup_kana_affix(&self, token: &str) -> Option<Gender> {
        let n = char_len(token);
        let mut found_len = 0usize;
        let mut found: Option<Gender> = None;
        for (name, len, g) in &self.kana_affix {
            if found.is_some() && *len < found_len {
                break;
            }
            if *len + 2 > n {
                continue;
            }
            if token.ends_with(name.as_str()) || token.starts_with(name.as_str()) {
                found = Some(match found {
                    Some(prev) if prev != *g => Gender::Unisex,
                    _ => *g,
                });
                found_len = *len;
            }
        }
        found
    }

    fn strip_honorific(&self, token: &str) -> (String, f64) {
        for (suffix, w) in &self.honorifics {
            if token.ends_with(suffix.as_str()) {
                let base = &token[..token.len() - suffix.len()];
                return (base.to_string(), *w);
            }
        }
        (token.to_string(), 0.0)
    }

    fn score_kanji_token(&self, token: &str) -> f64 {
        let mut chars: Vec<char> = token.chars().collect();
        let mut honor = 0.0;
        if chars.len() > 1 {
            match chars[chars.len() - 1] {
                '君' => {
                    honor = HONORIFIC_MALE;
                    chars.pop();
                }
                '様' => {
                    chars.pop();
                }
                _ => {}
            }
        }
        let t: String = chars.iter().collect();
        let n = chars.len();
        if let Some(g) = self.kanji.get(&t) {
            return honor + g.sign() * DISPLAY_EXACT;
        }
        if (3..=6).contains(&n) {
            let mut found_len = 0usize;
            let mut found: Option<Gender> = None;
            for (name, len, g) in &self.kanji_affix {
                if found.is_some() && *len < found_len {
                    break;
                }
                if *len >= n || n - *len > 3 {
                    continue;
                }
                if t.ends_with(name.as_str()) {
                    found = Some(match found {
                        Some(prev) if prev != *g => Gender::Unisex,
                        _ => *g,
                    });
                    found_len = *len;
                }
            }
            if let Some(g) = found {
                return honor + g.sign() * DISPLAY_EXACT;
            }
        }
        if (2..=5).contains(&n) && !self.ending_stopwords.iter().any(|w| t.ends_with(w.as_str())) {
            let last = chars[n - 1];
            if self.female_endings.contains(&last) {
                return honor + KANJI_ENDING;
            }
            if self.male_endings.contains(&last) {
                return honor - KANJI_ENDING;
            }
        }
        honor
    }

    fn score_keywords(&self, display_name: &str, bio: &str) -> f64 {
        let mut text = format!("{}\n{}", normalize_width(display_name), normalize_width(bio));
        let mut sum = 0.0;
        for (phrase, w) in &self.keywords {
            if text.contains(phrase.as_str()) {
                sum += w;
                text = text.replace(phrase.as_str(), " ");
            }
        }
        let lower = text.to_lowercase();
        for (word, w) in &self.latin_keywords {
            if contains_word(&lower, word) {
                sum += w;
            }
        }
        for (word, w) in &self.acronym_keywords {
            if contains_acronym(&text, word) {
                sum += w;
            }
        }
        sum.clamp(-KEYWORD_CAP, KEYWORD_CAP)
    }
}

// ───────────────────────── 文字列ユーティリティ ─────────────────────────

const HALF_KANA: &str = "。「」、・ヲァィゥェォャュョッーアイウエオカキクケコサシスセソタチツテトナニヌネノハヒフヘホマミムメモヤユヨラリルレロワン";
const VOICEABLE: &str = "カキクケコサシスセソタチツテトハヒフヘホ";
const SEMI_VOICEABLE: &str = "ハヒフヘホ";

/// 全角英数記号→半角、全角スペース→半角、半角カタカナ→全角カタカナ（濁点・半濁点を合成）。
pub fn normalize_width(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        let cp = c as u32;
        if (0xFF01..=0xFF5E).contains(&cp) {
            out.push(char::from_u32(cp - 0xFEE0).unwrap_or(c));
        } else if c == '\u{3000}' {
            out.push(' ');
        } else if (0xFF61..=0xFF9D).contains(&cp) {
            out.push(HALF_KANA.chars().nth((cp - 0xFF61) as usize).unwrap_or(c));
        } else if c == '\u{FF9E}' || c == '\u{FF9F}' {
            let semi = c == '\u{FF9F}';
            match out.pop() {
                Some(prev) => out.push(combine_sound_mark(prev, semi)),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn combine_sound_mark(prev: char, semi: bool) -> char {
    if semi {
        if SEMI_VOICEABLE.contains(prev) {
            return char::from_u32(prev as u32 + 2).unwrap_or(prev);
        }
        return prev;
    }
    if VOICEABLE.contains(prev) {
        return char::from_u32(prev as u32 + 1).unwrap_or(prev);
    }
    if prev == 'ウ' {
        return 'ヴ';
    }
    prev
}

fn kata_to_hira(c: char) -> char {
    let cp = c as u32;
    if (0x30A1..=0x30F6).contains(&cp) {
        char::from_u32(cp - 0x60).unwrap_or(c)
    } else {
        c
    }
}

fn normalize_for_category(s: &str) -> String {
    normalize_width(s).chars().map(kata_to_hira).collect::<String>().to_lowercase()
}

fn vowel_of(c: char) -> Option<char> {
    const A: &str = "あかがさざただなはばぱまやらわぁゃゎ";
    const I: &str = "いきぎしじちぢにひびぴみりぃ";
    const U: &str = "うくぐすずつづぬふぶぷむゆるぅゅゔ";
    const E: &str = "えけげせぜてでねへべぺめれぇ";
    const O: &str = "おこごそぞとどのほぼぽもよろをぉょ";
    if A.contains(c) {
        Some('a')
    } else if I.contains(c) {
        Some('i')
    } else if U.contains(c) {
        Some('u')
    } else if E.contains(c) {
        Some('e')
    } else if O.contains(c) {
        Some('o')
    } else {
        None
    }
}

/// かなの長音記号「ー」を直前の母音に合わせて置き換える（ゆーか→ゆうか、けーこ→けいこ）。
fn expand_long_vowel_marks(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    let mut prev: Option<char> = None;
    for c in token.chars() {
        if c == 'ー' {
            let rep = match prev.and_then(vowel_of) {
                Some('a') => Some('あ'),
                Some('i') | Some('e') => Some('い'),
                Some('u') | Some('o') => Some('う'),
                _ => None,
            };
            if let Some(r) = rep {
                out.push(r);
            }
            continue;
        }
        out.push(c);
        prev = Some(c);
    }
    out
}

/// ローマ字表記で省かれがちな長音（おう・うう・おお）を縮めた形。辞書照合の補助にだけ使う。
fn collapse_long_vowels(kana: &str) -> String {
    let mut out = String::with_capacity(kana.len());
    let mut prev_vowel: Option<char> = None;
    for c in kana.chars() {
        if c == 'う' && matches!(prev_vowel, Some('o') | Some('u')) {
            continue;
        }
        if c == 'お' && prev_vowel == Some('o') {
            continue;
        }
        out.push(c);
        prev_vowel = vowel_of(c);
    }
    out
}

/// 同じ文字が3つ以上続く部分を1文字にする（yuiii→yui）。
fn collapse_repeats(s: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let mut j = i;
        while j < chars.len() && chars[j] == c {
            j += 1;
        }
        let run = j - i;
        if run >= 3 {
            out.push(c);
        } else {
            for _ in 0..run {
                out.push(c);
            }
        }
        i = j;
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TokenKind {
    Latin,
    Kana,
    Kanji,
}

#[derive(Debug, Clone)]
struct Token {
    kind: TokenKind,
    text: String,
}

fn classify_char(c: char) -> Option<(TokenKind, char)> {
    let cp = c as u32;
    if c.is_ascii_uppercase() {
        return Some((TokenKind::Latin, c.to_ascii_lowercase()));
    }
    if c.is_ascii_lowercase() {
        return Some((TokenKind::Latin, c));
    }
    if (0x3041..=0x3096).contains(&cp) || c == 'ー' {
        return Some((TokenKind::Kana, c));
    }
    if (0x30A1..=0x30F6).contains(&cp) {
        return Some((TokenKind::Kana, kata_to_hira(c)));
    }
    if c == '々' || (0x3400..=0x4DBF).contains(&cp) || (0x4E00..=0x9FFF).contains(&cp) || (0xF900..=0xFAFF).contains(&cp)
    {
        return Some((TokenKind::Kanji, c));
    }
    None
}

/// 文字種（英字・かな・漢字）が続く範囲ごとに区切る。記号・数字・絵文字・空白は区切りになる。
fn tokenize(s: &str) -> Vec<Token> {
    let mut tokens: Vec<Token> = Vec::new();
    let mut cur: Option<Token> = None;
    for c in s.chars() {
        match classify_char(c) {
            Some((kind, ch)) => match cur.as_mut() {
                Some(t) if t.kind == kind => t.text.push(ch),
                _ => {
                    if let Some(t) = cur.take() {
                        tokens.push(t);
                    }
                    cur = Some(Token {
                        kind,
                        text: ch.to_string(),
                    });
                }
            },
            None => {
                if let Some(t) = cur.take() {
                    tokens.push(t);
                }
            }
        }
    }
    if let Some(t) = cur.take() {
        tokens.push(t);
    }
    for t in tokens.iter_mut() {
        if t.kind == TokenKind::Kana {
            t.text = expand_long_vowel_marks(&t.text);
        }
    }
    tokens.retain(|t| !t.text.is_empty());
    tokens
}

fn is_vowel(c: char) -> bool {
    matches!(c, 'a' | 'i' | 'u' | 'e' | 'o')
}

fn romaji_syllable(key: &str) -> Option<&'static str> {
    Some(match key {
        "kya" => "きゃ", "kyu" => "きゅ", "kyo" => "きょ",
        "gya" => "ぎゃ", "gyu" => "ぎゅ", "gyo" => "ぎょ",
        "sha" => "しゃ", "shi" => "し", "shu" => "しゅ", "she" => "しぇ", "sho" => "しょ",
        "sya" => "しゃ", "syu" => "しゅ", "syo" => "しょ",
        "zya" => "じゃ", "zyu" => "じゅ", "zyo" => "じょ",
        "jya" => "じゃ", "jyu" => "じゅ", "jyo" => "じょ",
        "cha" => "ちゃ", "chi" => "ち", "chu" => "ちゅ", "che" => "ちぇ", "cho" => "ちょ",
        "tya" => "ちゃ", "tyu" => "ちゅ", "tyo" => "ちょ",
        "cya" => "ちゃ", "cyu" => "ちゅ", "cyo" => "ちょ",
        "tsu" => "つ",
        "nya" => "にゃ", "nyu" => "にゅ", "nyo" => "にょ",
        "hya" => "ひゃ", "hyu" => "ひゅ", "hyo" => "ひょ",
        "bya" => "びゃ", "byu" => "びゅ", "byo" => "びょ",
        "pya" => "ぴゃ", "pyu" => "ぴゅ", "pyo" => "ぴょ",
        "mya" => "みゃ", "myu" => "みゅ", "myo" => "みょ",
        "rya" => "りゃ", "ryu" => "りゅ", "ryo" => "りょ",
        "ka" => "か", "ki" => "き", "ku" => "く", "ke" => "け", "ko" => "こ",
        "ga" => "が", "gi" => "ぎ", "gu" => "ぐ", "ge" => "げ", "go" => "ご",
        "sa" => "さ", "si" => "し", "su" => "す", "se" => "せ", "so" => "そ",
        "za" => "ざ", "zi" => "じ", "zu" => "ず", "ze" => "ぜ", "zo" => "ぞ",
        "ja" => "じゃ", "ji" => "じ", "ju" => "じゅ", "je" => "じぇ", "jo" => "じょ",
        "ta" => "た", "ti" => "ち", "tu" => "つ", "te" => "て", "to" => "と",
        "da" => "だ", "di" => "ぢ", "du" => "づ", "de" => "で", "do" => "ど",
        "na" => "な", "ni" => "に", "nu" => "ぬ", "ne" => "ね", "no" => "の",
        "ha" => "は", "hi" => "ひ", "hu" => "ふ", "he" => "へ", "ho" => "ほ",
        "fa" => "ふぁ", "fi" => "ふぃ", "fu" => "ふ", "fe" => "ふぇ", "fo" => "ふぉ",
        "ba" => "ば", "bi" => "び", "bu" => "ぶ", "be" => "べ", "bo" => "ぼ",
        "pa" => "ぱ", "pi" => "ぴ", "pu" => "ぷ", "pe" => "ぺ", "po" => "ぽ",
        "ma" => "ま", "mi" => "み", "mu" => "む", "me" => "め", "mo" => "も",
        "ya" => "や", "yu" => "ゆ", "yo" => "よ",
        "ra" => "ら", "ri" => "り", "ru" => "る", "re" => "れ", "ro" => "ろ",
        "wa" => "わ", "wo" => "を",
        _ => return None,
    })
}

fn vowel_kana(c: char) -> &'static str {
    match c {
        'a' => "あ",
        'i' => "い",
        'u' => "う",
        'e' => "え",
        _ => "お",
    }
}

/// ローマ字（ヘボン式・訓令式の混在可）をひらがなに変換する。変換できない文字があれば None。
pub fn romaji_to_kana(input: &str) -> Option<String> {
    let lowered: Vec<char> = collapse_repeats(&input.to_lowercase())
        .chars()
        .map(|c| if c == 'l' { 'r' } else { c })
        .collect();
    // oh＋子音/末尾 → ou（ohno→ouno）、m＋b/p → n（jumpei→junpei）
    let mut s: Vec<char> = Vec::with_capacity(lowered.len() + 2);
    for (i, &c) in lowered.iter().enumerate() {
        let next = lowered.get(i + 1).copied();
        if c == 'h' && i > 0 && lowered[i - 1] == 'o' && next.map_or(true, |n| !is_vowel(n) && n != 'y') {
            s.push('u');
            continue;
        }
        if c == 'm' && matches!(next, Some('b') | Some('p')) {
            s.push('n');
            continue;
        }
        s.push(c);
    }
    if s.is_empty() || !s.iter().all(|c| c.is_ascii_lowercase()) {
        return None;
    }
    let mut out = String::new();
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if is_vowel(c) {
            out.push_str(vowel_kana(c));
            i += 1;
            continue;
        }
        if c == 'n' {
            match s.get(i + 1).copied() {
                None => {
                    out.push('ん');
                    i += 1;
                    continue;
                }
                Some('n') => {
                    let after = s.get(i + 2).copied();
                    out.push('ん');
                    i += if after.map_or(true, |a| !is_vowel(a) && a != 'y') { 2 } else { 1 };
                    continue;
                }
                Some(nx) if !is_vowel(nx) && nx != 'y' => {
                    out.push('ん');
                    i += 1;
                    continue;
                }
                _ => {}
            }
        }
        if let Some(&nx) = s.get(i + 1) {
            if nx == c && !is_vowel(c) {
                out.push('っ');
                i += 1;
                continue;
            }
        }
        if c == 't' && s.get(i + 1) == Some(&'c') && s.get(i + 2) == Some(&'h') {
            out.push('っ');
            i += 1;
            continue;
        }
        let mut matched = false;
        for len in [3usize, 2] {
            if i + len <= s.len() {
                let key: String = s[i..i + len].iter().collect();
                if let Some(k) = romaji_syllable(&key) {
                    out.push_str(k);
                    i += len;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            return None;
        }
    }
    Some(out)
}

/// 英数字の単語境界で `word` を含むか（前後が英数字でない）。`hay` は小文字化済みであること。
fn contains_word(hay: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = hay[start..].find(word) {
        let abs = start + pos;
        let before_ok = hay[..abs].chars().next_back().map_or(true, |c| !c.is_ascii_alphanumeric());
        let after_ok = hay[abs + word.len()..].chars().next().map_or(true, |c| !c.is_ascii_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = abs + word.len();
    }
    false
}

/// 単語の先頭が境界になっている位置で `word` を含むか（catlover は cat に一致、bobcat は一致しない）。
fn contains_word_start(hay: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let mut start = 0;
    while let Some(pos) = hay[start..].find(word) {
        let abs = start + pos;
        if hay[..abs].chars().next_back().map_or(true, |c| !c.is_ascii_alphanumeric()) {
            return true;
        }
        start = abs + word.len();
    }
    false
}

/// 大文字の略語（OL / JK など）を、前後が英字でない位置で含むか。
fn contains_acronym(hay: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = hay[start..].find(word) {
        let abs = start + pos;
        let before_ok = hay[..abs].chars().next_back().map_or(true, |c| !c.is_ascii_alphabetic());
        let after_ok = hay[abs + word.len()..].chars().next().map_or(true, |c| !c.is_ascii_alphabetic());
        if before_ok && after_ok {
            return true;
        }
        start = abs + word.len();
    }
    false
}

/// 表示名の最後の文字（記号を除く）が「店」「屋」ならお店とみなす（「部屋」は除く）。
fn ends_with_shop_char(display_lower: &str) -> bool {
    let letters: Vec<char> = display_lower.chars().filter(|c| classify_char(*c).is_some()).collect();
    match letters.last() {
        Some('店') => true,
        Some('屋') => !(letters.len() >= 2 && letters[letters.len() - 2] == '部'),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Deserialize)]
    struct Case {
        note: String,
        #[serde(default)]
        category: Option<String>,
        u: String,
        n: String,
        bio: String,
        expect: String,
    }

    const CASES_JSON: &str = include_str!("../../mobile/test/fixtures/local_judge_cases.json");

    #[test]
    fn shared_fixture_cases_match_expectations() {
        let judge = LocalJudge::shared();
        let cases: Vec<Case> = serde_json::from_str(CASES_JSON).unwrap();
        let mut failures = Vec::new();
        for c in &cases {
            let j = match c.category.as_deref() {
                Some(cat) => judge.judge_category(cat, &c.u, &c.n, &c.bio),
                None => judge.judge_female(&c.u, &c.n, &c.bio),
            };
            let got = match j.verdict {
                Verdict::Match => "match",
                Verdict::NoMatch => "nomatch",
                Verdict::Unknown => "unknown",
            };
            if got != c.expect {
                failures.push(format!(
                    "{}: @{} / {} / {} → {} (score {}) expected {}",
                    c.note, c.u, c.n, c.bio, got, j.score, c.expect
                ));
            }
        }
        assert!(failures.is_empty(), "不一致:\n{}", failures.join("\n"));
    }

    #[test]
    fn romaji_conversion_handles_common_spellings() {
        assert_eq!(romaji_to_kana("misaki").as_deref(), Some("みさき"));
        assert_eq!(romaji_to_kana("shinnosuke").as_deref(), Some("しんのすけ"));
        assert_eq!(romaji_to_kana("anna").as_deref(), Some("あんな"));
        assert_eq!(romaji_to_kana("kenn").as_deref(), Some("けん"));
        assert_eq!(romaji_to_kana("jumpei").as_deref(), Some("じゅんぺい"));
        assert_eq!(romaji_to_kana("ohno").as_deref(), Some("おうの"));
        assert_eq!(romaji_to_kana("matcha").as_deref(), Some("まっちゃ"));
        assert_eq!(romaji_to_kana("kotto").as_deref(), Some("こっと"));
        assert_eq!(romaji_to_kana("lena").as_deref(), Some("れな"));
        assert_eq!(romaji_to_kana("xyz"), None);
        assert_eq!(romaji_to_kana("girl"), None);
    }

    #[test]
    fn width_and_kana_normalization() {
        assert_eq!(normalize_width("ＭＩＳＡＫＩ　ﾐｻｷ"), "MISAKI ミサキ");
        assert_eq!(normalize_width("ｶﾞｷﾞﾊﾟ"), "ガギパ");
        assert_eq!(expand_long_vowel_marks("ゆーか"), "ゆうか");
        assert_eq!(expand_long_vowel_marks("けーこ"), "けいこ");
        assert_eq!(collapse_long_vowels("きょうこ"), "きょこ");
        assert_eq!(collapse_long_vowels("とおる"), "とる");
        assert_eq!(collapse_repeats("yuiii"), "yui");
    }

    #[test]
    fn tokenizer_splits_by_script() {
        let toks = tokenize("佐藤みさき🎀Misaki");
        let texts: Vec<&str> = toks.iter().map(|t| t.text.as_str()).collect();
        assert_eq!(texts, vec!["佐藤", "みさき", "misaki"]);
    }

    #[test]
    fn word_boundaries() {
        assert!(contains_word("hello she/her!", "she/her"));
        assert!(!contains_word("mamalife", "mama"));
        assert!(contains_word_start("catlover", "cat"));
        assert!(!contains_word_start("bobcat", "cat"));
        assert!(contains_acronym("あや@OL", "OL"));
        assert!(!contains_acronym("COOL", "OL"));
    }
}
