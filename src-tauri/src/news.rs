//! News for players (KOLHOZ `scripts/release-news.sh`): `/launcher/news.json`, signed like the pack, says what changed
//! in the launcher and on the server. The launcher opens a window with the items not read on this computer yet
//! (`news_seen.json`); an item about a launcher version waits until this launcher is that version.

use crate::{config, update};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;

const KIND: &str = "wcraft-news";

#[derive(Deserialize)]
struct Feed {
    items: Vec<Item>,
}

#[derive(Deserialize, Serialize, Clone)]
pub struct Item {
    pub id: String,
    /// Unix seconds.
    pub date: u64,
    pub title: String,
    /// Plain text: paragraphs split by a blank line, a line starting with `- ` is a list item.
    #[serde(default)]
    pub body: String,
    /// The launcher version the item is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launcher: Option<String>,
    /// Not read on this computer yet; the launcher sets it.
    #[serde(default)]
    pub unread: bool,
}

/// The published news for this launcher, newest first.
pub fn get() -> Result<Vec<Item>, String> {
    let feed: Feed = update::fetch_signed(&update::agent(), "/launcher/news.json", KIND)?;
    Ok(mark(feed.items, seen(), env!("CARGO_PKG_VERSION")))
}

/// Remembers these items as read.
pub fn mark_seen(ids: Vec<String>) -> Result<(), String> {
    let mut seen = seen().unwrap_or_default();
    seen.extend(ids);
    let json = serde_json::to_vec(&seen).map_err(|e| e.to_string())?;
    fs::write(config::data_dir().join("news_seen.json"), json).map_err(|e| e.to_string())
}

fn seen() -> Option<BTreeSet<String>> {
    fs::read(config::data_dir().join("news_seen.json")).ok().and_then(|b| serde_json::from_slice(&b).ok())
}

/// Drops the items about a newer launcher than `version` and marks the unread ones. Nothing read yet (a new player,
/// or the first launcher with news): only the newest is unread, not the whole history.
fn mark(items: Vec<Item>, seen: Option<BTreeSet<String>>, version: &str) -> Vec<Item> {
    let mut items: Vec<Item> = items
        .into_iter()
        .filter(|i| i.launcher.as_deref().is_none_or(|v| !update::newer(v, version)))
        .collect();
    items.sort_by(|a, b| b.date.cmp(&a.date));
    for (n, item) in items.iter_mut().enumerate() {
        item.unread = seen.as_ref().map_or(n == 0, |s| !s.contains(&item.id));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, date: u64, launcher: Option<&str>) -> Item {
        Item { id: id.into(), date, title: id.into(), body: String::new(), launcher: launcher.map(Into::into), unread: false }
    }

    fn unread(items: &[Item]) -> Vec<&str> {
        items.iter().filter(|i| i.unread).map(|i| i.id.as_str()).collect()
    }

    #[test]
    fn launcher_news_waits_for_its_version() {
        let items = vec![item("server", 1, None), item("0.6.0", 2, Some("0.6.0")), item("0.5.9", 3, Some("0.5.9"))];
        let shown = mark(items, Some(BTreeSet::new()), "0.5.10");
        let ids: Vec<_> = shown.iter().map(|i| i.id.as_str()).collect();
        assert_eq!(ids, ["0.5.9", "server"]);
    }

    #[test]
    fn read_items_stay_read_and_a_first_start_shows_only_the_newest() {
        let items = || vec![item("a", 1, None), item("b", 3, None), item("c", 2, None)];
        assert_eq!(unread(&mark(items(), None, "1.0.0")), ["b"]);
        let seen = BTreeSet::from(["b".to_string()]);
        assert_eq!(unread(&mark(items(), Some(seen), "1.0.0")), ["c", "a"]);
    }

    #[test]
    fn feed_parses_without_optional_fields() {
        let feed: Feed = serde_json::from_str(r#"{"kind":"wcraft-news","items":[{"id":"x","date":5,"title":"T"}]}"#).unwrap();
        assert_eq!((feed.items[0].body.as_str(), feed.items[0].launcher.is_none()), ("", true));
    }
}
