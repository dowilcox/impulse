//! Shortest unique trailing parent directory labels for open editor tabs
//! that share a basename (e.g. `src/api/mod.rs` → `api/` and `src/ui/mod.rs` → `ui/`).

use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Given one optional file path per tab in a workspace, returns an optional
/// trailing parent prefix (ending with `/`, e.g. `"api/"` or `"a/api/"`) for
/// each tab whose basename collides with another distinct open file.
///
/// Tabs with unique basenames, non-file tabs (`None`), or duplicate references
/// to the exact same path return `None`.
pub fn disambiguate_paths(paths: &[Option<&Path>]) -> Vec<Option<String>> {
    let mut out = vec![None; paths.len()];
    let mut by_name: HashMap<String, Vec<(usize, &Path)>> = HashMap::new();
    for (index, maybe_path) in paths.iter().enumerate() {
        let Some(path) = maybe_path else { continue };
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.is_empty() {
            continue;
        }
        by_name
            .entry(name.to_string())
            .or_default()
            .push((index, *path));
    }

    for group in by_name.values() {
        if group.len() < 2 {
            continue;
        }
        // Distinct full paths in this basename group.
        let distinct: Vec<&Path> = {
            let mut seen = HashSet::new();
            group
                .iter()
                .map(|&(_, p)| p)
                .filter(|p| seen.insert(*p))
                .collect()
        };
        if distinct.len() < 2 {
            continue;
        }
        // Reversed parent directory components for each distinct path:
        // `/repo/src/api/mod.rs` -> `["api", "src", "repo"]`.
        let parents: Vec<Vec<String>> = distinct
            .iter()
            .map(|p| reversed_parent_components(p))
            .collect();

        let mut prefix_for_path: HashMap<&Path, Option<String>> = HashMap::new();
        for (i, &path) in distinct.iter().enumerate() {
            let mine = &parents[i];
            if mine.is_empty() {
                prefix_for_path.insert(path, None);
                continue;
            }
            let mut chosen = None;
            for depth in 1..=mine.len() {
                let candidate = &mine[..depth];
                let collides = parents.iter().enumerate().any(|(j, other)| {
                    j != i && other.len() >= depth && &other[..depth] == candidate
                });
                if !collides || depth == mine.len() {
                    let mut segs: Vec<&str> = candidate.iter().map(String::as_str).collect();
                    segs.reverse();
                    chosen = Some(format!("{}/", segs.join("/")));
                    break;
                }
            }
            prefix_for_path.insert(path, chosen);
        }

        for &(index, path) in group {
            out[index] = prefix_for_path.get(path).cloned().flatten();
        }
    }

    out
}

fn reversed_parent_components(path: &Path) -> Vec<String> {
    let Some(parent) = path.parent() else {
        return Vec::new();
    };
    let mut parts: Vec<String> = parent
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(os) => {
                let s = os.to_string_lossy().into_owned();
                (!s.is_empty()).then_some(s)
            }
            _ => None,
        })
        .collect();
    parts.reverse();
    parts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unique_basenames_return_none() {
        let a = Path::new("/repo/src/a.rs");
        let b = Path::new("/repo/src/b.rs");
        assert_eq!(
            disambiguate_paths(&[Some(a), None, Some(b)]),
            vec![None, None, None]
        );
    }

    #[test]
    fn sibling_directories_use_single_parent_segment() {
        let a = Path::new("/repo/src/api/mod.rs");
        let b = Path::new("/repo/src/ui/mod.rs");
        let c = Path::new("/repo/src/lib.rs");
        assert_eq!(
            disambiguate_paths(&[Some(a), Some(b), Some(c)]),
            vec![Some("api/".into()), Some("ui/".into()), None]
        );
    }

    #[test]
    fn colliding_immediate_parents_expand_to_shortest_unique_suffix() {
        let a = Path::new("/repo/crate_a/src/mod.rs");
        let b = Path::new("/repo/crate_b/src/mod.rs");
        assert_eq!(
            disambiguate_paths(&[Some(a), Some(b)]),
            vec![Some("crate_a/src/".into()), Some("crate_b/src/".into())]
        );
    }

    #[test]
    fn identical_paths_and_root_vs_nested_handled_cleanly() {
        let same = Path::new("/repo/src/mod.rs");
        assert_eq!(
            disambiguate_paths(&[Some(same), Some(same)]),
            vec![None, None]
        );

        let root = Path::new("mod.rs");
        let nested = Path::new("src/mod.rs");
        assert_eq!(
            disambiguate_paths(&[Some(root), Some(nested)]),
            vec![None, Some("src/".into())]
        );
    }
}
