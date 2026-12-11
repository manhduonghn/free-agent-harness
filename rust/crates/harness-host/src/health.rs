//! Sức khoẻ model + rate limit, đọc/ghi `health.json`.
//!
//! Hợp đồng dữ liệu (version 1):
//! ```json
//! {
//!   "version": 1,
//!   "models": {"kilo|m:free": {"requests": 1, ...}},
//!   "providers": {"kilo": [1700000000.0]},
//!   "limits": {"kilo": {"requests": 200, "window_s": 3600.0, "per": "hour"}}
//! }
//! ```

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::json::{self, Json};

pub const BACKOFF_BASE_S: f64 = 5.0;
pub const BACKOFF_MAX_S: f64 = 300.0;
pub const MISSING_MODEL_COOLDOWN_S: f64 = 6.0 * 3600.0;
pub const AUTH_COOLDOWN_S: f64 = 3600.0;
pub const DEFAULT_429_COOLDOWN_S: f64 = 30.0;

#[derive(Clone, Debug, Default)]
pub struct ModelHealth {
    pub requests: u64,
    pub errors: u64,
    pub consecutive_failures: u64,
    pub latency_ema_s: f64,
    pub cooldown_until: f64,
    pub last_status: Option<i64>,
    pub last_error: Option<String>,
    pub updated: f64,
}

impl ModelHealth {
    pub fn error_rate(&self) -> f64 {
        if self.requests == 0 {
            0.0
        } else {
            self.errors as f64 / self.requests as f64
        }
    }
}

#[derive(Clone, Debug)]
pub struct RateLimit {
    pub requests: u64,
    pub window_s: f64,
    pub per: String,
    pub daily: u64,
}

#[derive(Clone, Debug)]
pub struct SnapshotRow {
    pub provider: String,
    pub model: String,
    pub health: ModelHealth,
    pub cooldown_left_s: f64,
}

pub struct HealthStore {
    path: Option<PathBuf>,
    pub models: BTreeMap<String, ModelHealth>,
    pub providers: BTreeMap<String, Vec<f64>>,
    pub limits: BTreeMap<String, RateLimit>,
}

impl HealthStore {
    pub fn new(path: Option<PathBuf>) -> Self {
        let mut store = Self {
            path,
            models: BTreeMap::new(),
            providers: BTreeMap::new(),
            limits: BTreeMap::new(),
        };
        store.load();
        store
    }

    pub fn key(provider: &str, model: &str) -> String {
        format!("{provider}|{model}")
    }

