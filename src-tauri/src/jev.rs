//! 分類フィルタ（フォロー中・フォロワー一覧の自動絞り込み）の設定と判定窓口。
//!
//! 歴史的経緯で「Jev」という名前が残っているが、v1.8.16 からは外部 API（TypeSafe の Jev）を使わず、
//! `crate::local_judge` による端末内判定だけで動作する（通信・費用なし）。

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::local_judge::{LocalJudge, Verdict};

pub const DEFAULT_JEV_CATEGORY: &str = "女の子";
const MAX_RECENT_CATEGORIES: usize = 10;
/// 設定ファイルの形式。2 = 端末内判定（v1.8.16〜）。
const SETTINGS_SCHEMA_VERSION: u32 = 2;
/// 外部 API 時代の判定キャッシュ。端末内判定では不要なので起動時に削除する。
const LEGACY_CACHE_FILE: &str = "jev_category_cache_v1.json";

static NONCE_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn normalize_category(raw: &str) -> String {
    let trimmed = raw
        .replace(['\r', '\n', '\t'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if trimmed.is_empty() {
        return DEFAULT_JEV_CATEGORY.to_string();
    }
    trimmed.chars().take(60).collect()
}

/// ユーザーが入力した分類が「女の子・女性個人アカウント」系かどうか。
/// 該当する場合は名前辞書による女性判定を使い、それ以外はキーワード一致で判定する。
pub fn is_female_preset_category(category: &str) -> bool {
    let norm = normalize_category(category).to_lowercase();
    matches!(
        norm.as_str(),
        "女の子"
            | "おんなのこ"
            | "女性"
            | "女子"
            | "女性のみ"
            | "女の子のみ"
            | "女性個人"
            | "女性アカウント"
            | "女性個人アカウント"
            | "female"
            | "girl"
            | "girls"
            | "woman"
            | "women"
    )
}

/// 一覧の行から集めた判定対象。古い画面スクリプトが送るアイコン情報（img / b64 / fmt）は無視する。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JevAccountCandidate {
    #[serde(alias = "u")]
    pub username: String,
    #[serde(default, alias = "n")]
    pub display_name: String,
    #[serde(default)]
    pub bio: String,
    #[serde(default, alias = "p")]
    pub platform: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JevSettingsDisk {
    #[serde(default)]
    pub v: u32,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_category")]
    pub category: String,
    #[serde(default)]
    pub recent_categories: Vec<String>,
    /// 「女の子」判定で、名前などから判定できないアカウントも表示するか。
    #[serde(default)]
    pub show_unknown: bool,
    /// 外部 API 時代の API キー。移行判定にだけ読み、保存はしない。
    #[serde(default, skip_serializing)]
    pub api_key: String,
}

fn default_category() -> String {
    DEFAULT_JEV_CATEGORY.to_string()
}

impl Default for JevSettingsDisk {
    fn default() -> Self {
        Self {
            v: SETTINGS_SCHEMA_VERSION,
            enabled: false,
            category: DEFAULT_JEV_CATEGORY.to_string(),
            recent_categories: vec![DEFAULT_JEV_CATEGORY.to_string()],
            show_unknown: false,
            api_key: String::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateJevSettingsPatch {
    pub enabled: Option<bool>,
    pub category: Option<String>,
    pub show_unknown: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JevStateSnapshot {
    pub enabled: bool,
    pub is_active: bool,
    pub category: String,
    pub is_female_mode: bool,
    pub recent_categories: Vec<String>,
    pub show_unknown: bool,
    /// 今回の起動中に判定したアカウント数。
    pub session_judged_accounts: u64,
    pub live_in_list: bool,
    pub live_matched: u32,
    pub live_hidden: u32,
    pub live_auto_fetching: bool,
}

#[derive(Debug, Clone, Default)]
pub struct JevLiveTabState {
    pub active: bool,
    pub matched: u32,
    pub hidden: u32,
    pub auto_fetching: bool,
}

struct JevInner {
    settings_path: PathBuf,
    settings: JevSettingsDisk,
    session_judged_accounts: u64,
    live_by_tab: HashMap<String, JevLiveTabState>,
}

#[derive(Clone)]
pub struct JevService {
    inner: Arc<Mutex<JevInner>>,
}

impl JevService {
    pub fn new(config_dir: PathBuf) -> Self {
        let settings_path = config_dir.join("jev_settings.json");
        let settings = load_settings(&settings_path);
        if !settings_path.exists() || needs_resave(&settings_path) {
            save_settings(&settings_path, &settings);
        }
        let _ = fs::remove_file(config_dir.join(LEGACY_CACHE_FILE));
        Self {
            inner: Arc::new(Mutex::new(JevInner {
                settings_path,
                settings,
                session_judged_accounts: 0,
                live_by_tab: HashMap::new(),
            })),
        }
    }

    fn is_active(settings: &JevSettingsDisk) -> bool {
        settings.enabled && !settings.category.trim().is_empty()
    }

    pub fn snapshot(&self, active_tab_id: Option<&str>) -> JevStateSnapshot {
        let g = self.inner.lock().unwrap();
        let live = active_tab_id
            .and_then(|tid| g.live_by_tab.get(tid))
            .cloned()
            .unwrap_or_default();
        JevStateSnapshot {
            enabled: g.settings.enabled,
            is_active: Self::is_active(&g.settings),
            category: g.settings.category.clone(),
            is_female_mode: is_female_preset_category(&g.settings.category),
            recent_categories: g.settings.recent_categories.clone(),
            show_unknown: g.settings.show_unknown,
            session_judged_accounts: g.session_judged_accounts,
            live_in_list: live.active,
            live_matched: live.matched,
            live_hidden: live.hidden,
            live_auto_fetching: live.auto_fetching,
        }
    }

    pub fn js_config_payload(&self, reset_judged: bool) -> Value {
        let g = self.inner.lock().unwrap();
        json!({
            "enabled": Self::is_active(&g.settings),
            "category": g.settings.category,
            "resetJudged": reset_judged,
        })
    }

    /// 設定を更新し、判定結果が変わりうる変更（分類・判定できない人の扱い）があったかを返す。
    pub fn update_settings(&self, patch: UpdateJevSettingsPatch) -> bool {
        let mut g = self.inner.lock().unwrap();
        let prev_category = g.settings.category.to_lowercase();
        let prev_show_unknown = g.settings.show_unknown;

        if let Some(cat_raw) = patch.category {
            let norm = normalize_category(&cat_raw);
            g.settings.category = norm.clone();
            push_recent_category(&mut g.settings.recent_categories, &norm);
        }
        if let Some(enabled) = patch.enabled {
            g.settings.enabled = enabled;
        }
        if let Some(show_unknown) = patch.show_unknown {
            g.settings.show_unknown = show_unknown;
        }
        save_settings(&g.settings_path, &g.settings);

        prev_category != g.settings.category.to_lowercase() || prev_show_unknown != g.settings.show_unknown
    }

    pub fn update_live_tab_state(&self, tab_id: &str, state: JevLiveTabState) {
        let mut g = self.inner.lock().unwrap();
        if state.active {
            g.live_by_tab.insert(tab_id.to_string(), state);
        } else {
            g.live_by_tab.remove(tab_id);
        }
    }

    pub fn remove_live_tab_state(&self, tab_id: &str) {
        let mut g = self.inner.lock().unwrap();
        g.live_by_tab.remove(tab_id);
    }

    /// 候補アカウント群が現在の分類に一致するかを端末内で判定し、`username -> 表示するか` を返す。
    pub fn judge_accounts(&self, candidates: Vec<JevAccountCandidate>) -> HashMap<String, bool> {
        let (active, category, show_unknown) = {
            let g = self.inner.lock().unwrap();
            (
                Self::is_active(&g.settings),
                g.settings.category.clone(),
                g.settings.show_unknown,
            )
        };
        if !active || candidates.is_empty() {
            return HashMap::new();
        }
        let judge = LocalJudge::shared();
        let female_mode = is_female_preset_category(&category);
        let mut result = HashMap::new();
        for c in &candidates {
            let user = c.username.trim();
            if user.is_empty() {
                continue;
            }
            let j = if female_mode {
                judge.judge_female(user, &c.display_name, &c.bio)
            } else {
                judge.judge_category(&category, user, &c.display_name, &c.bio)
            };
            let show = match j.verdict {
                Verdict::Match => true,
                Verdict::NoMatch => false,
                Verdict::Unknown => show_unknown,
            };
            result.insert(c.username.clone(), show);
        }
        let mut g = self.inner.lock().unwrap();
        g.session_judged_accounts = g.session_judged_accounts.saturating_add(result.len() as u64);
        result
    }
}

fn push_recent_category(list: &mut Vec<String>, category: &str) {
    let norm = normalize_category(category);
    list.retain(|x| x.to_lowercase() != norm.to_lowercase());
    list.insert(0, norm);
    if list.len() > MAX_RECENT_CATEGORIES {
        list.truncate(MAX_RECENT_CATEGORIES);
    }
}

fn write_file_atomic(path: &PathBuf, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp_name = format!(
        ".{}.{}.{}.tmp",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("jev.json"),
        std::process::id(),
        NONCE_COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    let temp_path = path.with_file_name(temp_name);
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::File::create(&temp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&temp_path);
        return Err(e);
    }
    #[cfg(windows)]
    {
        use windows::Win32::Storage::FileSystem::{
            MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        };
        use windows_core::HSTRING;
        let src = HSTRING::from(temp_path.as_os_str());
        let dst = HSTRING::from(path.as_os_str());
        if unsafe { MoveFileExW(&src, &dst, MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) }
            .is_err()
        {
            let _ = fs::remove_file(&temp_path);
            return Err(std::io::Error::last_os_error());
        }
        return Ok(());
    }
    #[cfg(not(windows))]
    {
        if let Err(e) = fs::rename(&temp_path, path) {
            let _ = fs::remove_file(&temp_path);
            return Err(e);
        }
        Ok(())
    }
}

/// 旧形式（外部 API 時代）の設定を移行する。
/// 旧版は API キーがないとフィルタが動かなかったため、キー未設定で ON になっていた場合は
/// 更新直後に突然絞り込みが始まらないよう OFF にしておく。
fn migrate_settings(mut disk: JevSettingsDisk) -> JevSettingsDisk {
    if disk.v < SETTINGS_SCHEMA_VERSION {
        if disk.api_key.trim().is_empty() {
            disk.enabled = false;
        }
        disk.v = SETTINGS_SCHEMA_VERSION;
    }
    disk.api_key.clear();
    disk
}

fn parse_settings(raw: &str) -> JevSettingsDisk {
    let disk: JevSettingsDisk = serde_json::from_str(raw).unwrap_or_default();
    let mut disk = migrate_settings(disk);
    disk.category = normalize_category(&disk.category);
    if disk.recent_categories.is_empty() {
        disk.recent_categories.push(disk.category.clone());
    }
    disk
}

fn load_settings(path: &PathBuf) -> JevSettingsDisk {
    match fs::read_to_string(path) {
        Ok(raw) => parse_settings(&raw),
        Err(_) => JevSettingsDisk::default(),
    }
}

/// 旧形式のファイル（API キーや費用の記録が残っているもの）なら書き直す。
fn needs_resave(path: &PathBuf) -> bool {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
        .map(|v| v.get("v").and_then(|x| x.as_u64()).unwrap_or(0) < SETTINGS_SCHEMA_VERSION as u64)
        .unwrap_or(false)
}

fn save_settings(path: &PathBuf, settings: &JevSettingsDisk) {
    if let Ok(json) = serde_json::to_string_pretty(settings) {
        let _ = write_file_atomic(path, json.as_bytes());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn category_normalization_and_female_preset_detection() {
        assert_eq!(normalize_category("  "), DEFAULT_JEV_CATEGORY);
        assert_eq!(normalize_category(" カフェ\n グルメ "), "カフェ グルメ");
        assert!(is_female_preset_category("女の子"));
        assert!(is_female_preset_category(" Girls "));
        assert!(!is_female_preset_category("カフェ・グルメ"));
    }

    #[test]
    fn legacy_settings_without_api_key_are_turned_off() {
        let legacy = r#"{"apiKey":"","enabled":true,"category":"女の子","threshold":0.6,"totalCostUsd":0.12}"#;
        let s = parse_settings(legacy);
        assert!(!s.enabled);
        assert_eq!(s.v, SETTINGS_SCHEMA_VERSION);
        assert_eq!(s.category, "女の子");
        let saved = serde_json::to_string(&s).unwrap();
        assert!(!saved.contains("apiKey"));
        assert!(!saved.contains("totalCostUsd"));
    }

    #[test]
    fn legacy_settings_with_api_key_keep_enabled_state() {
        let legacy = r#"{"apiKey":"sk-xxx","enabled":true,"category":"カフェ・グルメ"}"#;
        let s = parse_settings(legacy);
        assert!(s.enabled);
        assert_eq!(s.category, "カフェ・グルメ");
        assert!(s.api_key.is_empty());
    }

    #[test]
    fn current_settings_round_trip() {
        let s = parse_settings(r#"{"v":2,"enabled":true,"category":"女の子","showUnknown":true}"#);
        assert!(s.enabled);
        assert!(s.show_unknown);
    }

    fn service_with(enabled: bool, category: &str, show_unknown: bool) -> JevService {
        let dir = std::env::temp_dir().join(format!(
            "omni_jev_test_{}_{}",
            std::process::id(),
            NONCE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let svc = JevService::new(dir);
        svc.update_settings(UpdateJevSettingsPatch {
            enabled: Some(enabled),
            category: Some(category.to_string()),
            show_unknown: Some(show_unknown),
        });
        svc
    }

    fn cand(u: &str, n: &str) -> JevAccountCandidate {
        JevAccountCandidate {
            username: u.to_string(),
            display_name: n.to_string(),
            bio: String::new(),
            platform: "instagram".to_string(),
        }
    }

    #[test]
    fn judge_accounts_respects_show_unknown() {
        let list = vec![cand("misaki_0312", "みさき"), cand("taku_ya", "たくや"), cand("yuuki22", "ゆうき")];

        let strict = service_with(true, "女の子", false).judge_accounts(list.clone());
        assert_eq!(strict.get("misaki_0312"), Some(&true));
        assert_eq!(strict.get("taku_ya"), Some(&false));
        assert_eq!(strict.get("yuuki22"), Some(&false));

        let loose = service_with(true, "女の子", true).judge_accounts(list.clone());
        assert_eq!(loose.get("yuuki22"), Some(&true));
        assert_eq!(loose.get("taku_ya"), Some(&false));

        let off = service_with(false, "女の子", false).judge_accounts(list);
        assert!(off.is_empty());
    }

    #[test]
    fn update_settings_reports_judgement_relevant_changes() {
        let svc = service_with(true, "女の子", false);
        assert!(!svc.update_settings(UpdateJevSettingsPatch {
            enabled: Some(false),
            ..Default::default()
        }));
        assert!(svc.update_settings(UpdateJevSettingsPatch {
            show_unknown: Some(true),
            ..Default::default()
        }));
        assert!(svc.update_settings(UpdateJevSettingsPatch {
            category: Some("猫".to_string()),
            ..Default::default()
        }));
    }

    #[test]
    fn old_candidate_payload_with_avatar_fields_still_parses() {
        let v = serde_json::json!([{ "u": "misaki", "n": "みさき", "img": "https://x/y.jpg", "b64": "AAAA", "fmt": "jpg", "p": "instagram" }]);
        let list: Vec<JevAccountCandidate> = serde_json::from_value(v).unwrap();
        assert_eq!(list[0].username, "misaki");
        assert_eq!(list[0].display_name, "みさき");
    }
}
