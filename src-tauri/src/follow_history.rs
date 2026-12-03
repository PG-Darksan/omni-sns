use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

const HISTORY_VERSION: u32 = 1;
pub const MAX_TARGETS_PER_ACTOR: usize = 3000;
const MAX_ACTORS_PER_PLATFORM: usize = 64;
const MAX_PLATFORMS: usize = 64;

static SAVE_SEQ: AtomicU64 = AtomicU64::new(1);

fn default_status() -> String {
    "f".to_string()
}

pub fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn normalize_status(raw: Option<&str>) -> &'static str {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("r" | "req" | "requested" | "pending") => "r",
        _ => "f",
    }
}

pub fn normalize_timestamp_secs(raw: Option<u64>, fallback_secs: u64) -> u64 {
    match raw {
        Some(v) if v > 10_000_000_000 => v / 1000,
        Some(v) if v > 0 => v,
        _ => fallback_secs,
    }
}

/// 送信元 URL からフォロー履歴のプラットフォームキーを決定する。
/// 既知の単一ネットワーク SNS はサービス名、Mastodon/Misskey/カスタム等は `host:<hostname>` を使う。
pub fn detect_platform_key_from_url(raw_url: &str) -> Option<String> {
    let parsed = url::Url::parse(raw_url.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() || host == "localhost" || host == "127.0.0.1" {
        return None;
    }
    // 認証・メール・決済系ホストは除外
    let first_label = host.split('.').next().unwrap_or("");
    if matches!(
        first_label,
        "mail"
            | "accounts"
            | "login"
            | "auth"
            | "oauth"
            | "sso"
            | "id"
            | "signin"
            | "signup"
            | "checkout"
            | "pay"
    ) {
        return None;
    }
    let matches_domain = |domain: &str| -> bool {
        host == domain
            || (host.len() > domain.len()
                && host.ends_with(domain)
                && host.as_bytes()[host.len() - domain.len() - 1] == b'.')
    };
    if matches_domain("google.com")
        || matches_domain("googleapis.com")
        || matches_domain("gstatic.com")
        || host == "appleid.apple.com"
        || matches_domain("microsoftonline.com")
        || matches_domain("live.com")
        || matches_domain("recaptcha.net")
        || matches_domain("hcaptcha.com")
        || matches_domain("stripe.com")
        || matches_domain("paypal.com")
        || matches_domain("cloudflare.com")
    {
        return None;
    }

    if matches_domain("instagram.com") {
        return Some("instagram".to_string());
    }
    if matches_domain("threads.com") || matches_domain("threads.net") {
        return Some("threads".to_string());
    }
    if matches_domain("bsky.app") {
        return Some("bluesky".to_string());
    }
    if matches_domain("tiktok.com") {
        return Some("tiktok".to_string());
    }
    if matches_domain("facebook.com") || matches_domain("messenger.com") {
        return Some("facebook".to_string());
    }
    if matches_domain("mixi.social") {
        return Some("mixi2".to_string());
    }
    if matches_domain("mixi.jp") {
        return Some("mixi".to_string());
    }
    if matches_domain("reddit.com") {
        return Some("reddit".to_string());
    }
    if host.starts_with("pinterest.") || host.contains(".pinterest.") {
        return Some("pinterest".to_string());
    }
    if matches_domain("tumblr.com") {
        return Some("tumblr".to_string());
    }
    if matches_domain("weibo.com") || matches_domain("weibo.cn") {
        return Some("weibo".to_string());
    }
    if matches_domain("vk.com") {
        return Some("vk".to_string());
    }
    if matches_domain("pixiv.net") {
        return Some("pixiv".to_string());
    }
    if matches_domain("twitch.tv") {
        return Some("twitch".to_string());
    }
    if matches_domain("linkedin.com") {
        return Some("linkedin".to_string());
    }
    if matches_domain("behance.net") {
        return Some("behance".to_string());
    }
    if matches_domain("dribbble.com") {
        return Some("dribbble".to_string());
    }
    if matches_domain("deviantart.com") {
        return Some("deviantart".to_string());
    }
    if matches_domain("ameblo.jp") || matches_domain("ameba.jp") {
        return Some("ameba".to_string());
    }
    if matches_domain("x.com") || matches_domain("twitter.com") {
        return Some("x".to_string());
    }

    let safe_host: String = host
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-')
        .take(64)
        .collect();
    if safe_host.is_empty() {
        None
    } else {
        Some(format!("host:{safe_host}"))
    }
}

pub fn normalize_platform_key(raw: &str) -> Option<String> {
    let clean = raw.trim().to_ascii_lowercase();
    if clean.is_empty() || clean.len() > 80 {
        return None;
    }
    if clean
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':'))
    {
        Some(clean)
    } else {
        None
    }
}

