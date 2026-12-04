//! Batch rename planning (pure): new names from a template or find and
//! replace, checks, and an order of single renames that never needs to
//! overwrite (swaps and chains go through a temporary name).

use std::collections::{HashMap, HashSet};

use super::{split_ext, validate_name, NameError};

/// Template tokens, as shown in the dialog's "Add" menu.
pub const ORIGINAL: &str = "[Original file name]";
pub const NUMBER_1: &str = "[1, 2, 3]";
pub const NUMBER_01: &str = "[01, 02, 03]";
pub const NUMBER_001: &str = "[001, 002, 003]";

#[derive(Debug, Clone)]
pub enum Pattern {
    /// Applied to the name without its extension; numbering starts at 1 in
    /// the order given.
    Template(String),
    /// Replaces every occurrence in the name without its extension.
    Replace { find: String, with: String },
}

/// One item: current name and whether it is a folder (folders keep dots).
#[derive(Debug, Clone)]
pub struct Item {
    pub name: String,
    pub is_dir: bool,
}

/// New names for `items`, in order.
pub fn new_names(items: &[Item], pattern: &Pattern) -> Vec<String> {
    items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let (stem, ext) = split_ext(&item.name, item.is_dir);
            let stem = match pattern {
                // Spaces around the result are never wanted ("Trip 01 ").
                Pattern::Template(t) => expand(t, stem, i + 1).trim().to_owned(),
                Pattern::Replace { find, with } if !find.is_empty() => stem.replace(find, with),
                Pattern::Replace { .. } => stem.to_owned(),
            };
            format!("{stem}{ext}")
        })
        .collect()
}

fn expand(template: &str, stem: &str, n: usize) -> String {
    template
        .replace(ORIGINAL, stem)
        .replace(NUMBER_001, &format!("{n:03}"))
        .replace(NUMBER_01, &format!("{n:02}"))
        .replace(NUMBER_1, &n.to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Problem {
    Invalid(NameError),
    /// Another item of the batch would get the same name.
    Duplicate,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::Invalid(e) => e.fmt(f),
            Problem::Duplicate => f.write_str("Two items would get this name"),
        }
    }
}

/// Checks new names. `exists` answers for names in the folder; the batch's
/// own current names are free (they move away). One entry per item.
pub fn check(
    items: &[Item],
    new: &[String],
    exists: impl Fn(&str) -> bool,
) -> Vec<Option<Problem>> {
    let current: HashSet<&str> = items.iter().map(|i| i.name.as_str()).collect();
    let mut count: HashMap<&str, usize> = HashMap::new();
    for n in new {
        *count.entry(n.as_str()).or_default() += 1;
    }
    items
        .iter()
        .zip(new)
        .map(|(item, n)| {
            let taken = |name: &str| !current.contains(name) && exists(name);
            match validate_name(n, Some(&item.name), taken) {
                Err(e) => Some(Problem::Invalid(e)),
                Ok(_) if count.get(n.as_str()).copied().unwrap_or(0) > 1 => {
                    Some(Problem::Duplicate)
                }
                Ok(_) => None,
            }
        })
        .collect()
}

/// A single rename in the plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub from: String,
    pub to: String,
}

