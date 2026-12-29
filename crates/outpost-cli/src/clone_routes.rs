use std::io::{self, ErrorKind, Write as _};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use jidoka_outpost_store::WorkerId;
use serde::{Deserialize, Serialize};

use crate::sync::terminal_name;

#[derive(Debug, Serialize, Deserialize)]
struct Route {
    project: String,
    clone: PathBuf,
}

fn route_path(state: &Path, table: &str, path: &Path) -> PathBuf {
    let name = terminal_name(&WorkerId(path.to_string_lossy().into_owned()));
    state.join(table).join(format!("{name}.json"))
}

fn save(state: &Path, table: &str, path: &Path, payload: &impl Serialize) -> io::Result<()> {
    let record = route_path(state, table, path);
    let tmp = record.with_extension("tmp");
    let directory = state.join(table);
    std::fs::create_dir_all(&directory)?;
    std::fs::File::open(state)?.sync_all()?;
    let content = serde_json::to_vec(payload).map_err(io::Error::other)?;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(&content)?;
    file.sync_all()?;
    std::fs::rename(tmp, record)?;
    std::fs::File::open(directory)?.sync_all()
}

pub(crate) fn project(state: &Path, clone: &Path) -> io::Result<Option<String>> {
    let raw = match std::fs::read(route_path(state, "clone-routes", clone)) {
        Ok(raw) => raw,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let route: Route = serde_json::from_slice(&raw).map_err(io::Error::other)?;
    if route.clone != clone {
        return Err(io::Error::other(
            "the Clone does not match its stored Project route",
        ));
    }
    Ok(Some(route.project))
}

/// Record the binding before converting an identified legacy Clone, so a stopped conversion can be retried.
pub(crate) fn bind(state: &Path, clone: &Path, id: &str) -> io::Result<()> {
    if let Some(recorded) = project(state, clone)? {
        return if recorded == id {
            Ok(())
        } else {
            Err(io::Error::other(
                "the Clone is already bound to another Project",
            ))
        };
    }
    save(
        state,
        "clone-routes",
        clone,
        &Route {
            project: id.to_owned(),
            clone: clone.to_owned(),
        },
    )
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WorktreeRoute {
    pub(crate) clone: PathBuf,
    pub(crate) worktree: PathBuf,
    pub(crate) git_dir: PathBuf,
    pub(crate) branch: Option<String>,
    pub(crate) started_worker: Option<String>,
    pub(crate) preparing_worker: Option<String>,
}

pub(crate) fn bind_worktree(state: &Path, mut route: WorktreeRoute) -> io::Result<()> {
    if let Some(recorded) = worktree(state, &route.worktree)? {
        if recorded.clone != route.clone || recorded.git_dir != route.git_dir {
            return Err(io::Error::other(
                "the Worktree is already bound to different Git metadata",
            ));
        }
        if route.preparing_worker == recorded.preparing_worker
            && (route.branch.is_none() || route.branch == recorded.branch)
        {
            return Ok(());
        }
        route.branch = route.branch.or(recorded.branch);
        route.started_worker = recorded.started_worker;
    }
    save(state, "worktree-routes", &route.worktree, &route)
}

pub(crate) fn confirm_worktree(state: &Path, path: &Path, worker: &WorkerId) -> io::Result<()> {
    let mut route = worktree(state, path)?
        .ok_or_else(|| io::Error::other("the confirmed Worktree has no private registration"))?;
    let prepared = route.preparing_worker.as_deref() == Some(worker.0.as_str());
    if prepared || route.started_worker.as_deref() != Some(worker.0.as_str()) {
        if prepared {
            route.preparing_worker = None;
        }
        route.started_worker = Some(worker.0.clone());
        save(state, "worktree-routes", path, &route)?;
    }
    Ok(())
}

pub(crate) fn worktree(state: &Path, path: &Path) -> io::Result<Option<WorktreeRoute>> {
    let raw = match std::fs::read(route_path(state, "worktree-routes", path)) {
        Ok(raw) => raw,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let route: WorktreeRoute = serde_json::from_slice(&raw).map_err(io::Error::other)?;
    if route.worktree != path {
        return Err(io::Error::other(
            "the Worktree does not match its stored route",
        ));
    }
    Ok(Some(route))
}

pub(crate) fn forget_worktree(state: &Path, path: &Path) -> io::Result<()> {
    std::fs::remove_file(route_path(state, "worktree-routes", path))
}

#[cfg(test)]
mod tests {
    use super::{WorktreeRoute, bind, bind_worktree, project, route_path, worktree};
    use crate::agent_files::tests::Scratch;
    use std::{fs, io::ErrorKind, path::Path};

    fn route(clone: &Path, tree: &Path) -> WorktreeRoute {
        WorktreeRoute {
            clone: clone.to_owned(),
            worktree: tree.to_owned(),
            git_dir: clone.join(".git/worktrees/tree"),
            branch: Some("issue".to_owned()),
            started_worker: None,
            preparing_worker: Some("worker".to_owned()),
        }
    }

    #[test]
    fn conflicting_bindings_leave_the_original_routes_intact() {
        let state = Scratch::new().expect("state directory");
        let clone = state.0.join("clone");
        let tree = state.0.join("tree");
        bind(&state.0, &clone, "first").expect("bind Clone");
        let conflict = bind(&state.0, &clone, "second").expect_err("different Project");
        assert!(conflict.to_string().contains("another Project"));
        assert_eq!(
            project(&state.0, &clone)
                .expect("stored Project")
                .as_deref(),
            Some("first")
        );

        bind_worktree(&state.0, route(&clone, &tree)).expect("bind Worktree");
        for conflict in [
            WorktreeRoute {
                clone: state.0.join("other"),
                ..route(&clone, &tree)
            },
            WorktreeRoute {
                git_dir: clone.join(".git/worktrees/other"),
                ..route(&clone, &tree)
            },
        ] {
            let error = bind_worktree(&state.0, conflict).expect_err("different Git metadata");
            assert!(error.to_string().contains("different Git metadata"));
        }
        let saved = worktree(&state.0, &tree)
            .expect("read Worktree")
            .expect("stored route");
        assert_eq!(saved.clone, clone);
        assert_eq!(saved.git_dir, clone.join(".git/worktrees/tree"));
    }

    #[test]
    fn misplaced_or_unreadable_routes_are_not_missing_bindings() {
        let state = Scratch::new().expect("state directory");
        let clone = state.0.join("clone");
        let tree = state.0.join("tree");
        let other = state.0.join("other");
        bind(&state.0, &clone, "p").expect("bind Clone");
        bind_worktree(&state.0, route(&clone, &tree)).expect("bind Worktree");
        for (table, path) in [("clone-routes", &clone), ("worktree-routes", &tree)] {
            let record = route_path(&state.0, table, path);
            fs::rename(&record, route_path(&state.0, table, &other)).expect("misplace route");
            fs::create_dir(record).expect("block route read");
        }
        assert!(
            matches!(project(&state.0, &other), Err(error) if error.to_string().contains("Clone does not match"))
        );
        assert!(
            matches!(worktree(&state.0, &other), Err(error) if error.to_string().contains("Worktree does not match"))
        );
        assert!(
            matches!(project(&state.0, &clone), Err(error) if error.kind() == ErrorKind::IsADirectory)
        );
        assert!(
            matches!(worktree(&state.0, &tree), Err(error) if error.kind() == ErrorKind::IsADirectory)
        );
    }
}