    fn load(&mut self) {
        let Some(path) = &self.path else {
            return;
        };
        let Ok(text) = fs::read_to_string(path) else {
            return;
        };
        let Ok(root) = json::parse(&text) else {
            return;
        };
        if let Some(models) = root.get("models").and_then(Json::as_obj) {
            for (key, raw) in models {
                let Some(fields) = raw.as_obj() else {
                    continue;
                };
                let read_f64 = |name: &str| {
                    fields
                        .get(name)
                        .and_then(Json::as_f64)
                        .unwrap_or_default()
                };
                let read_u64 = |name: &str| {
                    fields
                        .get(name)
                        .and_then(Json::as_u64)
                        .unwrap_or_default()
                };
                self.models.insert(
                    key.clone(),
                    ModelHealth {
                        requests: read_u64("requests"),
                        errors: read_u64("errors"),
                        consecutive_failures: read_u64("consecutive_failures"),
                        latency_ema_s: read_f64("latency_ema_s"),
                        cooldown_until: read_f64("cooldown_until"),
                        last_status: fields.get("last_status").and_then(Json::as_i64),
                        last_error: fields
                            .get("last_error")
                            .and_then(Json::as_str)
                            .map(str::to_string),
                        updated: read_f64("updated"),
                    },
                );
            }
        }
        if let Some(providers) = root.get("providers").and_then(Json::as_obj) {
            for (provider, raw) in providers {
                if let Some(stamps) = raw.as_arr() {
                    self.providers.insert(
                        provider.clone(),
                        stamps.iter().filter_map(Json::as_f64).collect(),
                    );
                }
            }
        }
        if let Some(limits) = root.get("limits").and_then(Json::as_obj) {
            for (provider, raw) in limits {
                let Some(fields) = raw.as_obj() else {
                    continue;
                };
                let requests = fields
                    .get("requests")
                    .and_then(Json::as_u64)
                    .unwrap_or_default();
                if requests == 0 {
                    continue;
                }
                self.limits.insert(
                    provider.clone(),
                    RateLimit {
                        requests,
                        window_s: fields
                            .get("window_s")
                            .and_then(Json::as_f64)
                            .unwrap_or(3600.0),
                        per: fields
                            .get("per")
                            .and_then(Json::as_str)
                            .unwrap_or("hour")
                            .to_string(),
                        daily: fields
                            .get("daily")
                            .and_then(Json::as_u64)
                            .unwrap_or(0),
                    },
                );
            }
        }
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let mut models = BTreeMap::new();
        for (key, rec) in &self.models {
            let mut row = BTreeMap::new();
            row.insert("requests".into(), Json::Num(rec.requests as f64));
            row.insert("errors".into(), Json::Num(rec.errors as f64));
            row.insert(
                "consecutive_failures".into(),
                Json::Num(rec.consecutive_failures as f64),
            );
            row.insert("latency_ema_s".into(), Json::Num(rec.latency_ema_s));
            row.insert("cooldown_until".into(), Json::Num(rec.cooldown_until));
            row.insert(
                "last_status".into(),
                rec.last_status.map(|s| Json::Num(s as f64)).unwrap_or(Json::Null),
            );
            row.insert(
                "last_error".into(),
                rec.last_error
                    .clone()
                    .map(Json::Str)
                    .unwrap_or(Json::Null),
            );
            row.insert("updated".into(), Json::Num(rec.updated));
            models.insert(key.clone(), Json::Obj(row));
        }
        let mut providers = BTreeMap::new();
        for (provider, stamps) in &self.providers {
            providers.insert(
                provider.clone(),
                Json::Arr(stamps.iter().map(|stamp| Json::Num(*stamp)).collect()),
            );
        }
        let mut limits = BTreeMap::new();
        for (provider, limit) in &self.limits {
            let mut row = BTreeMap::new();
            row.insert("requests".into(), Json::Num(limit.requests as f64));
            row.insert("window_s".into(), Json::Num(limit.window_s));
            row.insert("per".into(), Json::Str(limit.per.clone()));
            if limit.daily > 0 {
                row.insert("daily".into(), Json::Num(limit.daily as f64));
            }
            limits.insert(provider.clone(), Json::Obj(row));
        }
        let payload = Json::Obj(BTreeMap::from([
            ("version".into(), Json::Num(1.0)),
            ("models".into(), Json::Obj(models)),
            ("providers".into(), Json::Obj(providers)),
            ("limits".into(), Json::Obj(limits)),
        ]));
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, json::stringify(&payload))?;
        fs::rename(tmp, path)
    }

    pub fn configure_provider(&mut self, provider: &str, requests: u64, per: &str, daily: u64) {
        if requests == 0 {
            return;
        }
        let window_s = match per {
            "second" => 1.0,
            "minute" => 60.0,
            "day" => 86_400.0,
            _ => 3600.0,
        };
        self.limits.insert(
            provider.to_string(),
            RateLimit {
                requests,
                window_s,
                per: per.to_string(),
                daily,
            },
        );
    }

    /// Trả 0 nếu còn suất, hoặc số giây phải chờ.
    pub fn reserve(&mut self, provider: &str) -> f64 {
        let now = now();
        let Some(limit) = self.limits.get(provider) else {
            return 0.0;
        };
        let window = limit.window_s;
        let capacity = limit.requests;
        let daily = limit.daily;
        let keep = if daily > 0 { window.max(86_400.0) } else { window };
        let stamps = self.providers.entry(provider.to_string()).or_default();
        stamps.retain(|stamp| *stamp > now - keep);
        if daily > 0 {
            let day_stamps: Vec<f64> = stamps
                .iter()
                .copied()
                .filter(|stamp| *stamp > now - 86_400.0)
                .collect();
            if day_stamps.len() as u64 >= daily {
                let oldest = day_stamps.iter().copied().fold(f64::INFINITY, f64::min);
                return (oldest + 86_400.0 - now).max(0.0);
            }
        }
        let window_stamps: Vec<f64> = stamps
            .iter()
            .copied()
            .filter(|stamp| *stamp > now - window)
            .collect();
        if (window_stamps.len() as u64) < capacity {
            stamps.push(now);
            return 0.0;
        }
        let oldest = window_stamps.iter().copied().fold(f64::INFINITY, f64::min);
        (oldest + window - now).max(0.0)
    }

    pub fn record_success(&mut self, provider: &str, model: &str, latency_s: f64) {
        let now = now();
        let rec = self
            .models
            .entry(Self::key(provider, model))
            .or_default();
        rec.requests += 1;
        rec.consecutive_failures = 0;
        rec.cooldown_until = 0.0;
        rec.last_status = None;
        rec.last_error = None;
        rec.updated = now;
        if latency_s >= 0.0 {
            let alpha = 0.3;
            rec.latency_ema_s = if rec.latency_ema_s <= 0.0 {
                latency_s
            } else {
                (1.0 - alpha) * rec.latency_ema_s + alpha * latency_s
            };
        }
    }

    /// Trả cooldown (giây) vừa áp dụng, cùng công thức .
    pub fn record_failure(
        &mut self,
        provider: &str,
        model: &str,
        status: Option<i64>,
        retryable: bool,
        retry_after_s: Option<f64>,
        message: Option<&str>,
    ) -> f64 {
        let now = now();
        let rec = self
            .models
            .entry(Self::key(provider, model))
            .or_default();
        rec.requests += 1;
        rec.errors += 1;
        rec.consecutive_failures += 1;
        rec.last_status = status;
        rec.last_error = message.map(|text| text.chars().take(500).collect());
        rec.updated = now;

        let cooldown = match status {
            Some(401) | Some(403) => AUTH_COOLDOWN_S,
            Some(404) | Some(410) => MISSING_MODEL_COOLDOWN_S,
            _ if retry_after_s.is_some() => retry_after_s.unwrap_or_default().max(0.0),
            Some(429) => DEFAULT_429_COOLDOWN_S,
            _ if retryable => (BACKOFF_BASE_S
                * 2f64.powi(rec.consecutive_failures.saturating_sub(1) as i32))
            .min(BACKOFF_MAX_S),
            _ => BACKOFF_MAX_S,
        };
        rec.cooldown_until = now + cooldown;
        cooldown
    }

    pub fn available(&self, provider: &str, model: &str) -> bool {
        self.cooldown_left(provider, model) <= 0.0
    }

    pub fn cooldown_left(&self, provider: &str, model: &str) -> f64 {
        self.models
            .get(&Self::key(provider, model))
            .map(|rec| (rec.cooldown_until - now()).max(0.0))
            .unwrap_or(0.0)
    }

    pub fn score(&self, provider: &str, model: &str) -> f64 {
        let Some(rec) = self.models.get(&Self::key(provider, model)) else {
            return 0.0;
        };
        if rec.requests == 0 {
            return 0.0;
        }
        let cooldown = self.cooldown_left(provider, model);
        rec.consecutive_failures as f64 * 120.0
            + rec.error_rate() * 40.0
            + rec.latency_ema_s * 0.5
            + if cooldown > 0.0 { 60.0 } else { 0.0 }
    }

    pub fn snapshot(&self) -> Vec<SnapshotRow> {
        self.models
            .iter()
            .map(|(key, rec)| {
                let (provider, model) = key
                    .split_once('|')
                    .map(|(provider, model)| (provider.to_string(), model.to_string()))
                    .unwrap_or_else(|| (key.clone(), String::new()));
                SnapshotRow {
                    provider,
                    model,
                    health: rec.clone(),
                    cooldown_left_s: (rec.cooldown_until - now()).max(0.0),
                }
            })
            .collect()
    }

    pub fn reset(&mut self, provider: Option<&str>) -> usize {
        match provider {
            None => {
                let removed = self.models.len() + self.providers.len();
                self.models.clear();
                self.providers.clear();
                removed
            }
            Some(provider) => {
                let keys: Vec<String> = self
                    .models
                    .keys()
                    .filter(|key| key.starts_with(&format!("{provider}|")))
                    .cloned()
                    .collect();
                for key in &keys {
                    self.models.remove(key);
                }
                self.providers.remove(provider);
                keys.len()
            }
        }
    }
}

