//! Privacy-preserving local usage counters (numeric metrics only; zero typed text stored).
use crate::diag_log::{Cause, Store};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(default)]
pub struct LocalStats {
    pub version: u32,
    pub conversions: u64,
    pub commits: u64,
    pub ai_reranks: u64,
    pub total_response_us: u64,
    pub response_samples: u64,
    pub ai_total_us: u64,
    pub ai_samples: u64,
    pub last_updated_unix: u64,
}

impl Default for LocalStats {
    fn default() -> Self {
        Self {
            version: 1,
            conversions: 0,
            commits: 0,
            ai_reranks: 0,
            total_response_us: 0,
            response_samples: 0,
            ai_total_us: 0,
            ai_samples: 0,
            last_updated_unix: 0,
        }
    }
}

impl LocalStats {
    pub fn avg_response_ms(&self) -> f64 {
        if self.response_samples == 0 {
            0.0
        } else {
            (self.total_response_us as f64 / self.response_samples as f64) / 1000.0
        }
    }

    pub fn avg_ai_ms(&self) -> f64 {
        if self.ai_samples == 0 {
            0.0
        } else {
            (self.ai_total_us as f64 / self.ai_samples as f64) / 1000.0
        }
    }
}

pub fn stats_path_for(config_path: &Path) -> PathBuf {
    config_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("stats.json")
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn load_stats(path: &Path) -> LocalStats {
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| serde_json::from_str::<LocalStats>(&raw).ok())
        .map(|mut s| {
            if s.version == 0 {
                s.version = 1;
            }
            s
        })
        .unwrap_or_default()
}

pub fn save_stats(path: &Path, stats: &LocalStats) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .inspect_err(|e| Store::Stats.io_failed(e))
            .map_err(|e| format!("failed to create stats dir: {e}"))?;
    }
    let body = serde_json::to_string_pretty(stats)
        .inspect_err(|_| Store::Stats.write_failed(Cause::Serialization))
        .map_err(|e| format!("failed to serialize stats: {e}"))?;
    let tmp = path.with_extension(format!("json.tmp.{}", std::process::id()));
    fs::write(&tmp, format!("{body}\n"))
        .inspect_err(|e| Store::Stats.io_failed(e))
        .map_err(|e| format!("failed to write stats: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    #[cfg(windows)]
    {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)
        .inspect_err(|e| Store::Stats.io_failed(e))
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            format!("failed to replace stats file: {e}")
        })
}

pub fn reset_stats_file(path: &Path) -> Result<LocalStats, String> {
    let empty = LocalStats::default();
    save_stats(path, &empty)?;
    Ok(empty)
}

pub struct StatsTracker {
    path: Option<PathBuf>,
    last_mtime: Option<SystemTime>,
    stats: LocalStats,
    dirty: bool,
}

impl Default for StatsTracker {
    fn default() -> Self {
        Self::in_memory()
    }
}

impl StatsTracker {
    pub fn in_memory() -> Self {
        Self {
            path: None,
            last_mtime: None,
            stats: LocalStats::default(),
            dirty: false,
        }
    }

    pub fn with_path(path: PathBuf) -> Self {
        let stats = load_stats(&path);
        let last_mtime = fs::metadata(&path).ok().and_then(|m| m.modified().ok());
        Self {
            path: Some(path),
            last_mtime,
            stats,
            dirty: false,
        }
    }

    pub fn snapshot(&self) -> &LocalStats {
        &self.stats
    }

    pub fn reload_if_changed(&mut self) -> bool {
        let Some(path) = &self.path else {
            return false;
        };
        let meta = fs::metadata(path).ok();
        let mtime = meta.and_then(|m| m.modified().ok());
        if mtime == self.last_mtime {
            return false;
        }
        self.stats = if mtime.is_some() {
            load_stats(path)
        } else {
            LocalStats::default()
        };
        self.last_mtime = mtime;
        self.dirty = false;
        true
    }

    pub fn record_conversion(&mut self, response_us: Option<u64>) {
        self.reload_if_changed();
        self.stats.conversions = self.stats.conversions.saturating_add(1);
        if let Some(us) = response_us {
            self.stats.total_response_us = self.stats.total_response_us.saturating_add(us);
            self.stats.response_samples = self.stats.response_samples.saturating_add(1);
        }
        self.stats.last_updated_unix = now_unix();
        self.dirty = true;
    }

    pub fn record_response_sample(&mut self, response_us: u64) {
        self.reload_if_changed();
        self.stats.total_response_us = self.stats.total_response_us.saturating_add(response_us);
        self.stats.response_samples = self.stats.response_samples.saturating_add(1);
        self.stats.last_updated_unix = now_unix();
        self.dirty = true;
    }

    pub fn record_ai_rerank(&mut self, elapsed_us: u64, also_count_conversion: bool) {
        self.reload_if_changed();
        if also_count_conversion {
            self.stats.conversions = self.stats.conversions.saturating_add(1);
        }
        self.stats.ai_reranks = self.stats.ai_reranks.saturating_add(1);
        self.stats.ai_total_us = self.stats.ai_total_us.saturating_add(elapsed_us);
        self.stats.ai_samples = self.stats.ai_samples.saturating_add(1);
        self.stats.total_response_us = self.stats.total_response_us.saturating_add(elapsed_us);
        self.stats.response_samples = self.stats.response_samples.saturating_add(1);
        self.stats.last_updated_unix = now_unix();
        self.dirty = true;
    }

    pub fn record_commit(&mut self) {
        self.reload_if_changed();
        self.stats.commits = self.stats.commits.saturating_add(1);
        self.stats.last_updated_unix = now_unix();
        self.dirty = true;
    }

    pub fn flush_if_dirty(&mut self) -> bool {
        if !self.dirty {
            return true;
        }
        let Some(path) = &self.path else {
            self.dirty = false;
            return true;
        };
        if save_stats(path, &self.stats).is_ok() {
            self.last_mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
            self.dirty = false;
        }
        !self.dirty
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_store_only_numeric_counters_and_handle_reset() {
        let dir = std::env::temp_dir().join(format!("kaeru_stats_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("config.json");
        let path = stats_path_for(&cfg_path);

        let mut tracker = StatsTracker::with_path(path.clone());
        tracker.record_conversion(Some(2_000));
        tracker.record_ai_rerank(58_000, true);
        tracker.record_commit();
        tracker.flush_if_dirty();

        let raw = fs::read_to_string(&path).unwrap();
        let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
        let obj = val.as_object().unwrap();
        for (k, v) in obj {
            assert!(v.is_u64(), "stats key {k} must be numeric only, got {v}");
        }
        let loaded = load_stats(&path);
        assert_eq!(loaded.conversions, 2);
        assert_eq!(loaded.commits, 1);
        assert_eq!(loaded.ai_reranks, 1);
        assert_eq!(loaded.response_samples, 2);
        assert!((loaded.avg_response_ms() - 30.0).abs() < 1e-6);
        assert!((loaded.avg_ai_ms() - 58.0).abs() < 1e-6);

        // Simulate external reset (e.g., from Settings UI)
        std::thread::sleep(std::time::Duration::from_millis(20));
        reset_stats_file(&path).unwrap();
        assert!(tracker.reload_if_changed());
        assert_eq!(tracker.snapshot().conversions, 0);
        assert_eq!(tracker.snapshot().commits, 0);

        let _ = fs::remove_dir_all(&dir);
    }
}