pub fn normalize_target_handle(raw: &str) -> Option<String> {
    let clean = raw.trim().trim_start_matches('@').to_ascii_lowercase();
    if clean.is_empty() || clean.len() > 80 {
        return None;
    }
    if clean
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | ':' | '@'))
    {
        Some(clean)
    } else {
        None
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FollowHistoryEntry {
    pub ts: u64,
    #[serde(rename = "s", default = "default_status")]
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FollowHistoryData {
    pub version: u32,
    /// `platform_key -> actor_id (instance_id) -> target_handle -> FollowHistoryEntry`
    pub platforms: HashMap<String, HashMap<String, HashMap<String, FollowHistoryEntry>>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FollowHistoryTargetInput {
    pub handle: String,
    #[serde(default)]
    pub ts: Option<u64>,
    #[serde(default, alias = "s")]
    pub status: Option<String>,
    #[serde(default)]
    pub force: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FollowHistorySummary {
    pub total_unique_targets: usize,
    pub total_records: usize,
    pub current_account_targets: usize,
    pub platform_count: usize,
}

pub struct FollowHistoryStore {
    file_path: PathBuf,
    data: FollowHistoryData,
    dirty: bool,
}

impl FollowHistoryStore {
    pub fn new(file_path: PathBuf) -> Self {
        let data = Self::load(&file_path);
        Self {
            file_path,
            data,
            dirty: false,
        }
    }

    fn load(file_path: &PathBuf) -> FollowHistoryData {
        if !file_path.exists() {
            return FollowHistoryData {
                version: HISTORY_VERSION,
                platforms: HashMap::new(),
            };
        }
        let Ok(raw) = fs::read_to_string(file_path) else {
            return FollowHistoryData {
                version: HISTORY_VERSION,
                platforms: HashMap::new(),
            };
        };
        let Ok(parsed) = serde_json::from_str::<FollowHistoryData>(&raw) else {
            return FollowHistoryData {
                version: HISTORY_VERSION,
                platforms: HashMap::new(),
            };
        };
        let mut clean_platforms: HashMap<
            String,
            HashMap<String, HashMap<String, FollowHistoryEntry>>,
        > = HashMap::new();
        for (pkey, actors) in parsed.platforms.into_iter().take(MAX_PLATFORMS) {
            let Some(norm_p) = normalize_platform_key(&pkey) else {
                continue;
            };
            let mut clean_actors = HashMap::new();
            for (actor_id, targets) in actors.into_iter().take(MAX_ACTORS_PER_PLATFORM) {
                let actor_trim = actor_id.trim().to_string();
                if actor_trim.is_empty() || actor_trim.len() > 128 {
                    continue;
                }
                let mut clean_targets = HashMap::new();
                for (handle, entry) in targets {
                    let Some(norm_h) = normalize_target_handle(&handle) else {
                        continue;
                    };
                    let ts = normalize_timestamp_secs(Some(entry.ts), 0);
                    if ts == 0 {
                        continue;
                    }
                    let status = normalize_status(Some(&entry.status)).to_string();
                    clean_targets.insert(norm_h, FollowHistoryEntry { ts, status });
                }
                Self::prune_actor_map(&mut clean_targets);
                if !clean_targets.is_empty() {
                    clean_actors.insert(actor_trim, clean_targets);
                }
            }
            if !clean_actors.is_empty() {
                clean_platforms.insert(norm_p, clean_actors);
            }
        }
        FollowHistoryData {
            version: HISTORY_VERSION,
            platforms: clean_platforms,
        }
    }

    fn prune_actor_map(map: &mut HashMap<String, FollowHistoryEntry>) {
        if map.len() <= MAX_TARGETS_PER_ACTOR {
            return;
        }
        let mut items: Vec<(String, u64)> = map.iter().map(|(k, v)| (k.clone(), v.ts)).collect();
        items.sort_unstable_by_key(|(_, ts)| *ts);
        let drop_n = map.len() - MAX_TARGETS_PER_ACTOR;
        for (k, _) in items.into_iter().take(drop_n) {
            map.remove(&k);
        }
    }

    fn save_atomic(file_path: &PathBuf, data: &FollowHistoryData) -> std::io::Result<()> {
        use std::io::Write;
        if let Some(dir) = file_path.parent() {
            fs::create_dir_all(dir)?;
        }
        let temp_name = format!(
            ".{}.{}.{}.tmp",
            file_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("omni-sns-follow-history.json"),
            std::process::id(),
            SAVE_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let temp_path = file_path.with_file_name(temp_name);
        let serialized = serde_json::to_string(data)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;

        let write_res = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&temp_path)?;
            file.write_all(serialized.as_bytes())?;
            file.sync_all()?;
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
            let dst = HSTRING::from(file_path.as_os_str());
            let moved = unsafe {
                MoveFileExW(
                    &src,
                    &dst,
                    MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
                )
            };
            if moved.is_err() {
                let _ = fs::remove_file(&temp_path);
                return Err(std::io::Error::last_os_error());
            }
            return Ok(());
        }

        #[cfg(not(windows))]
        {
            if let Err(e) = fs::rename(&temp_path, file_path) {
                let _ = fs::remove_file(&temp_path);
                return Err(e);
            }
            Ok(())
        }
    }

    #[cfg(test)]
    pub fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub fn flush_if_dirty(&mut self) {
        if !self.dirty {
            return;
        }
        if Self::save_atomic(&self.file_path, &self.data).is_ok() {
            self.dirty = false;
        }
    }

    /// フォロー試行／フォロー中観測を一括記録し、実際に新規追加または状態変化した項目のみ返す。
    pub fn record_targets(
        &mut self,
        platform_key: &str,
        actor_id: &str,
        targets: &[FollowHistoryTargetInput],
        now_secs: u64,
    ) -> Vec<(String, FollowHistoryEntry)> {
        let Some(pkey) = normalize_platform_key(platform_key) else {
            return Vec::new();
        };
        let actor_trim = actor_id.trim();
        if actor_trim.is_empty() || actor_trim.len() > 128 || targets.is_empty() {
            return Vec::new();
        }
        if !self.data.platforms.contains_key(&pkey) && self.data.platforms.len() >= MAX_PLATFORMS {
            return Vec::new();
        }
        let platform_map = self.data.platforms.entry(pkey).or_default();
        if !platform_map.contains_key(actor_trim) && platform_map.len() >= MAX_ACTORS_PER_PLATFORM {
            return Vec::new();
        }
        let actor_map = platform_map.entry(actor_trim.to_string()).or_default();

        let mut changed = Vec::new();
        for item in targets.iter().take(64) {
            let Some(handle) = normalize_target_handle(&item.handle) else {
                continue;
            };
            let status = normalize_status(item.status.as_deref());
            let ts = normalize_timestamp_secs(item.ts, now_secs);
            let force = item.force.unwrap_or(false);

            let should_write = match actor_map.get(&handle) {
                None => true,
                Some(prev) => {
                    if force {
                        prev.status != status || ts > prev.ts
                    } else {
                        // 受動観測ではステータス変化（requested -> followed 等）のみ更新
                        prev.status != status
                    }
                }
            };
            if should_write {
                let next_ts = match actor_map.get(&handle) {
                    Some(prev) => prev.ts.max(ts),
                    None => ts,
                };
                let entry = FollowHistoryEntry {
                    ts: next_ts,
                    status: status.to_string(),
                };
                actor_map.insert(handle.clone(), entry.clone());
                changed.push((handle, entry));
            }
        }

        if !changed.is_empty() {
            Self::prune_actor_map(actor_map);
            self.dirty = true;
        }
        changed
    }

    /// 指定プラットフォーム・指定アカウント向けの完全スナップショット JSON を生成する。
    pub fn build_js_snapshot(
        &self,
        platform_key: &str,
        viewer_actor_id: &str,
        share_across_accounts: bool,
        actor_labels: &HashMap<String, String>,
        cleared: bool,
    ) -> Value {
        let Some(pkey) = normalize_platform_key(platform_key) else {
            return json!({
                "platformKey": "",
                "shared": share_across_accounts,
                "cleared": cleared,
                "self": {},
                "other": {},
            });
        };

        let mut self_obj = Map::new();
        let mut other_agg: HashMap<String, (u64, String, Vec<String>)> = HashMap::new();

        if let Some(actors) = self.data.platforms.get(&pkey) {
            if let Some(mine) = actors.get(viewer_actor_id) {
                for (handle, entry) in mine {
                    self_obj.insert(handle.clone(), json!([entry.ts, entry.status]));
                }
            }
            if share_across_accounts {
                for (aid, targets) in actors {
                    if aid == viewer_actor_id {
                        continue;
                    }
                    let label = actor_labels
                        .get(aid)
                        .cloned()
                        .unwrap_or_else(|| "別アカウント".to_string());
                    for (handle, entry) in targets {
                        let slot = other_agg
                            .entry(handle.clone())
                            .or_insert_with(|| (entry.ts, entry.status.clone(), Vec::new()));
                        if entry.ts >= slot.0 {
                            slot.0 = entry.ts;
                            slot.1 = entry.status.clone();
                        }
                        if !slot.2.contains(&label) && slot.2.len() < 3 {
                            slot.2.push(label.clone());
                        }
                    }
                }
            }
        }

        let mut other_obj = Map::new();
        for (handle, (ts, status, mut labels)) in other_agg {
            labels.sort();
            other_obj.insert(handle, json!([ts, status, labels]));
        }

        json!({
            "platformKey": pkey,
            "shared": share_across_accounts,
            "cleared": cleared,
            "self": Value::Object(self_obj),
            "other": Value::Object(other_obj),
        })
    }

    /// 変更された一部ターゲットのみを他タブへライブ配信するための差分 JSON を生成する。
    pub fn build_js_delta_for_viewer(
        &self,
        platform_key: &str,
        source_actor_id: &str,
        viewer_actor_id: &str,
        share_across_accounts: bool,
        changed_handles: &[(String, FollowHistoryEntry)],
        actor_labels: &HashMap<String, String>,
    ) -> Option<Value> {
        if changed_handles.is_empty() {
            return None;
        }
        let pkey = normalize_platform_key(platform_key)?;

        if viewer_actor_id == source_actor_id {
            let mut self_obj = Map::new();
            for (handle, entry) in changed_handles {
                self_obj.insert(handle.clone(), json!([entry.ts, entry.status]));
            }
            return Some(json!({
                "platformKey": pkey,
                "shared": share_across_accounts,
                "self": Value::Object(self_obj),
                "other": {},
            }));
        }

        if !share_across_accounts {
            return None;
        }

        let actors = self.data.platforms.get(&pkey)?;
        let mut other_obj = Map::new();
        for (handle, _) in changed_handles {
            let mut best_ts = 0u64;
            let mut best_status = "f".to_string();
            let mut labels: Vec<String> = Vec::new();
            for (aid, targets) in actors {
                if aid == viewer_actor_id {
                    continue;
                }
                if let Some(entry) = targets.get(handle) {
                    if entry.ts >= best_ts {
                        best_ts = entry.ts;
                        best_status = entry.status.clone();
                    }
                    let lbl = actor_labels
                        .get(aid)
                        .cloned()
                        .unwrap_or_else(|| "別アカウント".to_string());
                    if !labels.contains(&lbl) && labels.len() < 3 {
                        labels.push(lbl);
                    }
                }
            }
            if best_ts > 0 {
                labels.sort();
                other_obj.insert(handle.clone(), json!([best_ts, best_status, labels]));
            }
        }

        if other_obj.is_empty() {
            return None;
        }

        Some(json!({
            "platformKey": pkey,
            "shared": true,
            "self": {},
            "other": Value::Object(other_obj),
        }))
    }

    pub fn summary(&self, current_actor_id: Option<&str>) -> FollowHistorySummary {
        let mut total_records = 0usize;
        let mut unique_targets: HashSet<(&str, &str)> = HashSet::new();
        let mut current_account_targets = 0usize;
        let mut platform_count = 0usize;

        for (pkey, actors) in &self.data.platforms {
            let mut has_any = false;
            for (aid, targets) in actors {
                if targets.is_empty() {
                    continue;
                }
                has_any = true;
                total_records += targets.len();
                if current_actor_id == Some(aid.as_str()) {
                    current_account_targets += targets.len();
                }
                for handle in targets.keys() {
                    unique_targets.insert((pkey.as_str(), handle.as_str()));
                }
            }
            if has_any {
                platform_count += 1;
            }
        }

        FollowHistorySummary {
            total_unique_targets: unique_targets.len(),
            total_records,
            current_account_targets,
            platform_count,
        }
    }

    pub fn clear_all(&mut self) -> usize {
        let removed = self.summary(None).total_records;
        self.data.platforms.clear();
        self.dirty = true;
        self.flush_if_dirty();
        removed
    }

    pub fn clear_actor(&mut self, actor_id: &str) -> usize {
        let mut removed = 0usize;
        for actors in self.data.platforms.values_mut() {
            if let Some(m) = actors.remove(actor_id) {
                removed += m.len();
            }
        }
        self.data.platforms.retain(|_, actors| !actors.is_empty());
        if removed > 0 {
            self.dirty = true;
            self.flush_if_dirty();
        }
        removed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_history_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join("omnisns-follow-history-tests");
        let _ = fs::create_dir_all(&dir);
        dir.join(format!("{name}-{}.json", SAVE_SEQ.fetch_add(1, Ordering::Relaxed)))
    }

    #[test]
    fn detect_platform_key_normalizes_known_and_custom_hosts() {
        assert_eq!(
            detect_platform_key_from_url("https://www.instagram.com/alice/"),
            Some("instagram".to_string())
        );
        assert_eq!(
            detect_platform_key_from_url("https://www.threads.net/@bob"),
            Some("threads".to_string())
        );
        assert_eq!(
            detect_platform_key_from_url("https://bsky.app/profile/alice.bsky.social"),
            Some("bluesky".to_string())
        );
        assert_eq!(
            detect_platform_key_from_url("https://mstdn.jp/@alice"),
            Some("host:mstdn.jp".to_string())
        );
        assert_eq!(
            detect_platform_key_from_url("https://accounts.google.com/signin"),
            None
        );
        assert_eq!(detect_platform_key_from_url("javascript:alert(1)"), None);
    }

    #[test]
    fn record_share_isolate_and_persist_roundtrip() {
        let path = temp_history_path("roundtrip");
        let mut store = FollowHistoryStore::new(path.clone());

        let c1 = store.record_targets(
            "instagram",
            "acc-a",
            &[
                FollowHistoryTargetInput {
                    handle: "@Locked_User".to_string(),
                    ts: Some(1_700_000_100_000),
                    status: Some("requested".to_string()),
                    force: Some(true),
                },
                FollowHistoryTargetInput {
                    handle: "alice".to_string(),
                    ts: Some(1_700_000_200),
                    status: Some("followed".to_string()),
                    force: Some(false),
                },
            ],
            1_700_000_300,
        );
        assert_eq!(c1.len(), 2);

        // Passive repeat with same status should be ignored (no redundant churn)
        let c_dup = store.record_targets(
            "instagram",
            "acc-a",
            &[FollowHistoryTargetInput {
                handle: "alice".to_string(),
                ts: Some(1_700_000_999),
                status: Some("followed".to_string()),
                force: Some(false),
            }],
            1_700_000_999,
        );
        assert!(c_dup.is_empty());

        // Passive status upgrade (requested -> followed) IS recorded
        let c_upgrade = store.record_targets(
            "instagram",
            "acc-a",
            &[FollowHistoryTargetInput {
                handle: "locked_user".to_string(),
                ts: Some(1_700_000_500),
                status: Some("followed".to_string()),
                force: Some(false),
            }],
            1_700_000_500,
        );
        assert_eq!(c_upgrade.len(), 1);
        assert_eq!(c_upgrade[0].1.status, "f");

        let mut labels = HashMap::new();
        labels.insert("acc-a".to_string(), "@main_acc".to_string());
        labels.insert("acc-b".to_string(), "@sub_acc".to_string());

        // Shared ON: acc-b sees acc-a's records in `other`
        let snap_shared = store.build_js_snapshot("instagram", "acc-b", true, &labels, false);
        assert_eq!(snap_shared["shared"], Value::Bool(true));
        assert_eq!(snap_shared["self"].as_object().unwrap().len(), 0);
        assert_eq!(snap_shared["other"]["alice"][0], json!(1_700_000_200));
        assert_eq!(snap_shared["other"]["alice"][2], json!(["@main_acc"]));

        // Shared OFF: acc-b sees NOTHING from acc-a
        let snap_isolated = store.build_js_snapshot("instagram", "acc-b", false, &labels, false);
        assert_eq!(snap_isolated["shared"], Value::Bool(false));
        assert_eq!(snap_isolated["other"].as_object().unwrap().len(), 0);

        // Delta broadcast respects share flag
        assert!(store
            .build_js_delta_for_viewer("instagram", "acc-a", "acc-b", false, &c1, &labels)
            .is_none());
        let delta_shared = store
            .build_js_delta_for_viewer("instagram", "acc-a", "acc-b", true, &c1, &labels)
            .expect("delta expected when shared");
        assert_eq!(delta_shared["other"]["locked_user"][1], json!("f"));

        // Persist & reload
        store.flush_if_dirty();
        assert!(!store.is_dirty());
        let mut reloaded = FollowHistoryStore::new(path.clone());
        let summary = reloaded.summary(Some("acc-a"));
        assert_eq!(summary.total_unique_targets, 2);
        assert_eq!(summary.current_account_targets, 2);
        assert_eq!(summary.platform_count, 1);

        // Clear actor
        let removed = reloaded.clear_actor("acc-a");
        assert_eq!(removed, 2);
        assert_eq!(reloaded.summary(None).total_records, 0);

        let _ = fs::remove_file(&path);
    }
}