/// Orders the renames `from -> to` (unchanged ones dropped) so no step's
/// target is a name still in use by the batch. Cycles go through a
/// temporary name that `exists` does not know.
pub fn order(renames: &[(String, String)], exists: impl Fn(&str) -> bool) -> Vec<Step> {
    let mut pending: Vec<(String, String)> =
        renames.iter().filter(|(f, t)| f != t).cloned().collect();
    let mut steps = Vec::new();
    let mut temp_n = 0usize;
    while !pending.is_empty() {
        let in_use: HashSet<&str> = pending.iter().map(|(f, _)| f.as_str()).collect();
        if let Some(i) = pending
            .iter()
            .position(|(_, t)| !in_use.contains(t.as_str()))
        {
            let (from, to) = pending.remove(i);
            steps.push(Step { from, to });
            continue;
        }
        // Only cycles left: move one item aside.
        let all: HashSet<String> = pending
            .iter()
            .flat_map(|(f, t)| [f.clone(), t.clone()])
            .collect();
        let temp = loop {
            temp_n += 1;
            let candidate = format!(".zyft-rename-{temp_n}");
            if !all.contains(&candidate) && !exists(&candidate) {
                break candidate;
            }
        };
        let (from, to) = pending.remove(0);
        steps.push(Step {
            from,
            to: temp.clone(),
        });
        pending.push((temp, to));
    }
    steps
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(names: &[&str]) -> Vec<Item> {
        names
            .iter()
            .map(|n| Item {
                name: (*n).to_owned(),
                is_dir: !n.contains('.'),
            })
            .collect()
    }

    #[test]
    fn templates_and_replace() {
        let it = items(&["IMG_1.jpg", "IMG_2.jpg", "notes", "a.tar.gz"]);
        let t = Pattern::Template(format!("Trip {NUMBER_01} {ORIGINAL}"));
        assert_eq!(
            new_names(&it, &t),
            [
                "Trip 01 IMG_1.jpg",
                "Trip 02 IMG_2.jpg",
                "Trip 03 notes",
                "Trip 04 a.tar.gz"
            ]
        );
        let t = Pattern::Template(format!("{NUMBER_001}{NUMBER_1}"));
        assert_eq!(new_names(&it[..1], &t), ["0011.jpg"]);
        let r = Pattern::Replace {
            find: "IMG_".into(),
            with: "photo-".into(),
        };
        assert_eq!(new_names(&it[..2], &r), ["photo-1.jpg", "photo-2.jpg"]);
        // the extension is never touched by replace
        let r = Pattern::Replace {
            find: "jpg".into(),
            with: "png".into(),
        };
        assert_eq!(new_names(&it[..1], &r), ["IMG_1.jpg"]);
    }

    #[test]
    fn checks() {
        let it = items(&["a.txt", "b.txt", "c.txt"]);
        let exists = |n: &str| ["a.txt", "b.txt", "c.txt", "other.txt"].contains(&n);
        let new = vec![
            "b.txt".to_owned(),
            "a.txt".to_owned(),
            "other.txt".to_owned(),
        ];
        let p = check(&it, &new, exists);
        assert_eq!(p[0], None); // swap is fine
        assert_eq!(p[1], None);
        assert_eq!(
            p[2],
            Some(Problem::Invalid(NameError::Exists("other.txt".into())))
        );
        let new = vec!["x".to_owned(), "x".to_owned(), "c/d".to_owned()];
        let p = check(&it, &new, exists);
        assert_eq!(p[0], Some(Problem::Duplicate));
        assert_eq!(p[2], Some(Problem::Invalid(NameError::Slash)));
    }

    /// Applies steps to a set of names, failing on any overwrite.
    fn apply(names: &mut HashSet<String>, steps: &[Step]) {
        for s in steps {
            assert!(names.remove(&s.from), "missing {}", s.from);
            assert!(names.insert(s.to.clone()), "overwrote {}", s.to);
        }
    }

    #[test]
    fn order_handles_chains_and_cycles() {
        let r = |v: &[(&str, &str)]| -> Vec<(String, String)> {
            v.iter().map(|(a, b)| ((*a).into(), (*b).into())).collect()
        };
        // chain: 1->2, 2->3 must do 2->3 first
        let renames = r(&[("1", "2"), ("2", "3"), ("x", "x")]);
        let steps = order(&renames, |_| false);
        assert_eq!(steps.len(), 2);
        let mut names: HashSet<String> = ["1", "2", "x"].map(String::from).into();
        apply(&mut names, &steps);
        assert_eq!(names, ["2", "3", "x"].map(String::from).into());

        // cycle a->b->c->a, with ".zyft-rename-1" taken
        let renames = r(&[("a", "b"), ("b", "c"), ("c", "a")]);
        let steps = order(&renames, |n| n == ".zyft-rename-1");
        let mut names: HashSet<String> = ["a", "b", "c", ".zyft-rename-1"].map(String::from).into();
        apply(&mut names, &steps);
        assert_eq!(
            names,
            ["a", "b", "c", ".zyft-rename-1"].map(String::from).into()
        );
        assert!(steps.iter().any(|s| s.to == ".zyft-rename-2"));
        assert_eq!(steps.len(), 4);
    }
}
