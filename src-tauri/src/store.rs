use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;

use crate::catalog;
use crate::follow_sync::{
    count_events_in_window, make_account_sync_key, normalize_account_handle, now_unix_secs,
    prune_event_timestamps, window_event_reset_bounds, AccountFollowLedger, DeviceFollowEntry,
    FollowSyncLedger, FollowSyncSettings, UpdateFollowSyncPatch, MAX_EVENT_RETENTION_SECS,
};
use crate::gesture::{sanitize_gesture_settings, GestureSettings};
use crate::models::{
    AccountFilterSettings, AddInstancePayload, AppConfig, AppSettings, ArchivedInstance,
    SavedSubTab, ServiceInstance, UpdateInstancePatch, UpdateSettingsPatch, WindowBounds,
    DEFAULT_FOLLOW_WINDOW_HOURS, DEFAULT_VIEWPORT_BOTTOM_INSET, MAX_FOLLOW_WINDOW_HOURS,
    MAX_VIEWPORT_BOTTOM_INSET, MIN_FOLLOW_WINDOW_HOURS,
};
use crate::url_utils::{
    is_valid_hex_color, make_badge_text, normalize_service_url, service_group_key,
};

const CONFIG_VERSION: u32 = 1;
static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// アプリ内ログイン不可または無料プランでメッセージ送信不可のため除外されたサービスID
const REMOVED_SERVICE_IDS: &[&str] = &[
    "x",
    "pairs",
    "with",
    "tapple",
    "omiai",
    "marrish",
    "ange",
    "youbride",
    "bridalnet",
    "tokyo-calendar-date",
    "match",
    "grindr",
    "happymail",
    "wakuwaku",
    "pcmax",
    "ikukuru",
    "meetup",
];

fn is_removed_service(service_id: &str, instance_id: &str) -> bool {
    REMOVED_SERVICE_IDS.contains(&service_id)
        || REMOVED_SERVICE_IDS
            .iter()
            .any(|id| instance_id == format!("svc-{id}-default"))
}

fn next_short_hex_id() -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let mixed = nanos.wrapping_mul(6364136223846793005).wrapping_add(seq);
    format!("{:08x}", (mixed ^ (mixed >> 32)) as u32)
}

pub fn local_today_ymd() -> String {
    #[cfg(windows)]
    {
        let st = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
        format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay)
    }
    #[cfg(not(windows))]
    {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let z = secs.div_euclid(86_400) + 719_468;
        let era = z.div_euclid(146_097);
        let doe = (z - era * 146_097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = (yoe as i64) + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let year = if m <= 2 { y + 1 } else { y };
        format!("{year:04}-{m:02}-{d:02}")
    }
}

fn is_generic_account_label(label: Option<&str>, prev_handle: Option<&str>) -> bool {
    let Some(raw) = label.map(str::trim).filter(|s| !s.is_empty()) else {
        return true;
    };
    if raw == "メイン" {
        return true;
    }
    if let Some(rest) = raw.strip_prefix("アカウント") {
        let digits = rest.trim();
        if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    if let Some(ph) = prev_handle.map(str::trim).filter(|s| !s.is_empty()) {
        let stripped = raw.trim_start_matches('@');
        if stripped.eq_ignore_ascii_case(ph) {
            return true;
        }
    }
    false
}

fn sanitize_catalog_order(raw: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for item in raw {
        let trimmed = item.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            out.push(trimmed.to_string());
        }
    }
    out
}

fn apply_window_delta(
    events: &mut Vec<u64>,
    deductions: &mut Vec<u64>,
    reset_at: u64,
    now: u64,
    cutoff: u64,
    cur_effective: u32,
    delta: i32,
) {
    let retention_cutoff = now.saturating_sub(MAX_EVENT_RETENTION_SECS);
    prune_event_timestamps(events, reset_at, retention_cutoff);
    prune_event_timestamps(deductions, reset_at, retention_cutoff);
    let event_ts = now.max(reset_at.saturating_add(1));

    if delta > 0 {
        let steps = (delta as u32).min(1000);
        for _ in 0..steps {
            if let Some(pos) = deductions
                .iter()
                .rposition(|&t| t > reset_at && t > cutoff)
            {
                deductions.remove(pos);
            } else {
                events.push(event_ts);
            }
        }
    } else if delta < 0 {
        let steps = delta.unsigned_abs().min(cur_effective).min(1000);
        for _ in 0..steps {
            if let Some(pos) = events.iter().rposition(|&t| t > reset_at && t > cutoff) {
                events.remove(pos);
            } else {
                deductions.push(event_ts);
            }
        }
    }

    prune_event_timestamps(events, reset_at, retention_cutoff);
    prune_event_timestamps(deductions, reset_at, retention_cutoff);
}

fn normalize_local_window_counts(
    inst: &mut ServiceInstance,
    today: &str,
    now_secs: u64,
    window_hours: u32,
) {
    let window_secs = window_hours.clamp(MIN_FOLLOW_WINDOW_HOURS, MAX_FOLLOW_WINDOW_HOURS) as u64 * 3600;
    let cutoff = now_secs.saturating_sub(window_secs);
    let f_count = count_events_in_window(&inst.follow_events, 0, cutoff) as u32;
    let u_count = count_events_in_window(&inst.unfollow_events, 0, cutoff) as u32;
    let (f_next, f_full) = window_event_reset_bounds(&inst.follow_events, 0, cutoff, window_secs);
    let (u_next, u_full) = window_event_reset_bounds(&inst.unfollow_events, 0, cutoff, window_secs);
    inst.follow_count_today = f_count;
    inst.unfollow_count_today = u_count;
    inst.follow_count_total = f_count;
    inst.unfollow_count_total = u_count;
    inst.follow_count_date = today.to_string();
    inst.follow_next_reset_at = f_next;
    inst.follow_full_reset_at = f_full;
    inst.unfollow_next_reset_at = u_next;
    inst.unfollow_full_reset_at = u_full;
}

fn project_ledger_to_instances_inner(
    instances: &mut [ServiceInstance],
    ledger: &FollowSyncLedger,
    today: &str,
    now_secs: u64,
    window_hours: u32,
) -> bool {
    let mut changed = false;
    let clamped_hours = window_hours.clamp(MIN_FOLLOW_WINDOW_HOURS, MAX_FOLLOW_WINDOW_HOURS);
    let window_secs = clamped_hours as u64 * 3600;
    let cutoff = now_secs.saturating_sub(window_secs);
    for inst in instances.iter_mut() {
        let Some(ref handle) = inst.detected_handle else {
            let f_count = count_events_in_window(&inst.follow_events, 0, cutoff) as u32;
            let u_count = count_events_in_window(&inst.unfollow_events, 0, cutoff) as u32;
            let (f_next, f_full) =
                window_event_reset_bounds(&inst.follow_events, 0, cutoff, window_secs);
            let (u_next, u_full) =
                window_event_reset_bounds(&inst.unfollow_events, 0, cutoff, window_secs);
            if inst.follow_count_today != f_count
                || inst.follow_count_total != f_count
                || inst.unfollow_count_today != u_count
                || inst.unfollow_count_total != u_count
                || inst.follow_count_date != today
                || inst.follow_next_reset_at != f_next
                || inst.follow_full_reset_at != f_full
                || inst.unfollow_next_reset_at != u_next
                || inst.unfollow_full_reset_at != u_full
            {
                inst.follow_count_today = f_count;
                inst.follow_count_total = f_count;
                inst.unfollow_count_today = u_count;
                inst.unfollow_count_total = u_count;
                inst.follow_count_date = today.to_string();
                inst.follow_next_reset_at = f_next;
                inst.follow_full_reset_at = f_full;
                inst.unfollow_next_reset_at = u_next;
                inst.unfollow_full_reset_at = u_full;
                changed = true;
            }
            continue;
        };
        let Some(key) = make_account_sync_key(&inst.service_id, handle) else {
            continue;
        };
        let Some(acc) = ledger.accounts.get(&key) else {
            let f_count = count_events_in_window(&inst.follow_events, 0, cutoff) as u32;
            let u_count = count_events_in_window(&inst.unfollow_events, 0, cutoff) as u32;
            let (f_next, f_full) =
                window_event_reset_bounds(&inst.follow_events, 0, cutoff, window_secs);
            let (u_next, u_full) =
                window_event_reset_bounds(&inst.unfollow_events, 0, cutoff, window_secs);
            if inst.follow_count_today != f_count
                || inst.follow_count_total != f_count
                || inst.unfollow_count_today != u_count
                || inst.unfollow_count_total != u_count
                || inst.follow_count_date != today
                || inst.follow_next_reset_at != f_next
                || inst.follow_full_reset_at != f_full
                || inst.unfollow_next_reset_at != u_next
                || inst.unfollow_full_reset_at != u_full
            {
                inst.follow_count_today = f_count;
                inst.follow_count_total = f_count;
                inst.unfollow_count_today = u_count;
                inst.unfollow_count_total = u_count;
                inst.follow_count_date = today.to_string();
                inst.follow_next_reset_at = f_next;
                inst.follow_full_reset_at = f_full;
                inst.unfollow_next_reset_at = u_next;
                inst.unfollow_full_reset_at = u_full;
                changed = true;
            }
            continue;
        };
        let sum_follow = acc.effective_window_follow_count(now_secs, clamped_hours);
        let sum_unfollow = acc.effective_window_unfollow_count(now_secs, clamped_hours);
        let (f_next, f_full) = acc.effective_window_follow_reset_times(now_secs, clamped_hours);
        let (u_next, u_full) = acc.effective_window_unfollow_reset_times(now_secs, clamped_hours);
        if !inst.follow_events.is_empty() || !inst.unfollow_events.is_empty() {
            inst.follow_events.clear();
            inst.unfollow_events.clear();
            changed = true;
        }
        if inst.follow_count_today != sum_follow
            || inst.follow_count_total != sum_follow
            || inst.unfollow_count_today != sum_unfollow
            || inst.unfollow_count_total != sum_unfollow
            || inst.follow_count_date != today
            || inst.follow_next_reset_at != f_next
            || inst.follow_full_reset_at != f_full
            || inst.unfollow_next_reset_at != u_next
            || inst.unfollow_full_reset_at != u_full
        {
            inst.follow_count_today = sum_follow;
            inst.follow_count_total = sum_follow;
            inst.unfollow_count_today = sum_unfollow;
            inst.unfollow_count_total = sum_unfollow;
            inst.follow_count_date = today.to_string();
            inst.follow_next_reset_at = f_next;
            inst.follow_full_reset_at = f_full;
            inst.unfollow_next_reset_at = u_next;
            inst.unfollow_full_reset_at = u_full;
            changed = true;
        }
        if let Some(flwng) = acc.sns_following {
            if inst.sns_following_count != Some(flwng) {
                inst.sns_following_count = Some(flwng);
                changed = true;
            }
        }
        if let Some(flwrs) = acc.sns_followers {
            if inst.sns_followers_count != Some(flwrs) {
                inst.sns_followers_count = Some(flwrs);
                changed = true;
            }
        }
    }
    changed
}

pub fn create_default_settings() -> AppSettings {
    AppSettings {
        theme: "dark".to_string(),
        minimize_to_tray: false,
        sidebar_width: 248,
        active_instance_id: None,
        header_collapsed: false,
        header_account_scope: "all".to_string(),
        viewport_bottom_inset: DEFAULT_VIEWPORT_BOTTOM_INSET,
        follow_window_hours: DEFAULT_FOLLOW_WINDOW_HOURS,
        share_follow_history_across_accounts: true,
        catalog_order: Vec::new(),
        gesture: GestureSettings::default(),
        follow_sync: FollowSyncSettings {
            device_id: format!("win-{}", next_short_hex_id()),
            github_token: String::new(),
            github_token_encrypted: None,
            gist_id: String::new(),
            last_sync_at: None,
            last_sync_status: None,
        },
        account_filter: AccountFilterSettings::default(),
    }
}

pub fn create_default_instances() -> Vec<ServiceInstance> {
    let today = local_today_ymd();
    catalog::services()
        .iter()
        .filter(|svc| svc.default_pinned.unwrap_or(false))
        .enumerate()
        .map(|(index, svc)| ServiceInstance {
            instance_id: format!("svc-{}-default", svc.id),
            service_id: svc.id.clone(),
            name: svc.name.clone(),
            account_label: Some("メイン".to_string()),
            category: svc.category.clone(),
            url: svc.url.clone(),
            color: svc.color.clone(),
            badge: svc.badge.clone(),
            ua_mode: svc.default_ua.clone(),
            muted: false,
            zoom_factor: 1.0,
            notifications_enabled: true,
            order: index,
            follow_count_today: 0,
            follow_count_total: 0,
            unfollow_count_today: 0,
            unfollow_count_total: 0,
            follow_count_date: today.clone(),
            follow_events: Vec::new(),
            unfollow_events: Vec::new(),
            follow_next_reset_at: None,
            follow_full_reset_at: None,
            unfollow_next_reset_at: None,
            unfollow_full_reset_at: None,
            detected_handle: None,
            sns_following_count: None,
            sns_followers_count: None,
            saved_tabs: Vec::new(),
            saved_active_tab_index: None,
        })
        .collect()
}

