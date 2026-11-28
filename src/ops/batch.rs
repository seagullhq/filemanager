//! Renaming many items at once.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use super::{Control, exists, move_exact, validate_name};
use crate::undo::Step;

/// How new names are made from old ones. Extensions of files are kept.
pub struct RenameRule {
    /// `{name}` is the old name, `{n}` a counter and `{n:3}` a padded counter.
    pub pattern: String,
    pub find: String,
    pub replace: String,
}

#[derive(Debug, PartialEq)]
pub struct RenameRow {
    pub path: PathBuf,
    pub name: String,
    /// Why this name cannot be used.
    pub problem: Option<String>,
}

impl RenameRule {
    fn name(&self, path: &Path, is_dir: bool, number: usize) -> String {
        let whole = path.file_name().unwrap_or_default().to_string_lossy();
        let (stem, extension) = match (path.file_stem(), path.extension()) {
            (Some(stem), Some(extension)) if !is_dir => (
                stem.to_string_lossy(),
                format!(".{}", extension.to_string_lossy()),
            ),
            _ => (whole, String::new()),
        };
        let stem = if self.find.is_empty() {
            stem.into_owned()
        } else {
            stem.replace(&self.find, &self.replace)
        };
        // Read once from left to right, so that a name containing braces stays.
        let mut result = String::new();
        let mut rest = self.pattern.as_str();
        while let Some(start) = rest.find('{') {
            result.push_str(&rest[..start]);
            rest = &rest[start..];
            let token = rest.find('}').map(|end| (&rest[1..end], end));
            let value = token.and_then(|(token, _)| match token {
                "name" => Some(stem.clone()),
                "n" => Some(number.to_string()),
                _ => {
                    let width: usize = token.strip_prefix("n:")?.parse().ok()?;
                    Some(format!("{number:0width$}", width = width.min(20)))
                }
            });
            match (value, token) {
                (Some(value), Some((_, end))) => {
                    result.push_str(&value);
                    rest = &rest[end + 1..];
                }
                _ => {
                    result.push('{');
                    rest = &rest[1..];
                }
            }
        }
        result.push_str(rest);
        result + &extension
    }
}

/// How the system compares names.
fn key(path: &Path) -> String {
    let text = path.to_string_lossy();
    if cfg!(any(windows, target_os = "macos")) {
        text.to_lowercase()
    } else {
        text.into_owned()
    }
}

/// The new names of `items` (path and whether it is a folder), in order.
/// `listed` are the known items, to find taken names without touching the disk.
pub fn plan_renames(
    items: &[(PathBuf, bool)],
    rule: &RenameRule,
    listed: &[PathBuf],
) -> Vec<RenameRow> {
    // Names that are free again once the renaming is done.
    let leaving: HashSet<_> = items.iter().map(|(path, _)| key(path)).collect();
    let taken: HashSet<_> = listed
        .iter()
        .map(|path| key(path))
        .filter(|name| !leaving.contains(name))
        .collect();
    let mut rows: Vec<_> = items
        .iter()
        .enumerate()
        .map(|(index, (path, is_dir))| {
            let name = rule.name(path, *is_dir, index + 1);
            let problem = match validate_name(&name) {
                Err(error) => Some(error.to_string()),
                Ok(()) => taken
                    .contains(&key(&path.with_file_name(&name)))
                    .then(|| "Already exists".to_string()),
            };
            RenameRow {
                path: path.clone(),
                name,
                problem,
            }
        })
        .collect();
    let mut seen = HashSet::new();
    let twice: HashSet<_> = rows
        .iter()
        .map(|row| key(&row.path.with_file_name(&row.name)))
        .filter(|name| !seen.insert(name.clone()))
        .collect();
    for row in &mut rows {
        if row.problem.is_none() && twice.contains(&key(&row.path.with_file_name(&row.name))) {
            row.problem = Some("Used twice".into());
        }
    }
    rows
}

/// Renames all the items or none. Names may be exchanged between them, so each
/// first moves to a temporary name. `steps` receives what was done, for undo.
pub fn rename_all(
    renames: &[(PathBuf, String)],
    control: &Control,
    steps: &mut Vec<Step>,
) -> Result<Vec<PathBuf>> {
    let mut moves = Vec::new();
    for (index, (path, name)) in renames.iter().enumerate() {
        validate_name(name)?;
        let target = path.with_file_name(name);
        if target != *path {
            let temporary =
                path.with_file_name(format!(".rename-{index}.partial-{}", std::process::id()));
            if exists(&temporary) {
                bail!("{} already exists", temporary.display());
            }
            moves.push((path.clone(), temporary, target));
        }
    }
    let first = moves.iter().map(|(from, temporary, _)| (from, temporary));
    let second = moves.iter().map(|(_, temporary, to)| (temporary, to));
    let mut done: Vec<(&PathBuf, &PathBuf)> = Vec::new();
    for (from, to) in first.chain(second) {
        let moved = control
            .checkpoint()
            .and_then(|()| move_exact(from, to, control));
        if let Err(error) = moved {
            // Go back, newest first. What cannot go back stays undoable.
            while let Some((from, to)) = done.last() {
                if move_exact(to, from, &Control::default()).is_err() {
                    break;
                }
                done.pop();
            }
            steps.extend(done.iter().map(|(from, to)| Step::Moved {
                from: (*from).clone(),
                to: (*to).clone(),
            }));
            return Err(error);
        }
        done.push((from, to));
    }
    steps.extend(done.iter().map(|(from, to)| Step::Moved {
        from: (*from).clone(),
        to: (*to).clone(),
    }));
    Ok(moves.into_iter().map(|(_, _, to)| to).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(pattern: &str, find: &str, replace: &str) -> RenameRule {
        RenameRule {
            pattern: pattern.into(),
            find: find.into(),
            replace: replace.into(),
        }
    }

    #[test]
    fn names_follow_the_rule_and_clashes_are_found() {
        let folder = PathBuf::from("folder");
        let items = [
            (folder.join("old a.txt"), false),
            (folder.join("old {n}.txt"), false),
        ];
        let listed = [folder.join("taken 1.txt")];
        let names = |rows: Vec<RenameRow>| -> Vec<String> {
            rows.into_iter().map(|row| row.name).collect()
        };

        let rows = plan_renames(&items, &rule("{n:3} {name}{x}", "old", "new"), &listed);
        assert_eq!(names(rows), ["001 new a{x}.txt", "002 new {n}{x}.txt"]);
        let rows = plan_renames(&items, &rule("taken {n}", "", ""), &listed);
        assert!(rows[0].problem.is_some() && rows[1].problem.is_none());
        let rows = plan_renames(&items, &rule("same", "", ""), &listed);
        assert!(rows.iter().all(|row| row.problem.is_some()));
    }
}
