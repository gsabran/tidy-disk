//! The in-app Trash: items staged for permanent deletion. Lives in the
//! backend so the UI and the AI assistant share one list; nothing is
//! deleted until the user empties the Trash.

use std::path::Path;

use disk_scanner::NodeId;
use serde::Serialize;

#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct StagedItem {
    pub path: String,
    pub name: String,
    pub size: u64,
    /// Node in the current scan tree, when the item is part of it (lets the
    /// chart dim it). Agent-staged paths outside the scan have none.
    pub node_id: Option<NodeId>,
    /// Why the assistant suggested it (None for items staged by hand).
    pub reason: Option<String>,
}

#[derive(Default)]
pub struct Staging {
    items: Vec<StagedItem>,
}

impl Staging {
    pub fn items(&self) -> &[StagedItem] {
        &self.items
    }

    /// The staged item equal to `path` or containing it.
    pub fn covering(&self, path: &Path) -> Option<&StagedItem> {
        self.items.iter().find(|i| path.starts_with(&i.path))
    }

    /// Stage an item. Staged descendants are absorbed into it; staging
    /// something already covered by a staged ancestor is an error.
    pub fn add(&mut self, item: StagedItem) -> Result<(), String> {
        let path = Path::new(&item.path).to_path_buf();
        if let Some(cover) = self.covering(&path) {
            return Err(if cover.path == item.path {
                format!("{} is already staged", item.path)
            } else {
                format!("{} is inside already-staged {}", item.path, cover.path)
            });
        }
        self.items.retain(|i| !Path::new(&i.path).starts_with(&path));
        self.items.push(item);
        Ok(())
    }

    pub fn remove(&mut self, path: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|i| i.path != path);
        self.items.len() != before
    }

    pub fn retain(&mut self, f: impl FnMut(&StagedItem) -> bool) {
        self.items.retain(f);
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn total(&self) -> u64 {
        self.items.iter().map(|i| i.size).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str) -> StagedItem {
        StagedItem {
            path: path.into(),
            name: path.rsplit('/').next().unwrap().into(),
            size: 1,
            node_id: None,
            reason: None,
        }
    }

    #[test]
    fn parent_absorbs_children_and_blocks_descendants() {
        let mut s = Staging::default();
        s.add(item("/a/b/c")).unwrap();
        s.add(item("/a/bc")).unwrap();
        s.add(item("/a/b")).unwrap();
        let paths: Vec<_> = s.items().iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths, ["/a/bc", "/a/b"]);
        assert!(s.add(item("/a/b/d")).is_err());
        assert!(s.add(item("/a/b")).is_err());
        assert!(s.remove("/a/b"));
        s.add(item("/a/b/d")).unwrap();
    }
}