pub fn create_default_config() -> AppConfig {
    let instances = create_default_instances();
    let mut settings = create_default_settings();
    settings.active_instance_id = instances.first().map(|i| i.instance_id.clone());
    AppConfig {
        version: CONFIG_VERSION,
        settings,
        instances,
        archived_instances: Vec::new(),
        window_bounds: Some(WindowBounds {
            x: None,
            y: None,
            width: 1380,
            height: 880,
            is_maximized: Some(false),
        }),
        follow_ledger: FollowSyncLedger::default(),
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawArchivedInstance {
    instance: Option<RawInstance>,
    archived_at: Option<u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawConfig {
    settings: Option<RawSettings>,
    instances: Option<Vec<RawInstance>>,
    archived_instances: Option<Vec<RawArchivedInstance>>,
    window_bounds: Option<WindowBounds>,
    follow_ledger: Option<FollowSyncLedger>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawSettings {
    theme: Option<String>,
    minimize_to_tray: Option<bool>,
    sidebar_width: Option<u32>,
    active_instance_id: Option<String>,
    header_collapsed: Option<bool>,
    header_account_scope: Option<String>,
    viewport_bottom_inset: Option<u32>,
    follow_window_hours: Option<u32>,
    share_follow_history_across_accounts: Option<bool>,
    catalog_order: Option<Vec<String>>,
    gesture: Option<GestureSettings>,
    follow_sync: Option<FollowSyncSettings>,
    account_filter: Option<AccountFilterSettings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawInstance {
    instance_id: Option<String>,
    service_id: Option<String>,
    name: Option<String>,
    account_label: Option<String>,
    category: Option<String>,
    url: Option<String>,
    color: Option<String>,
    badge: Option<String>,
    ua_mode: Option<String>,
    muted: Option<bool>,
    zoom_factor: Option<f64>,
    notifications_enabled: Option<bool>,
    order: Option<usize>,
    follow_count_today: Option<u32>,
    #[allow(dead_code)]
    follow_count_total: Option<u32>,
    unfollow_count_today: Option<u32>,
    #[allow(dead_code)]
    unfollow_count_total: Option<u32>,
    follow_count_date: Option<String>,
    follow_events: Option<Vec<u64>>,
    unfollow_events: Option<Vec<u64>>,
    detected_handle: Option<String>,
    sns_following_count: Option<u32>,
    sns_followers_count: Option<u32>,
    saved_tabs: Option<Vec<SavedSubTab>>,
    saved_active_tab_index: Option<usize>,
}

fn parse_raw_instance(
    idx: usize,
    item: RawInstance,
    today: &str,
    follow_ledger: &FollowSyncLedger,
    migrated: &mut bool,
) -> Option<ServiceInstance> {
    let instance_id = item.instance_id?.trim().to_string();
    let raw_url = item.url?;
    if instance_id.is_empty() || raw_url.trim().is_empty() {
        return None;
    }
    let service_id = item
        .service_id
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "custom".to_string());
    // X・および無料プランでメッセージ送信不可のサービスは旧設定からも自動除外する
    if is_removed_service(&service_id, &instance_id) {
        *migrated = true;
        return None;
    }
    let name = item
        .name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| "SNS".to_string());
    let account_label = item
        .account_label
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let color = item
        .color
        .filter(|c| is_valid_hex_color(c))
        .unwrap_or_else(|| "#3B82F6".to_string());
    let badge = item
        .badge
        .filter(|b| !b.trim().is_empty())
        .unwrap_or_else(|| make_badge_text(&name))
        .chars()
        .take(2)
        .collect();
    let ua_mode = if item.ua_mode.as_deref() == Some("mobile") {
        "mobile".to_string()
    } else {
        "desktop".to_string()
    };
    let zoom_factor = item
        .zoom_factor
        .filter(|z| z.is_finite())
        .map(|z| (z * 100.0).round() / 100.0)
        .unwrap_or(1.0)
        .clamp(0.3, 3.0);

    let mut resolved_url =
        normalize_service_url(&raw_url).unwrap_or_else(|| "https://example.com/".to_string());
    if service_id == "threads" {
        if let Ok(mut parsed) = url::Url::parse(&resolved_url) {
            if matches!(parsed.host_str(), Some("www.threads.net" | "threads.net")) {
                if parsed.set_host(Some("www.threads.com")).is_ok() {
                    resolved_url = parsed.to_string();
                    *migrated = true;
                }
            }
        }
    }

    let detected_handle = item
        .detected_handle
        .as_deref()
        .and_then(normalize_account_handle);
    let has_ledger_account = detected_handle
        .as_deref()
        .and_then(|h| make_account_sync_key(&service_id, h))
        .is_some_and(|key| follow_ledger.accounts.contains_key(&key));

    let raw_follow_date = item
        .follow_count_date
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let now_secs = now_unix_secs();
    let retention_cutoff = now_secs.saturating_sub(MAX_EVENT_RETENTION_SECS);
    let follow_events_missing = item.follow_events.is_none();
    let unfollow_events_missing = item.unfollow_events.is_none();
    let mut follow_events = item.follow_events.unwrap_or_default();
    let mut unfollow_events = item.unfollow_events.unwrap_or_default();
    if has_ledger_account {
        // レジャー管理下のアカウントはローカル配列を空に保ち、起動時刻イベントの偽造・混入を防ぐ
        if !follow_events.is_empty() || !unfollow_events.is_empty() {
            follow_events.clear();
            unfollow_events.clear();
            *migrated = true;
        }
    } else if detected_handle.is_none() {
        // 旧バージョン（タイムスタンプ配列導入前）からの初回移行時のみ当日分を引き継ぐ
        if follow_events_missing && follow_events.is_empty() && raw_follow_date == today {
            let legacy_f = item.follow_count_today.unwrap_or(0).min(1000) as usize;
            if legacy_f > 0 {
                follow_events.resize(legacy_f, now_secs);
                *migrated = true;
            }
        }
        if unfollow_events_missing && unfollow_events.is_empty() && raw_follow_date == today {
            let legacy_u = item.unfollow_count_today.unwrap_or(0).min(1000) as usize;
            if legacy_u > 0 {
                unfollow_events.resize(legacy_u, now_secs);
                *migrated = true;
            }
        }
    }
    prune_event_timestamps(&mut follow_events, 0, retention_cutoff);
    prune_event_timestamps(&mut unfollow_events, 0, retention_cutoff);
    let follow_count_today = follow_events.len() as u32;
    let unfollow_count_today = unfollow_events.len() as u32;

    let saved_tabs: Vec<SavedSubTab> = item
        .saved_tabs
        .unwrap_or_default()
        .into_iter()
        .filter_map(|t| {
            let url = normalize_service_url(&t.url)?;
            let title = if t.title.trim().is_empty() {
                name.clone()
            } else {
                t.title.trim().to_string()
            };
            Some(SavedSubTab { url, title })
        })
        .take(20)
        .collect();
    let (saved_tabs, saved_active_tab_index) = if saved_tabs.len() >= 2 {
        let idx = item
            .saved_active_tab_index
            .unwrap_or(0)
            .min(saved_tabs.len() - 1);
        (saved_tabs, Some(idx))
    } else {
        (Vec::new(), None)
    };

    Some(ServiceInstance {
        instance_id,
        service_id,
        name,
        account_label,
        category: item
            .category
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| "custom".to_string()),
        url: resolved_url,
        color,
        badge,
        ua_mode,
        muted: item.muted.unwrap_or(false),
        zoom_factor,
        notifications_enabled: item.notifications_enabled.unwrap_or(true),
        order: item.order.unwrap_or(idx),
        follow_count_today,
        follow_count_total: follow_count_today,
        unfollow_count_today,
        unfollow_count_total: unfollow_count_today,
        follow_count_date: today.to_string(),
        follow_events,
        unfollow_events,
        follow_next_reset_at: None,
        follow_full_reset_at: None,
        unfollow_next_reset_at: None,
        unfollow_full_reset_at: None,
        detected_handle,
        sns_following_count: item.sns_following_count,
        sns_followers_count: item.sns_followers_count,
        saved_tabs,
        saved_active_tab_index,
    })
}

pub struct ConfigStore {
    file_path: PathBuf,
    config: AppConfig,
    /// 起動時の読み込みロック等で既存ファイルを保護中の場合 true。
    /// バックアップ退避が完了するまでディスク上の設定ファイルを上書きしない。
    preserve_existing_on_disk: AtomicBool,
}

impl ConfigStore {
    pub fn new(file_path: PathBuf) -> Self {
        let (config, preserve_existing) = Self::load(&file_path);
        Self {
            file_path,
            config,
            preserve_existing_on_disk: AtomicBool::new(preserve_existing),
        }
    }

    fn sanitize_profile_key(id: &str) -> String {
        let s: String = id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
            .collect();
        if s.is_empty() {
            "default".to_string()
        } else {
            s.to_ascii_lowercase()
        }
    }

    fn load(file_path: &PathBuf) -> (AppConfig, bool) {
        if !file_path.exists() {
            let initial = create_default_config();
            let _ = Self::save_atomic(file_path, &initial);
            return (initial, false);
        }

        // 一時的なファイルロック（AVスキャン・クラウド同期等）で読み取り失敗した場合、
        // 最大約1.35秒バックオフリトライし、なお失敗すれば既存設定の上書きを禁止する。
        let retry_delays_ms = [25u64, 50, 75, 100, 150, 200, 250, 250, 250];
        let mut raw_text_opt = fs::read_to_string(file_path).ok();
        if raw_text_opt.is_none() {
            for &delay_ms in &retry_delays_ms {
                std::thread::sleep(std::time::Duration::from_millis(delay_ms));
                if let Ok(s) = fs::read_to_string(file_path) {
                    raw_text_opt = Some(s);
                    break;
                }
            }
        }
        let Some(raw_text) = raw_text_opt else {
            return (create_default_config(), true);
        };

        let raw = match serde_json::from_str::<RawConfig>(&raw_text) {
            Ok(parsed) => parsed,
            Err(_) => {
                // 破損ファイルは上書き前に必ずバックアップへ退避する。退避失敗時は上書き禁止。
                let backup_name = format!(
                    "omni-sns-config.corrupt-{}-{}.bak",
                    now_unix_secs(),
                    next_short_hex_id()
                );
                let backup_path = file_path.with_file_name(backup_name);
                let backed_up = fs::copy(file_path, &backup_path).is_ok();
                return (create_default_config(), !backed_up);
            }
        };

        let defaults = create_default_config();
        let mut settings = defaults.settings;
        if let Some(rs) = raw.settings {
            if let Some(t) = rs.theme {
                if t == "dark" || t == "light" {
                    settings.theme = t;
                }
            }
            if let Some(v) = rs.minimize_to_tray {
                settings.minimize_to_tray = v;
            }
            if let Some(w) = rs.sidebar_width {
                settings.sidebar_width = w.clamp(180, 360);
            }
            if let Some(hc) = rs.header_collapsed {
                settings.header_collapsed = hc;
            }
            if let Some(scope) = rs.header_account_scope {
                settings.header_account_scope = if scope == "service" {
                    "service".to_string()
                } else {
                    "all".to_string()
                };
            }
            if let Some(bi) = rs.viewport_bottom_inset {
                settings.viewport_bottom_inset = bi.clamp(0, MAX_VIEWPORT_BOTTOM_INSET);
            }
            if let Some(fwh) = rs.follow_window_hours {
                settings.follow_window_hours =
                    fwh.clamp(MIN_FOLLOW_WINDOW_HOURS, MAX_FOLLOW_WINDOW_HOURS);
            }
            if let Some(share) = rs.share_follow_history_across_accounts {
                settings.share_follow_history_across_accounts = share;
            }
            if let Some(co) = rs.catalog_order {
                settings.catalog_order = sanitize_catalog_order(co);
            }
            if let Some(g) = rs.gesture {
                settings.gesture = sanitize_gesture_settings(g);
            }
            if let Some(mut fs) = rs.follow_sync {
                if fs.device_id.trim().is_empty() {
                    fs.device_id = format!("win-{}", next_short_hex_id());
                }
                settings.follow_sync = fs;
            }
            if let Some(af) = rs.account_filter {
                settings.account_filter = af.sanitized();
            }
            settings.active_instance_id = rs.active_instance_id;
        }
        if settings.follow_sync.device_id.trim().is_empty() {
            settings.follow_sync.device_id = format!("win-{}", next_short_hex_id());
        }

        let mut migrated = false;
        #[cfg(windows)]
        {
            if let Some(enc) = settings.follow_sync.github_token_encrypted.as_deref() {
                if let Some(decrypted) = crate::platform_win::dpapi_unprotect_secret(enc) {
                    if !decrypted.trim().is_empty() {
                        if !settings.follow_sync.github_token.trim().is_empty() {
                            // 平文コピーが残っている場合は暗号化版のみに統一して再保存
                            migrated = true;
                        }
                        settings.follow_sync.github_token = decrypted;
                        settings.follow_sync.github_token_encrypted = None;
                    }
                }
                // 復号に一時失敗した場合は github_token_encrypted をそのまま保持し、次回保存で消失させない
            } else if !settings.follow_sync.github_token.trim().is_empty() {
                // 旧バージョンの平文 PAT を Windows DPAPI 暗号化形式へ自動移行する
                migrated = true;
            }
        }
        #[cfg(not(windows))]
        {
            settings.follow_sync.github_token_encrypted = None;
        }

        let today = local_today_ymd();
        let follow_ledger = raw.follow_ledger.unwrap_or_default();
        let mut seen_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut seen_profile_keys: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        seen_profile_keys.insert("gmail".to_string());
        seen_profile_keys.insert("shell".to_string());

        let instances: Vec<ServiceInstance> = if let Some(raw_list) = raw.instances {
            let mut list: Vec<ServiceInstance> = raw_list
                .into_iter()
                .enumerate()
                .filter_map(|(idx, item)| {
                    let mut inst =
                        parse_raw_instance(idx, item, &today, &follow_ledger, &mut migrated)?;
                    // 重複IDや予約プロファイル名（gmail/shell等）によるセッション衝突を防止
                    let mut profile_key = Self::sanitize_profile_key(&inst.instance_id);
                    if seen_ids.contains(&inst.instance_id)
                        || seen_profile_keys.contains(&profile_key)
                    {
                        let safe_prefix: String = inst
                            .service_id
                            .chars()
                            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
                            .collect();
                        let prefix = if safe_prefix.is_empty() {
                            "custom"
                        } else {
                            safe_prefix.as_str()
                        };
                        loop {
                            let candidate = format!("svc-{prefix}-{}", next_short_hex_id());
                            let ckey = Self::sanitize_profile_key(&candidate);
                            if !seen_ids.contains(&candidate) && !seen_profile_keys.contains(&ckey)
                            {
                                inst.instance_id = candidate;
                                profile_key = ckey;
                                break;
                            }
                        }
                        migrated = true;
                    }
                    seen_ids.insert(inst.instance_id.clone());
                    seen_profile_keys.insert(profile_key);
                    Some(inst)
                })
                .collect();
            list.sort_by_key(|i| i.order);
            for (idx, item) in list.iter_mut().enumerate() {
                item.order = idx;
            }
            list
        } else {
            for inst in &defaults.instances {
                seen_ids.insert(inst.instance_id.clone());
                seen_profile_keys.insert(Self::sanitize_profile_key(&inst.instance_id));
            }
            defaults.instances
        };

        let mut seen_archived = std::collections::HashSet::new();
        let archived_instances: Vec<ArchivedInstance> = raw
            .archived_instances
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .filter_map(|(idx, raw_arch)| {
                let inst = parse_raw_instance(
                    idx,
                    raw_arch.instance?,
                    &today,
                    &follow_ledger,
                    &mut migrated,
                )?;
                let profile_key = Self::sanitize_profile_key(&inst.instance_id);
                if seen_ids.contains(&inst.instance_id)
                    || seen_profile_keys.contains(&profile_key)
                    || !seen_archived.insert(inst.instance_id.clone())
                {
                    migrated = true;
                    return None;
                }
                seen_profile_keys.insert(profile_key);
                Some(ArchivedInstance {
                    instance: inst,
                    archived_at: raw_arch.archived_at.unwrap_or_else(now_unix_secs),
                })
            })
            .take(100)
            .collect();

        let active_valid = settings
            .active_instance_id
            .as_deref()
            .map(|id| instances.iter().any(|i| i.instance_id == id))
            .unwrap_or(false);
        if !active_valid {
            settings.active_instance_id = instances.first().map(|i| i.instance_id.clone());
        }

        let mut loaded = AppConfig {
            version: CONFIG_VERSION,
            settings,
            instances,
            archived_instances,
            window_bounds: raw.window_bounds.or(defaults.window_bounds),
            follow_ledger,
        };
        let now_secs = now_unix_secs();
        let window_hours = loaded.settings.follow_window_hours;
        if project_ledger_to_instances_inner(
            &mut loaded.instances,
            &loaded.follow_ledger,
            &today,
            now_secs,
            window_hours,
        ) {
            migrated = true;
        }
        if migrated {
            let _ = Self::save_atomic(file_path, &loaded);
        }
        (loaded, false)
    }

    fn save_atomic(file_path: &PathBuf, data: &AppConfig) -> std::io::Result<()> {
        use std::io::Write;
        if let Some(dir) = file_path.parent() {
            fs::create_dir_all(dir)?;
        }
        let temp_name = format!(
            ".{}.{}.{}.tmp",
            file_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("omni-sns-config.json"),
            std::process::id(),
            ID_COUNTER.fetch_add(1, Ordering::Relaxed)
        );
        let temp_path = file_path.with_file_name(temp_name);

        #[cfg(windows)]
        let serialized = {
            let mut disk_data = data.clone();
            let raw_token = disk_data.settings.follow_sync.github_token.trim().to_string();
            if raw_token.is_empty() {
                disk_data.settings.follow_sync.github_token.clear();
                // 起動時の DPAPI 復号失敗で退避中の暗号化トークンは消さずにそのまま保持する
            } else if let Some(enc) = crate::platform_win::dpapi_protect_secret(&raw_token) {
                disk_data.settings.follow_sync.github_token.clear();
                disk_data.settings.follow_sync.github_token_encrypted = Some(enc);
            } else {
                // DPAPI 暗号化に失敗した場合、平文 PAT を誤ってディスクへ書き出さない
                disk_data.settings.follow_sync.github_token.clear();
            }
            serde_json::to_string_pretty(&disk_data)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?
        };
        #[cfg(not(windows))]
        let serialized = serde_json::to_string_pretty(data)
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

    fn persist(&self) {
        if self.preserve_existing_on_disk.load(Ordering::SeqCst) {
            if self.file_path.exists() {
                let backup_name = format!(
                    "omni-sns-config.unreadable-{}-{}.bak",
                    now_unix_secs(),
                    next_short_hex_id()
                );
                let backup_path = self.file_path.with_file_name(backup_name);
                if fs::copy(&self.file_path, &backup_path).is_err() {
                    // 元の設定ファイルをまだ退避できていないため、上書きせず保護を継続する
                    return;
                }
            }
            self.preserve_existing_on_disk
                .store(false, Ordering::SeqCst);
        }
        let _ = Self::save_atomic(&self.file_path, &self.config);
    }

    pub fn get_config(&self) -> AppConfig {
        let today = local_today_ymd();
        let now_secs = now_unix_secs();
        let window_hours = self.config.settings.follow_window_hours;
        let mut cfg = self.config.clone();
        project_ledger_to_instances_inner(
            &mut cfg.instances,
            &cfg.follow_ledger,
            &today,
            now_secs,
            window_hours,
        );
        cfg
    }

    /// シェル UI 向け IPC ペイロード用に、`follow_ledger` の巨大コピーを省いた projected AppConfig を返す。
    pub fn get_config_for_ipc(&self) -> AppConfig {
        let today = local_today_ymd();
        let now_secs = now_unix_secs();
        let window_hours = self.config.settings.follow_window_hours;
        let mut instances = self.config.instances.clone();
        project_ledger_to_instances_inner(
            &mut instances,
            &self.config.follow_ledger,
            &today,
            now_secs,
            window_hours,
        );
        AppConfig {
            version: self.config.version,
            settings: self.config.settings.clone(),
            instances,
            archived_instances: self.config.archived_instances.clone(),
            window_bounds: self.config.window_bounds.clone(),
            follow_ledger: FollowSyncLedger::default(),
        }
    }

    pub fn get_instances(&self) -> Vec<ServiceInstance> {
        let today = local_today_ymd();
        let now_secs = now_unix_secs();
        let window_hours = self.config.settings.follow_window_hours;
        let mut list = self.config.instances.clone();
        project_ledger_to_instances_inner(
            &mut list,
            &self.config.follow_ledger,
            &today,
            now_secs,
            window_hours,
        );
        list
    }

    pub fn get_instance(&self, instance_id: &str) -> Option<ServiceInstance> {
        let today = local_today_ymd();
        let now_secs = now_unix_secs();
        let window_hours = self.config.settings.follow_window_hours;
        self.config
            .instances
            .iter()
            .find(|i| i.instance_id == instance_id)
            .cloned()
            .map(|inst| {
                let mut one = [inst];
                project_ledger_to_instances_inner(
                    &mut one,
                    &self.config.follow_ledger,
                    &today,
                    now_secs,
                    window_hours,
                );
                one.into_iter().next().unwrap()
            })
    }

    pub fn get_settings(&self) -> AppSettings {
        self.config.settings.clone()
    }

    pub fn add_instance(&mut self, payload: AddInstancePayload) -> Result<ServiceInstance, String> {
        let normalized_url = normalize_service_url(&payload.url)
            .ok_or_else(|| "有効な http:// または https:// URL を入力してください。".to_string())?;

        let trimmed_name = if payload.name.trim().is_empty() {
            "カスタムSNS".to_string()
        } else {
            payload.name.trim().to_string()
        };

        let safe_prefix: String = payload
            .service_id
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-')
            .collect();
        let safe_prefix = if safe_prefix.is_empty() {
            "custom".to_string()
        } else {
            safe_prefix
        };

        let badge = if payload.badge.trim().is_empty() {
            make_badge_text(&trimmed_name)
        } else {
            payload.badge.trim().chars().take(2).collect()
        };

        let account_label = payload
            .account_label
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let instance_id = loop {
            let candidate = format!("svc-{safe_prefix}-{}", next_short_hex_id());
            let ckey = Self::sanitize_profile_key(&candidate);
            let exists = ckey == "gmail"
                || ckey == "shell"
                || self.config.instances.iter().any(|i| {
                    i.instance_id == candidate || Self::sanitize_profile_key(&i.instance_id) == ckey
                });
            if !exists {
                break candidate;
            }
        };

        let instance = ServiceInstance {
            instance_id,
            service_id: if payload.service_id.is_empty() {
                "custom".to_string()
            } else {
                payload.service_id
            },
            name: trimmed_name,
            account_label,
            category: if payload.category.is_empty() {
                "custom".to_string()
            } else {
                payload.category
            },
            url: normalized_url,
            color: if is_valid_hex_color(&payload.color) {
                payload.color
            } else {
                "#3B82F6".to_string()
            },
            badge,
            ua_mode: if payload.ua_mode == "mobile" {
                "mobile".to_string()
            } else {
                "desktop".to_string()
            },
            muted: false,
            zoom_factor: 1.0,
            notifications_enabled: true,
            order: self.config.instances.len(),
            follow_count_today: 0,
            follow_count_total: 0,
            unfollow_count_today: 0,
            unfollow_count_total: 0,
            follow_count_date: local_today_ymd(),
            follow_events: Vec::new(),
            unfollow_events: Vec::new(),
            follow_next_reset_at: None,
            follow_full_reset_at: None,
            unfollow_next_reset_at: None,
            unfollow_full_reset_at: None,
            detected_handle: None,
            sns_following_count: None,
            sns_followers_count: None,
            saved_tabs: Vec::new(),
            saved_active_tab_index: None,
        };

        let new_group_key = service_group_key(
            &instance.service_id,
            &instance.url,
            &instance.instance_id,
        );
        let insert_pos = self
            .config
            .instances
            .iter()
            .rposition(|i| service_group_key(&i.service_id, &i.url, &i.instance_id) == new_group_key)
            .map(|idx| idx + 1)
            .unwrap_or(self.config.instances.len());

        self.config.settings.active_instance_id = Some(instance.instance_id.clone());
        self.config.instances.insert(insert_pos, instance.clone());
        for (idx, item) in self.config.instances.iter_mut().enumerate() {
            item.order = idx;
        }
        let created = self.config.instances[insert_pos].clone();
        self.persist();
        Ok(created)
    }

    fn archive_instance_inner(&mut self, instance: ServiceInstance) {
        self.config
            .archived_instances
            .retain(|a| a.instance.instance_id != instance.instance_id);
        self.config.archived_instances.insert(
            0,
            ArchivedInstance {
                instance,
                archived_at: now_unix_secs(),
            },
        );
        if self.config.archived_instances.len() > 100 {
            self.config.archived_instances.truncate(100);
        }
    }

    pub fn restore_instance(&mut self, instance: ServiceInstance) -> ServiceInstance {
        self.config
            .archived_instances
            .retain(|a| a.instance.instance_id != instance.instance_id);
        if let Some(existing) = self
            .config
            .instances
            .iter()
            .find(|i| i.instance_id == instance.instance_id)
            .cloned()
        {
            self.config.settings.active_instance_id = Some(existing.instance_id.clone());
            self.persist();
            return existing;
        }
        let insert_at = instance.order.min(self.config.instances.len());
        let restored_id = instance.instance_id.clone();
        self.config.instances.insert(insert_at, instance);
        for (idx, item) in self.config.instances.iter_mut().enumerate() {
            item.order = idx;
        }
        self.config.settings.active_instance_id = Some(restored_id);
        let today = local_today_ymd();
        let now_secs = now_unix_secs();
        let window_hours = self.config.settings.follow_window_hours;
        project_ledger_to_instances_inner(
            &mut self.config.instances,
            &self.config.follow_ledger,
            &today,
            now_secs,
            window_hours,
        );
        let restored = self.config.instances[insert_at].clone();
        self.persist();
        restored
    }

    pub fn restore_archived_instance(&mut self, instance_id: &str) -> Option<ServiceInstance> {
        let pos = self
            .config
            .archived_instances
            .iter()
            .position(|a| a.instance.instance_id == instance_id)?;
        let archived = self.config.archived_instances.remove(pos);
        let instance = archived.instance;

        if let Some(existing) = self
            .config
            .instances
            .iter()
            .find(|i| i.instance_id == instance.instance_id)
            .cloned()
        {
            self.config.settings.active_instance_id = Some(existing.instance_id.clone());
            self.persist();
            return Some(existing);
        }

        let group_key = service_group_key(&instance.service_id, &instance.url, &instance.instance_id);
        let insert_pos = self
            .config
            .instances
            .iter()
            .rposition(|i| service_group_key(&i.service_id, &i.url, &i.instance_id) == group_key)
            .map(|idx| idx + 1)
            .unwrap_or(self.config.instances.len());

        let restored_id = instance.instance_id.clone();
        self.config.instances.insert(insert_pos, instance);
        for (idx, item) in self.config.instances.iter_mut().enumerate() {
            item.order = idx;
        }
        self.config.settings.active_instance_id = Some(restored_id);
        let today = local_today_ymd();
        let now_secs = now_unix_secs();
        let window_hours = self.config.settings.follow_window_hours;
        project_ledger_to_instances_inner(
            &mut self.config.instances,
            &self.config.follow_ledger,
            &today,
            now_secs,
            window_hours,
        );
        let restored = self.config.instances[insert_pos].clone();
        self.persist();
        Some(restored)
    }

    pub fn purge_archived_instance(&mut self, instance_id: &str) -> Option<ServiceInstance> {
        let pos = self
            .config
            .archived_instances
            .iter()
            .position(|a| a.instance.instance_id == instance_id)?;
        let removed = self.config.archived_instances.remove(pos).instance;
        self.persist();
        Some(removed)
    }

    pub fn rename_archived_instance(
        &mut self,
        instance_id: &str,
        account_label: &str,
    ) -> Option<ServiceInstance> {
        let entry = self
            .config
            .archived_instances
            .iter_mut()
            .find(|a| a.instance.instance_id == instance_id)?;
        let trimmed = account_label.trim();
        entry.instance.account_label = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        let updated = entry.instance.clone();
        self.persist();
        Some(updated)
    }

    pub fn refresh_follow_window_counts(&mut self) -> bool {
        let today = local_today_ymd();
        let now_secs = now_unix_secs();
        let window_hours = self.config.settings.follow_window_hours;
        let changed = project_ledger_to_instances_inner(
            &mut self.config.instances,
            &self.config.follow_ledger,
            &today,
            now_secs,
            window_hours,
        );
        if changed {
            self.persist();
        }
        changed
    }

    pub fn purge_all_archived_instances(&mut self) -> Vec<ServiceInstance> {
        let removed: Vec<ServiceInstance> = self
            .config
            .archived_instances
            .drain(..)
            .map(|a| a.instance)
            .collect();
        if !removed.is_empty() {
            self.persist();
        }
        removed
    }

    pub fn remove_instance(&mut self, instance_id: &str) -> bool {
        let Some(pos) = self
            .config
            .instances
            .iter()
            .position(|item| item.instance_id == instance_id)
        else {
            return false;
        };
        let removed = self.config.instances.remove(pos);
        let removed_group =
            service_group_key(&removed.service_id, &removed.url, &removed.instance_id);
        self.archive_instance_inner(removed);

        for (idx, item) in self.config.instances.iter_mut().enumerate() {
            item.order = idx;
        }
        if self.config.settings.active_instance_id.as_deref() == Some(instance_id) {
            let same_group_fallback = self
                .config
                .instances
                .iter()
                .find(|i| service_group_key(&i.service_id, &i.url, &i.instance_id) == removed_group)
                .map(|i| i.instance_id.clone());
            self.config.settings.active_instance_id = same_group_fallback
                .or_else(|| self.config.instances.first().map(|i| i.instance_id.clone()));
        }
        self.persist();
        true
    }

    pub fn remove_instances(&mut self, instance_ids: &[String]) -> bool {
        if instance_ids.is_empty() {
            return false;
        }
        let id_set: std::collections::HashSet<&str> =
            instance_ids.iter().map(|s| s.as_str()).collect();
        let mut kept = Vec::with_capacity(self.config.instances.len());
        let mut removed_list = Vec::new();
        for item in self.config.instances.drain(..) {
            if id_set.contains(item.instance_id.as_str()) {
                removed_list.push(item);
            } else {
                kept.push(item);
            }
        }
        self.config.instances = kept;
        if removed_list.is_empty() {
            return false;
        }
        // 先に削除したものを先頭付近に保つため逆順にアーカイブ挿入
        for item in removed_list.into_iter().rev() {
            self.archive_instance_inner(item);
        }
        for (idx, item) in self.config.instances.iter_mut().enumerate() {
            item.order = idx;
        }
        let active_removed = self
            .config
            .settings
            .active_instance_id
            .as_deref()
            .map(|id| id_set.contains(id))
            .unwrap_or(false);
        if active_removed {
            self.config.settings.active_instance_id =
                self.config.instances.first().map(|i| i.instance_id.clone());
        }
        self.persist();
        true
    }

    pub fn update_instance(
        &mut self,
        instance_id: &str,
        patch: UpdateInstancePatch,
    ) -> Option<ServiceInstance> {
        let target = self
            .config
            .instances
            .iter_mut()
            .find(|item| item.instance_id == instance_id)?;

        if let Some(name) = patch.name {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                target.name = trimmed.to_string();
            }
        }
        if let Some(label) = patch.account_label {
            let trimmed = label.trim();
            target.account_label = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            };
        }
        if let Some(url) = patch.url {
            if let Some(norm) = normalize_service_url(&url) {
                target.url = norm;
            }
        }
        if let Some(ua) = patch.ua_mode {
            if ua == "desktop" || ua == "mobile" {
                target.ua_mode = ua;
            }
        }
        if let Some(muted) = patch.muted {
            target.muted = muted;
        }
        if let Some(zoom) = patch.zoom_factor {
            if zoom.is_finite() {
                target.zoom_factor = ((zoom * 100.0).round() / 100.0).clamp(0.3, 3.0);
            }
        }
        if let Some(notif) = patch.notifications_enabled {
            target.notifications_enabled = notif;
        }
        if let Some(color) = patch.color {
            if is_valid_hex_color(&color) {
                target.color = color;
            }
        }
        if let Some(badge) = patch.badge {
            let trimmed = badge.trim();
            if !trimmed.is_empty() {
                target.badge = trimmed.chars().take(2).collect();
            }
        }

        let updated = target.clone();
        self.persist();
        Some(updated)
    }

    pub fn reorder_instances(&mut self, ordered_ids: &[String]) -> Vec<ServiceInstance> {
        let mut map: HashMap<String, ServiceInstance> = self
            .config
            .instances
            .drain(..)
            .map(|item| (item.instance_id.clone(), item))
            .collect();

        let mut reordered = Vec::with_capacity(map.len());
        for id in ordered_ids {
            if let Some(item) = map.remove(id) {
                reordered.push(item);
            }
        }
        let mut remaining: Vec<ServiceInstance> = map.into_values().collect();
        remaining.sort_by_key(|i| i.order);
        reordered.extend(remaining);

        for (idx, item) in reordered.iter_mut().enumerate() {
            item.order = idx;
        }
        self.config.instances = reordered;
        self.persist();
        self.config.instances.clone()
    }

    pub fn update_settings(&mut self, patch: UpdateSettingsPatch) -> AppSettings {
        if let Some(theme) = patch.theme {
            self.config.settings.theme = if theme == "light" {
                "light".to_string()
            } else {
                "dark".to_string()
            };
        }
        if let Some(tray) = patch.minimize_to_tray {
            self.config.settings.minimize_to_tray = tray;
        }
        if let Some(w) = patch.sidebar_width {
            self.config.settings.sidebar_width = w.clamp(180, 360);
        }
        if let Some(active) = patch.active_instance_id {
            self.config.settings.active_instance_id = active;
        }
        if let Some(hc) = patch.header_collapsed {
            self.config.settings.header_collapsed = hc;
        }
        if let Some(scope) = patch.header_account_scope {
            self.config.settings.header_account_scope = if scope == "service" {
                "service".to_string()
            } else {
                "all".to_string()
            };
        }
        if let Some(bi) = patch.viewport_bottom_inset {
            self.config.settings.viewport_bottom_inset = bi.clamp(0, MAX_VIEWPORT_BOTTOM_INSET);
        }
        if let Some(fwh) = patch.follow_window_hours {
            self.config.settings.follow_window_hours =
                fwh.clamp(MIN_FOLLOW_WINDOW_HOURS, MAX_FOLLOW_WINDOW_HOURS);
            let today = local_today_ymd();
            let now_secs = now_unix_secs();
            let window_hours = self.config.settings.follow_window_hours;
            project_ledger_to_instances_inner(
                &mut self.config.instances,
                &self.config.follow_ledger,
                &today,
                now_secs,
                window_hours,
            );
        }
        if let Some(share) = patch.share_follow_history_across_accounts {
            self.config.settings.share_follow_history_across_accounts = share;
        }
        if let Some(co) = patch.catalog_order {
            self.config.settings.catalog_order = sanitize_catalog_order(co);
        }
        if let Some(gesture) = patch.gesture {
            self.config.settings.gesture = sanitize_gesture_settings(gesture);
        }
        if let Some(af) = patch.account_filter {
            self.config.settings.account_filter = af.sanitized();
        }
        self.persist();
        self.config.settings.clone()
    }

    pub fn adjust_follow_count(&mut self, instance_id: &str, delta: i32) -> Option<ServiceInstance> {
        let today = local_today_ymd();
        let now = now_unix_secs();
        let window_hours = self
            .config
            .settings
            .follow_window_hours
            .clamp(MIN_FOLLOW_WINDOW_HOURS, MAX_FOLLOW_WINDOW_HOURS);
        let cutoff = now.saturating_sub(window_hours as u64 * 3600);
        let retention_cutoff = now.saturating_sub(MAX_EVENT_RETENTION_SECS);
        let idx = self
            .config
            .instances
            .iter()
            .position(|i| i.instance_id == instance_id)?;

        let sync_key = self.config.instances[idx]
            .detected_handle
            .as_deref()
            .and_then(|h| make_account_sync_key(&self.config.instances[idx].service_id, h));

        if let Some(key) = sync_key {
            let device_id = self.config.settings.follow_sync.device_id.clone();
            let local_f_events = std::mem::take(&mut self.config.instances[idx].follow_events);
            let local_u_events = std::mem::take(&mut self.config.instances[idx].unfollow_events);

            let acc = self
                .config
                .follow_ledger
                .accounts
                .entry(key)
                .or_insert_with(|| AccountFollowLedger {
                    date: today.clone(),
                    ..Default::default()
                });
            acc.roll_date(&today);

            if !acc.devices.contains_key(&device_id) {
                let mut seed_f = if acc.devices.is_empty() {
                    local_f_events
                } else {
                    Vec::new()
                };
                let mut seed_u = if acc.devices.is_empty() {
                    local_u_events
                } else {
                    Vec::new()
                };
                prune_event_timestamps(&mut seed_f, acc.follow_reset_at, retention_cutoff);
                prune_event_timestamps(&mut seed_u, acc.unfollow_reset_at, retention_cutoff);
                let f_cnt = count_events_in_window(&seed_f, acc.follow_reset_at, cutoff) as i32;
                let u_cnt = count_events_in_window(&seed_u, acc.unfollow_reset_at, cutoff) as i32;
                acc.devices.insert(
                    device_id.clone(),
                    DeviceFollowEntry {
                        today: f_cnt,
                        total: f_cnt,
                        today_epoch: acc.reset_epoch,
                        total_epoch: acc.total_reset_epoch,
                        unfollow_today: u_cnt,
                        unfollow_total: u_cnt,
                        unfollow_today_epoch: acc.unfollow_reset_epoch,
                        unfollow_total_epoch: acc.unfollow_total_reset_epoch,
                        follow_events: seed_f,
                        unfollow_events: seed_u,
                        updated_at: now,
                        ..Default::default()
                    },
                );
            }

            let cur_effective = acc.effective_window_follow_count(now, window_hours);
            let follow_reset_at = acc.follow_reset_at;
            let reset_epoch = acc.reset_epoch;
            let total_reset_epoch = acc.total_reset_epoch;
            let entry = acc.devices.entry(device_id).or_default();
            // 旧バージョンの today のみ持つローカル端末エントリをタイムスタンプ配列へ移行
            if entry.follow_events.is_empty()
                && entry.follow_deductions.is_empty()
                && entry.today > 0
                && entry.today_epoch >= reset_epoch
                && entry.updated_at > follow_reset_at
                && entry.updated_at > cutoff
            {
                let seed_ts = entry.updated_at.max(follow_reset_at.saturating_add(1));
                entry
                    .follow_events
                    .resize((entry.today as usize).min(1000), seed_ts);
            }
            apply_window_delta(
                &mut entry.follow_events,
                &mut entry.follow_deductions,
                follow_reset_at,
                now,
                cutoff,
                cur_effective,
                delta,
            );
            let dev_net = (count_events_in_window(&entry.follow_events, follow_reset_at, cutoff)
                as i64
                - count_events_in_window(&entry.follow_deductions, follow_reset_at, cutoff) as i64)
                .clamp(-999_999, 999_999) as i32;
            entry.today = dev_net;
            entry.total = dev_net;
            entry.today_epoch = reset_epoch;
            entry.total_epoch = total_reset_epoch;
            entry.updated_at = now.max(entry.updated_at.saturating_add(1));

            project_ledger_to_instances_inner(
                &mut self.config.instances,
                &self.config.follow_ledger,
                &today,
                now,
                window_hours,
            );
            let updated = self.config.instances[idx].clone();
            self.persist();
            return Some(updated);
        }

        let target = &mut self.config.instances[idx];
        prune_event_timestamps(&mut target.follow_events, 0, retention_cutoff);
        if delta > 0 {
            let add = (delta as usize).min(1000);
            for _ in 0..add {
                target.follow_events.push(now);
            }
        } else if delta < 0 {
            let sub = delta.unsigned_abs().min(1000);
            for _ in 0..sub {
                if let Some(pos) = target.follow_events.iter().rposition(|&t| t > cutoff) {
                    target.follow_events.remove(pos);
                } else {
                    break;
                }
            }
        }
        prune_event_timestamps(&mut target.follow_events, 0, retention_cutoff);
        normalize_local_window_counts(target, &today, now, window_hours);
        let updated = target.clone();
        self.persist();
        Some(updated)
    }

    pub fn reset_follow_count(
        &mut self,
        instance_id: &str,
        _reset_total: bool,
    ) -> Option<ServiceInstance> {
        let today = local_today_ymd();
        let now = now_unix_secs();
        let window_hours = self
            .config
            .settings
            .follow_window_hours
            .clamp(MIN_FOLLOW_WINDOW_HOURS, MAX_FOLLOW_WINDOW_HOURS);
        let idx = self
            .config
            .instances
            .iter()
            .position(|i| i.instance_id == instance_id)?;

        let sync_key = self.config.instances[idx]
            .detected_handle
            .as_deref()
            .and_then(|h| make_account_sync_key(&self.config.instances[idx].service_id, h));

        if let Some(key) = sync_key {
            let device_id = self.config.settings.follow_sync.device_id.clone();
            let retention_cutoff = now.saturating_sub(MAX_EVENT_RETENTION_SECS);
            let cutoff = now.saturating_sub(window_hours as u64 * 3600);
            let local_u_events = std::mem::take(&mut self.config.instances[idx].unfollow_events);
            self.config.instances[idx].follow_events.clear();

            let acc = self
                .config
                .follow_ledger
                .accounts
                .entry(key)
                .or_insert_with(|| AccountFollowLedger {
                    date: today.clone(),
                    ..Default::default()
                });
            acc.roll_date(&today);

            if acc.devices.is_empty() && !local_u_events.is_empty() {
                let mut seed_u = local_u_events;
                prune_event_timestamps(&mut seed_u, acc.unfollow_reset_at, retention_cutoff);
                let u_cnt = count_events_in_window(&seed_u, acc.unfollow_reset_at, cutoff) as i32;
                acc.devices.insert(
                    device_id.clone(),
                    DeviceFollowEntry {
                        today_epoch: acc.reset_epoch,
                        total_epoch: acc.total_reset_epoch,
                        unfollow_today: u_cnt,
                        unfollow_total: u_cnt,
                        unfollow_today_epoch: acc.unfollow_reset_epoch,
                        unfollow_total_epoch: acc.unfollow_total_reset_epoch,
                        unfollow_events: seed_u,
                        updated_at: now,
                        ..Default::default()
                    },
                );
            }

            // リセット時刻とエポックのみ進める。他デバイスのエントリ・updated_at は絶対に書き換えない
            let reset_at = now.max(acc.max_follow_event_ts());
            acc.follow_reset_at = reset_at;
            acc.reset_epoch = acc.reset_epoch.saturating_add(1);
            acc.total_reset_epoch = acc.total_reset_epoch.saturating_add(1);
            if let Some(local_entry) = acc.devices.get_mut(&device_id) {
                local_entry.follow_events.retain(|&t| t > reset_at);
                local_entry.follow_deductions.retain(|&t| t > reset_at);
                local_entry.today = 0;
                local_entry.total = 0;
                local_entry.today_epoch = acc.reset_epoch;
                local_entry.total_epoch = acc.total_reset_epoch;
                local_entry.updated_at = now.max(local_entry.updated_at.saturating_add(1));
            }
            project_ledger_to_instances_inner(
                &mut self.config.instances,
                &self.config.follow_ledger,
                &today,
                now,
                window_hours,
            );
            let updated = self.config.instances[idx].clone();
            self.persist();
            return Some(updated);
        }

        let target = &mut self.config.instances[idx];
        target.follow_events.clear();
        normalize_local_window_counts(target, &today, now, window_hours);
        let updated = target.clone();
        self.persist();
        Some(updated)
    }

    pub fn adjust_unfollow_count(&mut self, instance_id: &str, delta: i32) -> Option<ServiceInstance> {
        let today = local_today_ymd();
        let now = now_unix_secs();
        let window_hours = self
            .config
            .settings
            .follow_window_hours
            .clamp(MIN_FOLLOW_WINDOW_HOURS, MAX_FOLLOW_WINDOW_HOURS);
        let cutoff = now.saturating_sub(window_hours as u64 * 3600);
        let retention_cutoff = now.saturating_sub(MAX_EVENT_RETENTION_SECS);
        let idx = self
            .config
            .instances
            .iter()
            .position(|i| i.instance_id == instance_id)?;

        let sync_key = self.config.instances[idx]
            .detected_handle
            .as_deref()
            .and_then(|h| make_account_sync_key(&self.config.instances[idx].service_id, h));

        if let Some(key) = sync_key {
            let device_id = self.config.settings.follow_sync.device_id.clone();
            let local_f_events = std::mem::take(&mut self.config.instances[idx].follow_events);
            let local_u_events = std::mem::take(&mut self.config.instances[idx].unfollow_events);

            let acc = self
                .config
                .follow_ledger
                .accounts
                .entry(key)
                .or_insert_with(|| AccountFollowLedger {
                    date: today.clone(),
                    ..Default::default()
                });
            acc.roll_date(&today);

            if !acc.devices.contains_key(&device_id) {
                let mut seed_f = if acc.devices.is_empty() {
                    local_f_events
                } else {
                    Vec::new()
                };
                let mut seed_u = if acc.devices.is_empty() {
                    local_u_events
                } else {
                    Vec::new()
                };
                prune_event_timestamps(&mut seed_f, acc.follow_reset_at, retention_cutoff);
                prune_event_timestamps(&mut seed_u, acc.unfollow_reset_at, retention_cutoff);
                let f_cnt = count_events_in_window(&seed_f, acc.follow_reset_at, cutoff) as i32;
                let u_cnt = count_events_in_window(&seed_u, acc.unfollow_reset_at, cutoff) as i32;
                acc.devices.insert(
                    device_id.clone(),
                    DeviceFollowEntry {
                        today: f_cnt,
                        total: f_cnt,
                        today_epoch: acc.reset_epoch,
                        total_epoch: acc.total_reset_epoch,
                        unfollow_today: u_cnt,
                        unfollow_total: u_cnt,
                        unfollow_today_epoch: acc.unfollow_reset_epoch,
                        unfollow_total_epoch: acc.unfollow_total_reset_epoch,
                        follow_events: seed_f,
                        unfollow_events: seed_u,
                        updated_at: now,
                        ..Default::default()
                    },
                );
            }

            let cur_effective = acc.effective_window_unfollow_count(now, window_hours);
            let unfollow_reset_at = acc.unfollow_reset_at;
            let reset_epoch = acc.unfollow_reset_epoch;
            let total_reset_epoch = acc.unfollow_total_reset_epoch;
            let entry = acc.devices.entry(device_id).or_default();
            if entry.unfollow_events.is_empty()
                && entry.unfollow_deductions.is_empty()
                && entry.unfollow_today > 0
                && entry.unfollow_today_epoch >= reset_epoch
                && entry.updated_at > unfollow_reset_at
                && entry.updated_at > cutoff
            {
                let seed_ts = entry.updated_at.max(unfollow_reset_at.saturating_add(1));
                entry
                    .unfollow_events
                    .resize((entry.unfollow_today as usize).min(1000), seed_ts);
            }
            apply_window_delta(
                &mut entry.unfollow_events,
                &mut entry.unfollow_deductions,
                unfollow_reset_at,
                now,
                cutoff,
                cur_effective,
                delta,
            );
            let dev_net =
                (count_events_in_window(&entry.unfollow_events, unfollow_reset_at, cutoff) as i64
                    - count_events_in_window(&entry.unfollow_deductions, unfollow_reset_at, cutoff)
                        as i64)
                    .clamp(-999_999, 999_999) as i32;
            entry.unfollow_today = dev_net;
            entry.unfollow_total = dev_net;
            entry.unfollow_today_epoch = reset_epoch;
            entry.unfollow_total_epoch = total_reset_epoch;
            entry.updated_at = now.max(entry.updated_at.saturating_add(1));

            project_ledger_to_instances_inner(
                &mut self.config.instances,
                &self.config.follow_ledger,
                &today,
                now,
                window_hours,
            );
            let updated = self.config.instances[idx].clone();
            self.persist();
            return Some(updated);
        }

        let target = &mut self.config.instances[idx];
        prune_event_timestamps(&mut target.unfollow_events, 0, retention_cutoff);
        if delta > 0 {
            let add = (delta as usize).min(1000);
            for _ in 0..add {
                target.unfollow_events.push(now);
            }
        } else if delta < 0 {
            let sub = delta.unsigned_abs().min(1000);
            for _ in 0..sub {
                if let Some(pos) = target.unfollow_events.iter().rposition(|&t| t > cutoff) {
                    target.unfollow_events.remove(pos);
                } else {
                    break;
                }
            }
        }
        prune_event_timestamps(&mut target.unfollow_events, 0, retention_cutoff);
        normalize_local_window_counts(target, &today, now, window_hours);
        let updated = target.clone();
        self.persist();
        Some(updated)
    }

    pub fn reset_unfollow_count(
        &mut self,
        instance_id: &str,
        _reset_total: bool,
    ) -> Option<ServiceInstance> {
        let today = local_today_ymd();
        let now = now_unix_secs();
        let window_hours = self
            .config
            .settings
            .follow_window_hours
            .clamp(MIN_FOLLOW_WINDOW_HOURS, MAX_FOLLOW_WINDOW_HOURS);
        let idx = self
            .config
            .instances
            .iter()
            .position(|i| i.instance_id == instance_id)?;

        let sync_key = self.config.instances[idx]
            .detected_handle
            .as_deref()
            .and_then(|h| make_account_sync_key(&self.config.instances[idx].service_id, h));

        if let Some(key) = sync_key {
            let device_id = self.config.settings.follow_sync.device_id.clone();
            let retention_cutoff = now.saturating_sub(MAX_EVENT_RETENTION_SECS);
            let cutoff = now.saturating_sub(window_hours as u64 * 3600);
            let local_f_events = std::mem::take(&mut self.config.instances[idx].follow_events);
            self.config.instances[idx].unfollow_events.clear();

            let acc = self
                .config
                .follow_ledger
                .accounts
                .entry(key)
                .or_insert_with(|| AccountFollowLedger {
                    date: today.clone(),
                    ..Default::default()
                });
            acc.roll_date(&today);

            if acc.devices.is_empty() && !local_f_events.is_empty() {
                let mut seed_f = local_f_events;
                prune_event_timestamps(&mut seed_f, acc.follow_reset_at, retention_cutoff);
                let f_cnt = count_events_in_window(&seed_f, acc.follow_reset_at, cutoff) as i32;
                acc.devices.insert(
                    device_id.clone(),
                    DeviceFollowEntry {
                        today: f_cnt,
                        total: f_cnt,
                        today_epoch: acc.reset_epoch,
                        total_epoch: acc.total_reset_epoch,
                        unfollow_today_epoch: acc.unfollow_reset_epoch,
                        unfollow_total_epoch: acc.unfollow_total_reset_epoch,
                        follow_events: seed_f,
                        updated_at: now,
                        ..Default::default()
                    },
                );
            }

            let reset_at = now.max(acc.max_unfollow_event_ts());
            acc.unfollow_reset_at = reset_at;
            acc.unfollow_reset_epoch = acc.unfollow_reset_epoch.saturating_add(1);
            acc.unfollow_total_reset_epoch = acc.unfollow_total_reset_epoch.saturating_add(1);
            if let Some(local_entry) = acc.devices.get_mut(&device_id) {
                local_entry.unfollow_events.retain(|&t| t > reset_at);
                local_entry.unfollow_deductions.retain(|&t| t > reset_at);
                local_entry.unfollow_today = 0;
                local_entry.unfollow_total = 0;
                local_entry.unfollow_today_epoch = acc.unfollow_reset_epoch;
                local_entry.unfollow_total_epoch = acc.unfollow_total_reset_epoch;
                local_entry.updated_at = now.max(local_entry.updated_at.saturating_add(1));
            }
            project_ledger_to_instances_inner(
                &mut self.config.instances,
                &self.config.follow_ledger,
                &today,
                now,
                window_hours,
            );
            let updated = self.config.instances[idx].clone();
            self.persist();
            return Some(updated);
        }

        let target = &mut self.config.instances[idx];
        target.unfollow_events.clear();
        normalize_local_window_counts(target, &today, now, window_hours);
        let updated = target.clone();
        self.persist();
        Some(updated)
    }

    /// ログイン中アカウントの `@handle` と SNS 実フォロー数／フォロワー数を記録する。
    /// 戻り値: `(ui_changed, ledger_changed)`
    pub fn record_account_identity(
        &mut self,
        instance_id: &str,
        raw_handle: &str,
        following: Option<u32>,
        followers: Option<u32>,
    ) -> (bool, bool) {
        let Some(norm_handle) = normalize_account_handle(raw_handle) else {
            return (false, false);
        };
        let Some(idx) = self
            .config
            .instances
            .iter()
            .position(|i| i.instance_id == instance_id)
        else {
            return (false, false);
        };

        let today = local_today_ymd();
        let now = now_unix_secs();
        let window_hours = self
            .config
            .settings
            .follow_window_hours
            .clamp(MIN_FOLLOW_WINDOW_HOURS, MAX_FOLLOW_WINDOW_HOURS);
        let cutoff = now.saturating_sub(window_hours as u64 * 3600);
        let retention_cutoff = now.saturating_sub(MAX_EVENT_RETENTION_SECS);

        let prev_handle = self.config.instances[idx].detected_handle.clone();
        let prev_follow_events = self.config.instances[idx].follow_events.clone();
        let prev_unfollow_events = self.config.instances[idx].unfollow_events.clone();
        let service_id = self.config.instances[idx].service_id.clone();

        let mut ui_changed = false;
        let mut ledger_changed = false;

        if prev_handle.as_deref() != Some(norm_handle.as_str()) {
            self.config.instances[idx].detected_handle = Some(norm_handle.clone());
            // 別アカウントへ切り替わった場合は旧アカウントの実数・表示値をクリアして混入を防ぐ
            if prev_handle.is_some() {
                self.config.instances[idx].sns_following_count = None;
                self.config.instances[idx].sns_followers_count = None;
                self.config.instances[idx].follow_count_today = 0;
                self.config.instances[idx].follow_count_total = 0;
                self.config.instances[idx].unfollow_count_today = 0;
                self.config.instances[idx].unfollow_count_total = 0;
                self.config.instances[idx].follow_events.clear();
                self.config.instances[idx].unfollow_events.clear();
                self.config.instances[idx].follow_next_reset_at = None;
                self.config.instances[idx].follow_full_reset_at = None;
                self.config.instances[idx].unfollow_next_reset_at = None;
                self.config.instances[idx].unfollow_full_reset_at = None;
            }
            ui_changed = true;
        }
        // 「アカウント 3」「メイン」等の既定ラベル（または旧自動 @handle）のままなら検出した @アカウント名 を自動付与
        if is_generic_account_label(
            self.config.instances[idx].account_label.as_deref(),
            prev_handle.as_deref(),
        ) {
            let auto_label = format!("@{norm_handle}");
            if self.config.instances[idx].account_label.as_deref() != Some(auto_label.as_str()) {
                self.config.instances[idx].account_label = Some(auto_label);
                ui_changed = true;
            }
        }
        if let Some(flwng) = following {
            if self.config.instances[idx].sns_following_count != Some(flwng) {
                self.config.instances[idx].sns_following_count = Some(flwng);
                ui_changed = true;
            }
        }
        if let Some(flwrs) = followers {
            if self.config.instances[idx].sns_followers_count != Some(flwrs) {
                self.config.instances[idx].sns_followers_count = Some(flwrs);
                ui_changed = true;
            }
        }

        if let Some(key) = make_account_sync_key(&service_id, &norm_handle) {
            let device_id = self.config.settings.follow_sync.device_id.clone();
            let existed = self.config.follow_ledger.accounts.contains_key(&key);
            let acc = self
                .config
                .follow_ledger
                .accounts
                .entry(key)
                .or_insert_with(|| AccountFollowLedger {
                    date: today.clone(),
                    ..Default::default()
                });
            acc.roll_date(&today);
            if !existed {
                ledger_changed = true;
            }

            if prev_handle.is_none()
                && (!prev_follow_events.is_empty() || !prev_unfollow_events.is_empty())
            {
                let f_reset = acc.follow_reset_at;
                let u_reset = acc.unfollow_reset_at;
                let entry = acc.devices.entry(device_id).or_insert_with(|| DeviceFollowEntry {
                    today_epoch: acc.reset_epoch,
                    total_epoch: acc.total_reset_epoch,
                    unfollow_today_epoch: acc.unfollow_reset_epoch,
                    unfollow_total_epoch: acc.unfollow_total_reset_epoch,
                    updated_at: now,
                    ..Default::default()
                });
                for ts in prev_follow_events {
                    if ts > f_reset && ts >= retention_cutoff {
                        entry.follow_events.push(ts);
                    }
                }
                for ts in prev_unfollow_events {
                    if ts > u_reset && ts >= retention_cutoff {
                        entry.unfollow_events.push(ts);
                    }
                }
                prune_event_timestamps(&mut entry.follow_events, f_reset, retention_cutoff);
                prune_event_timestamps(&mut entry.unfollow_events, u_reset, retention_cutoff);
                let f_net = (count_events_in_window(&entry.follow_events, f_reset, cutoff) as i64
                    - count_events_in_window(&entry.follow_deductions, f_reset, cutoff) as i64)
                    .clamp(-999_999, 999_999) as i32;
                let u_net = (count_events_in_window(&entry.unfollow_events, u_reset, cutoff) as i64
                    - count_events_in_window(&entry.unfollow_deductions, u_reset, cutoff) as i64)
                    .clamp(-999_999, 999_999) as i32;
                entry.today = f_net;
                entry.total = f_net;
                entry.today_epoch = acc.reset_epoch;
                entry.total_epoch = acc.total_reset_epoch;
                entry.unfollow_today = u_net;
                entry.unfollow_total = u_net;
                entry.unfollow_today_epoch = acc.unfollow_reset_epoch;
                entry.unfollow_total_epoch = acc.unfollow_total_reset_epoch;
                entry.updated_at = now.max(entry.updated_at.saturating_add(1));
                self.config.instances[idx].follow_events.clear();
                self.config.instances[idx].unfollow_events.clear();
                ledger_changed = true;
            }

            let sns_diff = (following.is_some() && acc.sns_following != following)
                || (followers.is_some() && acc.sns_followers != followers);
            if sns_diff {
                if let Some(flwng) = following {
                    acc.sns_following = Some(flwng);
                }
                if let Some(flwrs) = followers {
                    acc.sns_followers = Some(flwrs);
                }
                acc.sns_updated_at = now.max(acc.sns_updated_at.saturating_add(1));
                ledger_changed = true;
            }
        }

        let projected = project_ledger_to_instances_inner(
            &mut self.config.instances,
            &self.config.follow_ledger,
            &today,
            now,
            window_hours,
        );
        if ui_changed || projected || ledger_changed {
            self.persist();
        }
        (ui_changed || projected, ledger_changed)
    }

    /// セッション初期化（ログアウト）時に検出済みアカウントID・SNS実数・投影カウントをクリアする。
    /// クリア後の未紐付け状態から別アカウントを紐付けても旧アカウントの合算値が汚染しないようにする。
    pub fn clear_instance_identity(&mut self, instance_id: &str) -> bool {
        let Some(idx) = self
            .config
            .instances
            .iter()
            .position(|i| i.instance_id == instance_id)
        else {
            return false;
        };
        let inst = &mut self.config.instances[idx];
        let had_identity = inst.detected_handle.is_some()
            || inst.sns_following_count.is_some()
            || inst.sns_followers_count.is_some();
        if !had_identity {
            return false;
        }
        let prev_handle = inst.detected_handle.take();
        if let Some(ref ph) = prev_handle {
            if inst
                .account_label
                .as_deref()
                .map(|l| l.trim().trim_start_matches('@').eq_ignore_ascii_case(ph))
                .unwrap_or(false)
            {
                inst.account_label = None;
            }
        }
        inst.sns_following_count = None;
        inst.sns_followers_count = None;
        inst.follow_count_today = 0;
        inst.follow_count_total = 0;
        inst.unfollow_count_today = 0;
        inst.unfollow_count_total = 0;
        inst.follow_events.clear();
        inst.unfollow_events.clear();
        inst.follow_next_reset_at = None;
        inst.follow_full_reset_at = None;
        inst.unfollow_next_reset_at = None;
        inst.unfollow_full_reset_at = None;
        self.persist();
        true
    }

    /// ユーザーが手動で同期用ハンドル名（`@username`）を指定／クリアする。
    pub fn set_instance_handle(
        &mut self,
        instance_id: &str,
        raw_handle: &str,
    ) -> Result<(ServiceInstance, bool), String> {
        let trimmed = raw_handle.trim();
        if trimmed.is_empty() {
            let idx = self
                .config
                .instances
                .iter()
                .position(|i| i.instance_id == instance_id)
                .ok_or_else(|| "対象アカウントが見つかりません".to_string())?;
            let prev_handle = self.config.instances[idx].detected_handle.take();
            self.config.instances[idx].sns_following_count = None;
            self.config.instances[idx].sns_followers_count = None;
            if let Some(ref ph) = prev_handle {
                if self.config.instances[idx]
                    .account_label
                    .as_deref()
                    .map(|l| l.trim().trim_start_matches('@').eq_ignore_ascii_case(ph))
                    .unwrap_or(false)
                {
                    self.config.instances[idx].account_label = None;
                }
                // 旧アカウントの合算投影値が次アカウントへ誤シードされるのを防ぐ
                self.config.instances[idx].follow_count_today = 0;
                self.config.instances[idx].follow_count_total = 0;
                self.config.instances[idx].unfollow_count_today = 0;
                self.config.instances[idx].unfollow_count_total = 0;
                self.config.instances[idx].follow_events.clear();
                self.config.instances[idx].unfollow_events.clear();
                self.config.instances[idx].follow_next_reset_at = None;
                self.config.instances[idx].follow_full_reset_at = None;
                self.config.instances[idx].unfollow_next_reset_at = None;
                self.config.instances[idx].unfollow_full_reset_at = None;
            }
            let updated = self.config.instances[idx].clone();
            self.persist();
            return Ok((updated, false));
        }
        let norm = normalize_account_handle(trimmed)
            .ok_or_else(|| "アカウントIDは半角英数字・.・_・- で入力してください".to_string())?;
        let (_, ledger_changed) = self.record_account_identity(instance_id, &norm, None, None);
        let updated = self
            .get_instance(instance_id)
            .ok_or_else(|| "対象アカウントが見つかりません".to_string())?;
        Ok((updated, ledger_changed))
    }

    pub fn merge_follow_ledger(&mut self, remote: &FollowSyncLedger) -> bool {
        let today = local_today_ymd();
        let now = now_unix_secs();
        let window_hours = self.config.settings.follow_window_hours;
        let ledger_changed = self.config.follow_ledger.merge_from(remote, &today);
        let ui_changed = project_ledger_to_instances_inner(
            &mut self.config.instances,
            &self.config.follow_ledger,
            &today,
            now,
            window_hours,
        );
        if ledger_changed || ui_changed {
            self.persist();
        }
        ledger_changed || ui_changed
    }

    pub fn get_follow_sync_settings(&self) -> FollowSyncSettings {
        self.config.settings.follow_sync.clone()
    }

    pub fn get_follow_ledger(&self) -> FollowSyncLedger {
        self.config.follow_ledger.clone()
    }

    pub fn update_follow_sync_settings(
        &mut self,
        patch: UpdateFollowSyncPatch,
    ) -> FollowSyncSettings {
        if let Some(token) = patch.github_token {
            let trimmed = token.trim().to_string();
            if trimmed.is_empty() {
                self.config.settings.follow_sync.github_token_encrypted = None;
            }
            self.config.settings.follow_sync.github_token = trimmed;
        }
        if let Some(gist_id) = patch.gist_id {
            self.config.settings.follow_sync.gist_id = gist_id.trim().to_string();
        }
        self.persist();
        self.config.settings.follow_sync.clone()
    }

    #[allow(dead_code)]
    pub fn set_follow_sync_status(
        &mut self,
        gist_id: Option<String>,
        status: String,
        synced_at: Option<u64>,
    ) -> FollowSyncSettings {
        self.set_follow_sync_status_with_persist(gist_id, status, synced_at, true)
            .0
    }

    /// 同期ステータスを更新し、`(更新後の設定, 実質変化があったか)` を返す。
    /// `force_persist` が false の場合、Gist ID・ステータス文字列に変化がなければディスク書き込みを省略する。
    pub fn set_follow_sync_status_with_persist(
        &mut self,
        gist_id: Option<String>,
        status: String,
        synced_at: Option<u64>,
        force_persist: bool,
    ) -> (FollowSyncSettings, bool) {
        let mut meaningful_change = false;
        if let Some(id) = gist_id {
            let trimmed = id.trim();
            if !trimmed.is_empty() && self.config.settings.follow_sync.gist_id != trimmed {
                self.config.settings.follow_sync.gist_id = trimmed.to_string();
                meaningful_change = true;
            }
        }
        if let Some(ts) = synced_at {
            self.config.settings.follow_sync.last_sync_at = Some(ts);
        }
        if self.config.settings.follow_sync.last_sync_status.as_deref() != Some(status.as_str()) {
            self.config.settings.follow_sync.last_sync_status = Some(status);
            meaningful_change = true;
        }
        if force_persist || meaningful_change {
            self.persist();
        }
        (self.config.settings.follow_sync.clone(), meaningful_change)
    }

    pub fn update_saved_tabs(
        &mut self,
        instance_id: &str,
        tabs: Vec<SavedSubTab>,
        active_index: usize,
    ) {
        let Some(target) = self
            .config
            .instances
            .iter_mut()
            .find(|i| i.instance_id == instance_id)
        else {
            return;
        };

        let (next_tabs, next_active) = if tabs.len() >= 2 {
            let trimmed: Vec<SavedSubTab> = tabs.into_iter().take(20).collect();
            let idx = active_index.min(trimmed.len() - 1);
            (trimmed, Some(idx))
        } else {
            (Vec::new(), None)
        };

        if target.saved_tabs == next_tabs && target.saved_active_tab_index == next_active {
            return;
        }
        target.saved_tabs = next_tabs;
        target.saved_active_tab_index = next_active;
        self.persist();
    }

    pub fn update_window_bounds(&mut self, bounds: WindowBounds) {
        self.config.window_bounds = Some(bounds);
        self.persist();
    }

    pub fn set_window_bounds_in_memory(&mut self, bounds: WindowBounds) {
        self.config.window_bounds = Some(bounds);
    }

    pub fn flush(&self) {
        self.persist();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_store_roundtrip() {
        let tmp_dir = std::env::temp_dir().join(format!("omnisns-rust-test-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        {
            let mut store1 = ConfigStore::new(config_path.clone());
            let initial_count = store1.get_instances().len();
            assert!(initial_count >= 5);

            let added = store1
                .add_instance(AddInstancePayload {
                    service_id: "tinder".into(),
                    name: "Tinder".into(),
                    account_label: Some("メイン".into()),
                    category: "matching-global".into(),
                    url: "https://tinder.com/".into(),
                    color: "#FE3C72".into(),
                    badge: "TD".into(),
                    ua_mode: "desktop".into(),
                })
                .unwrap();
            let added2 = store1
                .add_instance(AddInstancePayload {
                    service_id: "tinder".into(),
                    name: "Tinder".into(),
                    account_label: Some("サブ".into()),
                    category: "matching-global".into(),
                    url: "https://tinder.com/".into(),
                    color: "#FE3C72".into(),
                    badge: "TD".into(),
                    ua_mode: "desktop".into(),
                })
                .unwrap();
            assert_eq!(store1.get_instances().len(), initial_count + 2);
            assert_eq!(
                store1.get_settings().active_instance_id.as_deref(),
                Some(added2.instance_id.as_str())
            );

            // 同一SNSのアカウント削除時は同じSNSの別アカウントを優先してアクティブにする
            assert!(store1.remove_instance(&added2.instance_id));
            assert_eq!(
                store1.get_settings().active_instance_id.as_deref(),
                Some(added.instance_id.as_str())
            );

            store1.update_instance(
                &added.instance_id,
                UpdateInstancePatch {
                    name: Some("Tinder".into()),
                    account_label: Some("仕事用".into()),
                    ua_mode: Some("mobile".into()),
                    zoom_factor: Some(1.2),
                    ..Default::default()
                },
            );
            store1.update_settings(UpdateSettingsPatch {
                theme: Some("light".into()),
                ..Default::default()
            });

            let mut ids: Vec<String> = store1
                .get_instances()
                .into_iter()
                .map(|i| i.instance_id)
                .collect();
            ids.reverse();
            store1.reorder_instances(&ids);

            let mut store2 = ConfigStore::new(config_path.clone());
            assert_eq!(store2.get_settings().theme, "light");
            assert_eq!(store2.get_instances()[0].instance_id, ids[0]);

            let restored = store2.get_instance(&added.instance_id).unwrap();
            assert_eq!(restored.account_label.as_deref(), Some("仕事用"));
            assert_eq!(restored.ua_mode, "mobile");
            assert!((restored.zoom_factor - 1.2).abs() < 0.001);

            assert!(store2.remove_instance(&added.instance_id));
            assert!(store2.get_instance(&added.instance_id).is_none());
        }

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn legacy_config_strips_x_and_paid_messaging_services() {
        let tmp_dir = std::env::temp_dir().join(format!("omnisns-rust-mig-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        let legacy_json = r##"{
            "version": 1,
            "settings": {
                "theme": "dark",
                "showMatchingServices": false,
                "minimizeToTray": false,
                "lockPin": "1234",
                "sidebarWidth": 248,
                "activeInstanceId": "svc-pairs-default"
            },
            "instances": [
                {
                    "instanceId": "svc-x-default",
                    "serviceId": "x",
                    "name": "X (旧Twitter)",
                    "category": "major-sns",
                    "url": "https://x.com/messages",
                    "color": "#111827",
                    "badge": "X",
                    "uaMode": "desktop",
                    "muted": false,
                    "zoomFactor": 1.0,
                    "notificationsEnabled": true,
                    "order": 0
                },
                {
                    "instanceId": "svc-instagram-default",
                    "serviceId": "instagram",
                    "name": "Instagram",
                    "category": "major-sns",
                    "url": "https://www.instagram.com/direct/inbox/",
                    "color": "#E1306C",
                    "badge": "IG",
                    "uaMode": "desktop",
                    "muted": false,
                    "zoomFactor": 1.0,
                    "notificationsEnabled": true,
                    "order": 1
                },
                {
                    "instanceId": "svc-pairs-default",
                    "serviceId": "pairs",
                    "name": "Pairs (ペアーズ)",
                    "category": "matching-jp",
                    "url": "https://pairs.lv/",
                    "color": "#2CB5E8",
                    "badge": "PR",
                    "uaMode": "desktop",
                    "muted": false,
                    "zoomFactor": 1.0,
                    "notificationsEnabled": true,
                    "order": 2
                },
                {
                    "instanceId": "svc-tinder-1",
                    "serviceId": "tinder",
                    "name": "Tinder",
                    "category": "matching-global",
                    "url": "https://tinder.com/",
                    "color": "#FE3C72",
                    "badge": "TD",
                    "uaMode": "desktop",
                    "muted": false,
                    "zoomFactor": 1.0,
                    "notificationsEnabled": true,
                    "order": 3
                }
            ]
        }"##;
        fs::write(&config_path, legacy_json).unwrap();

        let store = ConfigStore::new(config_path.clone());
        let instances = store.get_instances();
        assert_eq!(instances.len(), 2);
        assert_eq!(instances[0].service_id, "instagram");
        assert_eq!(instances[0].order, 0);
        assert_eq!(instances[1].service_id, "tinder");
        assert_eq!(instances[1].order, 1);
        assert_eq!(
            store.get_settings().active_instance_id.as_deref(),
            Some("svc-instagram-default")
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn follow_counter_header_collapsed_and_threads_migration() {
        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-follow-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        let legacy_json = r##"{
            "version": 1,
            "settings": {
                "theme": "dark",
                "minimizeToTray": false,
                "sidebarWidth": 248,
                "activeInstanceId": "svc-threads-default",
                "headerCollapsed": true
            },
            "instances": [
                {
                    "instanceId": "svc-threads-default",
                    "serviceId": "threads",
                    "name": "Threads",
                    "category": "major-sns",
                    "url": "https://www.threads.net/",
                    "color": "#18181B",
                    "badge": "TH",
                    "uaMode": "desktop",
                    "muted": false,
                    "zoomFactor": 1.0,
                    "notificationsEnabled": true,
                    "order": 0,
                    "followCountToday": 9,
                    "followCountTotal": 15,
                    "followCountDate": "2020-01-01"
                }
            ]
        }"##;
        fs::write(&config_path, legacy_json).unwrap();

        let mut store = ConfigStore::new(config_path.clone());
        assert!(store.get_settings().header_collapsed);
        assert_eq!(store.get_settings().follow_window_hours, DEFAULT_FOLLOW_WINDOW_HOURS);
        let th = store.get_instance("svc-threads-default").unwrap();
        assert_eq!(th.url, "https://www.threads.com/");
        assert_eq!(th.follow_count_today, 0);

        let inc = store.adjust_follow_count("svc-threads-default", 1).unwrap();
        assert_eq!(inc.follow_count_today, 1);

        let dec = store.adjust_follow_count("svc-threads-default", -1).unwrap();
        assert_eq!(dec.follow_count_today, 0);

        let _ = store.adjust_follow_count("svc-threads-default", 3).unwrap();
        let rst = store
            .reset_follow_count("svc-threads-default", false)
            .unwrap();
        assert_eq!(rst.follow_count_today, 0);

        // 指定時間内集計ウィンドウの動作（古いイベントは除外され、ウィンドウ変更で即座に再計算される）
        let now = now_unix_secs();
        {
            let target = store
                .config
                .instances
                .iter_mut()
                .find(|i| i.instance_id == "svc-threads-default")
                .unwrap();
            target.follow_events = vec![
                now.saturating_sub(5 * 3600), // 5時間前
                now.saturating_sub(2 * 3600), // 2時間前
                now.saturating_sub(1800),     // 30分前
            ];
        }
        store.update_settings(UpdateSettingsPatch {
            follow_window_hours: Some(3),
            ..Default::default()
        });
        assert_eq!(
            store
                .get_instance("svc-threads-default")
                .unwrap()
                .follow_count_today,
            2
        );
        store.update_settings(UpdateSettingsPatch {
            follow_window_hours: Some(1),
            ..Default::default()
        });
        assert_eq!(
            store
                .get_instance("svc-threads-default")
                .unwrap()
                .follow_count_today,
            1
        );
        store.update_settings(UpdateSettingsPatch {
            follow_window_hours: Some(24),
            ..Default::default()
        });
        assert_eq!(
            store
                .get_instance("svc-threads-default")
                .unwrap()
                .follow_count_today,
            3
        );

        // 同一アカウントの複数サブタブ永続化
        store.update_saved_tabs(
            "svc-threads-default",
            vec![
                SavedSubTab {
                    url: "https://www.threads.com/".into(),
                    title: "Threads".into(),
                },
                SavedSubTab {
                    url: "https://www.threads.com/@alice".into(),
                    title: "Alice".into(),
                },
            ],
            1,
        );
        let reloaded = ConfigStore::new(config_path.clone());
        let th2 = reloaded.get_instance("svc-threads-default").unwrap();
        assert_eq!(th2.saved_tabs.len(), 2);
        assert_eq!(th2.saved_tabs[1].url, "https://www.threads.com/@alice");
        assert_eq!(th2.saved_active_tab_index, Some(1));

        // 1タブに戻ったら saved_tabs は自動クリア
        store.update_saved_tabs(
            "svc-threads-default",
            vec![SavedSubTab {
                url: "https://www.threads.com/".into(),
                title: "Threads".into(),
            }],
            0,
        );
        let reloaded2 = ConfigStore::new(config_path.clone());
        let th3 = reloaded2.get_instance("svc-threads-default").unwrap();
        assert!(th3.saved_tabs.is_empty());
        assert_eq!(th3.saved_active_tab_index, None);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn follow_sync_migrates_local_counts_and_merges_remote_device() {
        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-sync-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        let mut store = ConfigStore::new(config_path.clone());
        let ig = store
            .get_instances()
            .into_iter()
            .find(|i| i.service_id == "instagram")
            .unwrap();

        // ハンドル検出前のローカルカウント 4 件
        let _ = store.adjust_follow_count(&ig.instance_id, 4).unwrap();
        // 自動検出で @darksan560 と SNS 実数(フォロー中 150 / フォロワー 280)を紐付け
        let (ui_ch, led_ch) =
            store.record_account_identity(&ig.instance_id, "@DarkSan560", Some(150), Some(280));
        assert!(ui_ch && led_ch);

        let after_id = store.get_instance(&ig.instance_id).unwrap();
        assert_eq!(after_id.detected_handle.as_deref(), Some("darksan560"));
        assert_eq!(after_id.account_label.as_deref(), Some("@darksan560"));
        assert_eq!(after_id.follow_count_today, 4);
        assert_eq!(after_id.sns_following_count, Some(150));
        assert_eq!(after_id.sns_followers_count, Some(280));

        // 同一アカウントのスマホ側レジャー（指定時間内 6 件 / アンフォロー 2 件 / 実フォロー 156）をマージ
        let today = local_today_ymd();
        let now = now_unix_secs();
        let mut remote = FollowSyncLedger::default();
        let mut remote_acc = AccountFollowLedger {
            date: today.clone(),
            sns_following: Some(156),
            sns_followers: Some(290),
            sns_updated_at: now + 10,
            ..Default::default()
        };
        remote_acc.devices.insert(
            "and-phone01".to_string(),
            DeviceFollowEntry {
                today: 6,
                total: 6,
                unfollow_today: 2,
                unfollow_total: 2,
                follow_events: vec![now - 120, now - 100, now - 80, now - 60, now - 40, now - 20],
                unfollow_events: vec![now - 50, now - 10],
                updated_at: now + 10,
                ..Default::default()
            },
        );
        remote
            .accounts
            .insert("instagram:darksan560".to_string(), remote_acc);

        assert!(store.merge_follow_ledger(&remote));
        let merged = store.get_instance(&ig.instance_id).unwrap();
        assert_eq!(merged.follow_count_today, 10);
        assert_eq!(merged.unfollow_count_today, 2);
        assert_eq!(merged.sns_following_count, Some(156));
        assert_eq!(merged.sns_followers_count, Some(290));

        // PC 側からアンフォロー +1 / -1 / リセットも CRDT 合算値に対して正しく動く
        let uf_inc = store.adjust_unfollow_count(&ig.instance_id, 1).unwrap();
        assert_eq!(uf_inc.unfollow_count_today, 3);
        let uf_dec = store.adjust_unfollow_count(&ig.instance_id, -1).unwrap();
        assert_eq!(uf_dec.unfollow_count_today, 2);
        let uf_rst = store.reset_unfollow_count(&ig.instance_id, false).unwrap();
        assert_eq!(uf_rst.unfollow_count_today, 0);

        // PC 側から -1 調整しても合算値から正しく減算される
        let dec = store.adjust_follow_count(&ig.instance_id, -1).unwrap();
        assert_eq!(dec.follow_count_today, 9);

        // リセットは指定時間内カウントを 0 にする
        let rst = store.reset_follow_count(&ig.instance_id, false).unwrap();
        assert_eq!(rst.follow_count_today, 0);

        // 再読み込みしてもレジャー・実数・ハンドルが維持される
        let reloaded = ConfigStore::new(config_path.clone());
        let persisted = reloaded.get_instance(&ig.instance_id).unwrap();
        assert_eq!(persisted.detected_handle.as_deref(), Some("darksan560"));
        assert_eq!(persisted.follow_count_today, 0);
        assert_eq!(persisted.sns_following_count, Some(156));

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn reset_does_not_overwrite_remote_device_concurrent_updates() {
        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-reset-crdt-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        let mut store = ConfigStore::new(config_path.clone());
        let ig = store
            .get_instances()
            .into_iter()
            .find(|i| i.service_id == "instagram")
            .unwrap();
        let today = local_today_ymd();
        let now = now_unix_secs();

        let _ = store.record_account_identity(&ig.instance_id, "alice", None, None);

        // Initial synced state from Android at t = now - 60
        let t0 = now.saturating_sub(60);
        let mut initial_remote = FollowSyncLedger::default();
        let mut acc1 = AccountFollowLedger {
            date: today.clone(),
            ..Default::default()
        };
        acc1.devices.insert(
            "and-phone".to_string(),
            DeviceFollowEntry {
                today: 5,
                total: 5,
                follow_events: vec![t0 - 20, t0 - 15, t0 - 10, t0 - 5, t0],
                updated_at: t0,
                ..Default::default()
            },
        );
        initial_remote
            .accounts
            .insert("instagram:alice".to_string(), acc1);
        store.merge_follow_ledger(&initial_remote);

        // PC resets follow count (must NOT bump and-phone's updated_at!)
        let after_reset = store.reset_follow_count(&ig.instance_id, false).unwrap();
        assert_eq!(after_reset.follow_count_today, 0);
        let pc_ledger = store.get_follow_ledger();
        let and_in_pc = pc_ledger
            .accounts
            .get("instagram:alice")
            .unwrap()
            .devices
            .get("and-phone")
            .unwrap();
        assert_eq!(and_in_pc.updated_at, t0);

        // Meanwhile Android recorded +3 newer follows (after reset) and +4 unfollows
        let t1 = now.saturating_add(5);
        let mut android_newer = FollowSyncLedger::default();
        let mut acc2 = AccountFollowLedger {
            date: today.clone(),
            ..Default::default()
        };
        acc2.devices.insert(
            "and-phone".to_string(),
            DeviceFollowEntry {
                today: 8,
                total: 8,
                unfollow_today: 4,
                unfollow_total: 4,
                follow_events: vec![t0 - 20, t0 - 15, t0 - 10, t0 - 5, t0, t1, t1 + 1, t1 + 2],
                unfollow_events: vec![t0 + 1, t0 + 2, t0 + 3, t0 + 4],
                updated_at: t1 + 2,
                ..Default::default()
            },
        );
        android_newer
            .accounts
            .insert("instagram:alice".to_string(), acc2);

        // Merge: Android's post-reset follows (+3) & unfollows (+4) MUST survive while pre-reset 5 stay cleared!
        store.merge_follow_ledger(&android_newer);
        let merged = store.get_instance(&ig.instance_id).unwrap();
        assert_eq!(merged.follow_count_today, 3);
        assert_eq!(merged.unfollow_count_today, 4);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn corrupt_config_is_backed_up_and_not_silently_overwritten() {
        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-corrupt-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("omni-sns-config.json");
        let corrupt_payload = "{ broken json :::";
        fs::write(&config_path, corrupt_payload).unwrap();

        let store = ConfigStore::new(config_path.clone());
        assert!(!store.get_instances().is_empty());

        // Original corrupt file was NOT silently overwritten and a backup was created
        assert_eq!(fs::read_to_string(&config_path).unwrap(), corrupt_payload);
        let has_backup = fs::read_dir(&tmp_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("omni-sns-config.corrupt-")
            });
        assert!(has_backup);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn clearing_handle_prevents_contaminating_next_account_and_deduplicates_reserved_ids() {
        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-handle-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("omni-sns-config.json");
        fs::write(
            &config_path,
            r#"{
                "version": 1,
                "instances": [
                    {"instanceId": "gmail", "serviceId": "instagram", "name": "IG1", "url": "https://www.instagram.com/"},
                    {"instanceId": "dup-id", "serviceId": "instagram", "name": "IG2", "url": "https://www.instagram.com/"},
                    {"instanceId": "dup-id", "serviceId": "instagram", "name": "IG3", "url": "https://www.instagram.com/"}
                ]
            }"#,
        )
        .unwrap();

        let mut store = ConfigStore::new(config_path.clone());
        let instances = store.get_instances();
        assert_eq!(instances.len(), 3);
        let unique_ids: std::collections::HashSet<&str> =
            instances.iter().map(|i| i.instance_id.as_str()).collect();
        assert_eq!(unique_ids.len(), 3);
        assert!(!unique_ids.contains("gmail"));

        let ig_id = instances[0].instance_id.clone();
        let _ = store.record_account_identity(&ig_id, "alice", Some(100), Some(200));
        let _ = store.adjust_follow_count(&ig_id, 5).unwrap();
        assert_eq!(store.get_instance(&ig_id).unwrap().follow_count_total, 5);

        // Clear @alice and bind @bob -> @bob must NOT inherit @alice's counts or SNS stats
        let (cleared, _) = store.set_instance_handle(&ig_id, "").unwrap();
        assert_eq!(cleared.detected_handle, None);
        assert_eq!(cleared.follow_count_total, 0);
        assert_eq!(cleared.sns_following_count, None);

        let (bob, _) = store.set_instance_handle(&ig_id, "bob").unwrap();
        assert_eq!(bob.detected_handle.as_deref(), Some("bob"));
        assert_eq!(bob.follow_count_total, 0);
        assert_eq!(bob.sns_following_count, None);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_config_is_not_silently_overwritten_on_persist() {
        use std::os::unix::fs::PermissionsExt;

        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-unreadable-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("omni-sns-config.json");
        let original_content = r#"{"version":1,"settings":{"followSync":{"githubToken":"ghp_keepme"}}}"#;
        fs::write(&config_path, original_content).unwrap();

        // Simulate unreadable file (locked / inaccessible during startup)
        fs::set_permissions(&config_path, fs::Permissions::from_mode(0o000)).unwrap();

        let store = ConfigStore::new(config_path.clone());
        assert!(store.preserve_existing_on_disk.load(Ordering::SeqCst));
        // Even when flush() runs while unreadable, existing file must not be replaced
        store.flush();

        // Restore read permission: original content must remain completely intact
        fs::set_permissions(&config_path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(fs::read_to_string(&config_path).unwrap(), original_content);

        // Once readable again, flush() creates an .unreadable-*.bak backup before saving
        store.flush();
        let has_backup = fs::read_dir(&tmp_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("omni-sns-config.unreadable-")
            });
        assert!(has_backup);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn remove_instance_archives_login_memory_and_restores_same_profile_id() {
        let tmp_dir = std::env::temp_dir().join(format!("omnisns-archive-test-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        let mut store = ConfigStore::new(config_path.clone());
        let added = store
            .add_instance(AddInstancePayload {
                service_id: "instagram".to_string(),
                name: "Instagram".to_string(),
                account_label: Some("サブ垢".to_string()),
                category: "major-sns".to_string(),
                url: "https://www.instagram.com/direct/inbox/".to_string(),
                color: "#E1306C".to_string(),
                badge: "IG".to_string(),
                ua_mode: "desktop".to_string(),
            })
            .unwrap();
        let saved_id = added.instance_id.clone();

        // タブ削除してもログイン記憶として archived_instances に残る
        assert!(store.remove_instance(&saved_id));
        assert!(store.get_instance(&saved_id).is_none());
        let cfg_after_rm = store.get_config();
        assert_eq!(cfg_after_rm.archived_instances.len(), 1);
        assert_eq!(cfg_after_rm.archived_instances[0].instance.instance_id, saved_id);
        assert_eq!(
            cfg_after_rm.archived_instances[0].instance.account_label.as_deref(),
            Some("サブ垢")
        );

        // 再起動（再読み込み）してもログイン記憶が保持される
        let mut reloaded = ConfigStore::new(config_path.clone());
        assert_eq!(reloaded.get_config().archived_instances.len(), 1);
        assert_eq!(
            reloaded.get_config().archived_instances[0].instance.instance_id,
            saved_id
        );

        // 復元すると同一 instance_id（＝同一プロファイル）のままアクティブ復帰しアーカイブから消える
        let restored = reloaded.restore_archived_instance(&saved_id).unwrap();
        assert_eq!(restored.instance_id, saved_id);
        assert_eq!(restored.account_label.as_deref(), Some("サブ垢"));
        assert!(reloaded.get_config().archived_instances.is_empty());
        assert_eq!(
            reloaded.get_settings().active_instance_id.as_deref(),
            Some(saved_id.as_str())
        );

        // 再度削除してからリネーム・完全削除（purge）できる
        assert!(reloaded.remove_instance(&saved_id));
        assert_eq!(reloaded.get_config().archived_instances.len(), 1);
        let renamed = reloaded
            .rename_archived_instance(&saved_id, "仕事用メイン")
            .unwrap();
        assert_eq!(renamed.account_label.as_deref(), Some("仕事用メイン"));
        assert!(reloaded.purge_archived_instance(&saved_id).is_some());
        assert!(reloaded.get_config().archived_instances.is_empty());

        // カタログ並び順の永続化と重複除去
        reloaded.update_settings(UpdateSettingsPatch {
            catalog_order: Some(vec![
                "threads".to_string(),
                "instagram".to_string(),
                "threads".to_string(),
            ]),
            ..Default::default()
        });
        let reloaded_order = ConfigStore::new(config_path.clone());
        assert_eq!(
            reloaded_order.get_settings().catalog_order,
            vec!["threads".to_string(), "instagram".to_string()]
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn viewport_bottom_inset_defaults_clamps_and_persists() {
        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-inset-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        let mut store = ConfigStore::new(config_path.clone());
        assert_eq!(store.get_settings().viewport_bottom_inset, DEFAULT_VIEWPORT_BOTTOM_INSET);

        store.update_settings(UpdateSettingsPatch {
            viewport_bottom_inset: Some(999),
            ..Default::default()
        });
        assert_eq!(store.get_settings().viewport_bottom_inset, MAX_VIEWPORT_BOTTOM_INSET);

        store.update_settings(UpdateSettingsPatch {
            viewport_bottom_inset: Some(64),
            ..Default::default()
        });
        let reloaded = ConfigStore::new(config_path);
        assert_eq!(reloaded.get_settings().viewport_bottom_inset, 64);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn account_filter_settings_sanitizes_and_persists() {
        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-af-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        let mut store = ConfigStore::new(config_path.clone());
        let initial = store.get_settings().account_filter;
        assert!(!initial.is_active());

        // 条件が空（または廃止済みの following_greater_than_followers のみ）のまま enabled=true にしても is_active() は false
        let empty_enabled = AccountFilterSettings {
            enabled: true,
            following_greater_than_followers: true,
            ..Default::default()
        }
        .sanitized();
        assert!(!empty_enabled.is_active());
        assert!(!empty_enabled.following_greater_than_followers);

        // 逆転した min/max は自動スワップされ、永続化後も復元される（following_greater_than_followers は無効化）
        store.update_settings(UpdateSettingsPatch {
            account_filter: Some(AccountFilterSettings {
                enabled: true,
                min_following: Some(500),
                max_following: Some(100),
                min_followers: Some(50),
                max_followers: None,
                min_oneway_hours: Some(72),
                max_oneway_hours: Some(24),
                following_greater_than_followers: true,
            }),
            ..Default::default()
        });
        let saved = store.get_settings().account_filter;
        assert!(saved.is_active());
        assert_eq!(saved.min_following, Some(100));
        assert_eq!(saved.max_following, Some(500));
        assert_eq!(saved.min_followers, Some(50));
        assert_eq!(saved.min_oneway_hours, Some(24));
        assert_eq!(saved.max_oneway_hours, Some(72));
        assert!(!saved.following_greater_than_followers);

        let js_payload = saved.to_js_payload();
        assert_eq!(js_payload["enabled"], serde_json::json!(true));
        assert_eq!(js_payload["minFollowing"], serde_json::json!(100));
        assert_eq!(js_payload["maxFollowing"], serde_json::json!(500));
        assert_eq!(js_payload["minFollowers"], serde_json::json!(50));
        assert_eq!(js_payload["minOnewayHours"], serde_json::json!(24));
        assert_eq!(js_payload["maxOnewayHours"], serde_json::json!(72));
        assert_eq!(
            js_payload["followingGreaterThanFollowers"],
            serde_json::json!(false)
        );

        let reloaded = ConfigStore::new(config_path);
        assert_eq!(reloaded.get_settings().account_filter, saved);

        // 片思い期間単独の条件でも is_active() が true になり、上限クランプも効く
        let oneway_only = AccountFilterSettings {
            enabled: true,
            min_oneway_hours: Some(24),
            max_oneway_hours: Some(999_999),
            ..Default::default()
        }
        .sanitized();
        assert!(oneway_only.is_active());
        assert_eq!(oneway_only.min_oneway_hours, Some(24));
        assert_eq!(oneway_only.max_oneway_hours, Some(100_000));

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn header_account_scope_and_cross_sns_reorder_persist() {
        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-scope-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        let mut store = ConfigStore::new(config_path.clone());
        assert_eq!(store.get_settings().header_account_scope, "all");

        store.update_settings(UpdateSettingsPatch {
            header_account_scope: Some("service".to_string()),
            ..Default::default()
        });
        assert_eq!(store.get_settings().header_account_scope, "service");

        // 不正値は 'all' にフォールバック
        store.update_settings(UpdateSettingsPatch {
            header_account_scope: Some("invalid".to_string()),
            ..Default::default()
        });
        assert_eq!(store.get_settings().header_account_scope, "all");

        // SNSをまたいだ自由な並び順（Instagram -> Bluesky -> Instagram2）も永続化される
        let ig2 = store
            .add_instance(AddInstancePayload {
                service_id: "instagram".to_string(),
                name: "Instagram".to_string(),
                account_label: Some("サブ垢".to_string()),
                category: "major-sns".to_string(),
                url: "https://www.instagram.com/direct/inbox/".to_string(),
                color: "#E1306C".to_string(),
                badge: "IG".to_string(),
                ua_mode: "desktop".to_string(),
            })
            .unwrap();
        store.reorder_instances(&[
            "svc-instagram-default".to_string(),
            "svc-bluesky-default".to_string(),
            ig2.instance_id.clone(),
        ]);

        let reloaded = ConfigStore::new(config_path);
        assert_eq!(reloaded.get_settings().header_account_scope, "all");
        let ids: Vec<String> = reloaded
            .get_instances()
            .into_iter()
            .take(3)
            .map(|i| i.instance_id)
            .collect();
        assert_eq!(
            ids,
            vec![
                "svc-instagram-default".to_string(),
                "svc-bluesky-default".to_string(),
                ig2.instance_id,
            ]
        );

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn share_follow_history_setting_ipc_config_and_noop_sync_status() {
        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-fhist-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        let mut store = ConfigStore::new(config_path.clone());
        assert!(store.get_settings().share_follow_history_across_accounts);

        store.update_settings(UpdateSettingsPatch {
            share_follow_history_across_accounts: Some(false),
            ..Default::default()
        });
        assert!(!store.get_settings().share_follow_history_across_accounts);

        let reloaded = ConfigStore::new(config_path);
        assert!(!reloaded.get_settings().share_follow_history_across_accounts);

        // get_config_for_ipc omits follow_ledger in JSON payload
        let ipc_cfg = store.get_config_for_ipc();
        let serialized = serde_json::to_string(&ipc_cfg).unwrap();
        assert!(!serialized.contains("followLedger"));

        // set_follow_sync_status_with_persist skips disk write when gistId & status are unchanged
        let (_, changed1) = store.set_follow_sync_status_with_persist(
            Some("abc123def456".to_string()),
            "クラウド同期完了".to_string(),
            Some(1_700_000_000),
            false,
        );
        assert!(changed1);
        let (_, changed2) = store.set_follow_sync_status_with_persist(
            Some("abc123def456".to_string()),
            "クラウド同期完了".to_string(),
            Some(1_700_000_060),
            false,
        );
        assert!(!changed2);

        let _ = fs::remove_dir_all(&tmp_dir);
    }

    #[test]
    fn ledger_backed_restart_and_archive_restore_preserve_real_reset_times_without_fabricating_events()
    {
        let tmp_dir =
            std::env::temp_dir().join(format!("omnisns-rust-reset-persist-{}", next_short_hex_id()));
        fs::create_dir_all(&tmp_dir).unwrap();
        let config_path = tmp_dir.join("config.json");

        let today = local_today_ymd();
        let now = now_unix_secs();
        let t_old = now - 5 * 3600;
        let t_new = now - 1800;
        let window_secs = DEFAULT_FOLLOW_WINDOW_HOURS as u64 * 3600;

        // 1. 旧バージョン(v1.8.11以前)で空配列が省略された、または起動時刻で汚染された設定ファイルを模擬
        let poisoned_json = format!(
            r##"{{
                "version": 1,
                "settings": {{
                    "theme": "dark",
                    "minimizeToTray": false,
                    "sidebarWidth": 248,
                    "activeInstanceId": "svc-instagram-default",
                    "followWindowHours": 24
                }},
                "instances": [
                    {{
                        "instanceId": "svc-instagram-default",
                        "serviceId": "instagram",
                        "name": "Instagram",
                        "accountLabel": "@alice",
                        "category": "major-sns",
                        "url": "https://www.instagram.com/direct/inbox/",
                        "color": "#E1306C",
                        "badge": "IG",
                        "uaMode": "desktop",
                        "muted": false,
                        "zoomFactor": 1.0,
                        "notificationsEnabled": true,
                        "order": 0,
                        "followCountToday": 2,
                        "followCountTotal": 2,
                        "followCountDate": "{today}",
                        "followEvents": [{now}, {now}],
                        "detectedHandle": "alice"
                    }}
                ],
                "followLedger": {{
                    "version": 1,
                    "accounts": {{
                        "instagram:alice": {{
                            "date": "{today}",
                            "devices": {{
                                "win-dev1": {{
                                    "today": 2,
                                    "total": 2,
                                    "followEvents": [{t_old}, {t_new}],
                                    "updatedAt": {t_new}
                                }}
                            }}
                        }}
                    }}
                }}
            }}"##
        );
        fs::write(&config_path, poisoned_json).unwrap();

        // 起動時に汚染イベントが自動浄化され、レジャーの実イベント時刻から正確なリセット予定が算出される
        let mut store = ConfigStore::new(config_path.clone());
        let ig = store.get_instance("svc-instagram-default").unwrap();
        assert_eq!(ig.follow_count_today, 2);
        assert!(ig.follow_events.is_empty());
        assert_eq!(ig.follow_next_reset_at, Some(t_old + window_secs));
        assert_eq!(ig.follow_full_reset_at, Some(t_new + window_secs));

        // 再起動しても空配列が [] として保存され、起動時刻の偽イベントを生成しない
        let reloaded = ConfigStore::new(config_path.clone());
        let ig2 = reloaded.get_instance("svc-instagram-default").unwrap();
        assert_eq!(ig2.follow_count_today, 2);
        assert!(ig2.follow_events.is_empty());
        assert_eq!(ig2.follow_next_reset_at, Some(t_old + window_secs));
        assert_eq!(ig2.follow_full_reset_at, Some(t_new + window_secs));

        // 2. アーカイブ後に他端末で新規フォローが同期されてから復元しても、最新カウントとリセット予定が投影される
        assert!(store.remove_instance("svc-instagram-default"));
        let t_remote = now - 120;
        let mut remote = FollowSyncLedger::default();
        let mut remote_acc = AccountFollowLedger {
            date: today,
            ..Default::default()
        };
        remote_acc.devices.insert(
            "and-dev2".to_string(),
            DeviceFollowEntry {
                today: 1,
                total: 1,
                follow_events: vec![t_remote],
                updated_at: t_remote,
                ..Default::default()
            },
        );
        remote
            .accounts
            .insert("instagram:alice".to_string(), remote_acc);
        assert!(store.merge_follow_ledger(&remote));

        let restored = store
            .restore_archived_instance("svc-instagram-default")
            .unwrap();
        assert_eq!(restored.follow_count_today, 3);
        assert!(restored.follow_events.is_empty());
        assert_eq!(restored.follow_next_reset_at, Some(t_old + window_secs));
        assert_eq!(restored.follow_full_reset_at, Some(t_remote + window_secs));

        let _ = fs::remove_dir_all(&tmp_dir);
    }
}
