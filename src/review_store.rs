//! Review drafts kept between runs: what was typed in the conversation composer, half-written
//! line remarks and remarks held back for the verdict, per review, for a week. The Vue app kept
//! them in localStorage (`gitnoob.review-drafts`); this keeps the same shape in
//! `review-drafts.json` next to `config.json`. OWNER: core agent.
use gitnoob_core::forge::PendingComment;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;

/// A week, in milliseconds: a review started on a Friday is still a review on Monday.
const TTL_MS: i64 = 7 * 24 * 60 * 60 * 1000;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct KeptDrafts {
    /// When it was kept, milliseconds since the epoch.
    pub at: i64,
    #[serde(default)]
    pub talk: String,
    /// `path\0side\0line` → text.
    #[serde(default)]
    pub lines: HashMap<String, String>,
    #[serde(default)]
    pub pending: Vec<PendingComment>,
}

fn file() -> PathBuf {
    let dir = std::env::var_os("GITNOOB_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(crate::state::config_dir);
    dir.join("review-drafts.json")
}

fn now_ms() -> i64 {
    crate::review_model::now_secs() * 1000
}

fn read_all() -> HashMap<String, KeptDrafts> {
    std::fs::read_to_string(file()).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
}

/// What was kept for this review, when it was kept recently enough.
pub fn recall(id: &str) -> Option<KeptDrafts> {
    read_all().remove(id).filter(|k| now_ms() - k.at < TTL_MS)
}

/// Keeps (or, when empty, forgets) this review's drafts, sweeping expired ones on the way.
pub fn keep(id: &str, kept: KeptDrafts) {
    let now = now_ms();
    let mut all: HashMap<String, KeptDrafts> = read_all().into_iter().filter(|(_, k)| now - k.at < TTL_MS).collect();
    if kept.talk.trim().is_empty() && kept.lines.values().all(|l| l.trim().is_empty()) && kept.pending.is_empty() {
        all.remove(id);
    } else {
        all.insert(id.to_string(), kept);
    }
    if let Ok(text) = serde_json::to_string(&all) {
        let _ = std::fs::write(file(), text);
    }
}