pub fn now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> HealthStore {
        HealthStore::new(None)
    }

    #[test]
    fn backoff_doubles() {
        let mut store = store();
        assert_eq!(
            store.record_failure("kilo", "m:free", Some(500), true, None, None),
            BACKOFF_BASE_S
        );
        assert_eq!(
            store.record_failure("kilo", "m:free", Some(500), true, None, None),
            BACKOFF_BASE_S * 2.0
        );
        assert!(!store.available("kilo", "m:free"));
    }

    #[test]
    fn retry_after_wins() {
        let mut store = store();
        assert_eq!(
            store.record_failure("kilo", "m:free", Some(429), true, Some(12.0), None),
            12.0
        );
        assert_eq!(
            store.record_failure("kilo", "m:free", Some(404), true, None, None),
            MISSING_MODEL_COOLDOWN_S
        );
    }

    #[test]
    fn rate_limit_window() {
        let mut store = store();
        store.configure_provider("kilo", 2, "hour", 0);
        assert_eq!(store.reserve("kilo"), 0.0);
        assert_eq!(store.reserve("kilo"), 0.0);
        assert!(store.reserve("kilo") > 3_500.0);
    }

    #[test]
    fn rate_limit_daily_quota() {
        let mut store = store();
        store.configure_provider("openrouter", 1_000, "minute", 2);
        assert_eq!(store.reserve("openrouter"), 0.0);
        assert_eq!(store.reserve("openrouter"), 0.0);
        assert!(store.reserve("openrouter") > 86_000.0);
        store
            .providers
            .get_mut("openrouter")
            .expect("provider vừa reserve")
            .clear();
        assert_eq!(store.reserve("openrouter"), 0.0);
    }

    #[test]
    fn healthy_model_scores_better() {
        let mut store = store();
        store.record_failure("kilo", "bad:free", Some(500), true, None, None);
        store.record_success("kilo", "good:free", 1.0);
        assert!(store.score("kilo", "good:free") < store.score("kilo", "bad:free"));
    }

    #[test]
    fn persistence_roundtrip() {
        let dir = std::env::temp_dir().join(format!(
            "harness-rust-health-{}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("health.json");
        let mut store = HealthStore::new(Some(path.clone()));
        store.record_failure("kilo", "m:free", Some(429), true, Some(30.0), Some("429"));
        store.configure_provider("kilo", 200, "hour", 0);
        store.reserve("kilo");
        store.save().unwrap();

        let loaded = HealthStore::new(Some(path));
        assert_eq!(loaded.models.len(), 1);
        assert_eq!(loaded.limits.get("kilo").unwrap().requests, 200);
        assert!(!loaded.available("kilo", "m:free"));
        let _ = fs::remove_dir_all(&dir);
    }
}
