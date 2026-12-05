//! The open agenda follows its files.
//!
//! An agenda is a snapshot: the host walks the agenda files once and lays out
//! rows, and `gr` walks them again. That was fine while the only writer was
//! the editor. It is wrong once files change underneath it: a `git pull`, a
//! sync daemon (dropgitbox, Syncthing) bringing another machine's edits, emacs
//! running beside lattice. The agenda kept showing yesterday's TODO states
//! until something pressed `gr`, and stale rows look exactly like current
//! ones.
//!
//! So while an agenda is open, org watches the directories its files live in,
//! and a change to one of those files re-scans it in place through
//! `refresh-view`. That is the same operation as `gr`, with the view's current
//! span and filters, and it neither takes focus nor touches unsaved buffers.
//!
//! ## Only while one is open
//!
//! `refresh-view` on a view that is not open OPENS it. Refreshing
//! unconditionally would build a hidden agenda over the whole corpus on every
//! sync. The open agenda's buffer is tracked from `org-agenda-mode`'s own
//! lifecycle events, which the host delivers for the view buffer.
//!
//! ## Not for lattice's own saves
//!
//! `:w` on an agenda file also reaches the watcher. Re-scanning after every
//! save would re-lay-out the view under the cursor after each edit made from
//! it, so a path lattice itself saved moments ago is ignored once. Best-effort
//! by construction: a write that does not announce itself as a save
//! (a capture's `write-to-file`) DOES refresh, which is what a capture into an
//! agenda file should do anyway.

use std::cell::{Cell, RefCell};

use crate::lattice::plugin_host::host_services;

/// How long after a `document-saved` the watcher's report of that same path
/// is taken to be the echo of it. The watcher debounces for 300 ms; this is
/// that plus generous room for a slow disk and a busy event actor.
const SELF_SAVE_WINDOW_MS: u64 = 3_000;

thread_local! {
    /// The open agenda view's buffer, or `None` when no agenda is open.
    static OPEN: Cell<Option<u32>> = const { Cell::new(None) };
    /// Paths lattice saved recently, with when.
    static SAVED: RefCell<Vec<(String, u64)>> = const { RefCell::new(Vec::new()) };
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// `org-agenda-mode` came on in `buffer`: an agenda is open there. Arms the
/// watches here, not at load, so a user who never opens the agenda pays for no
/// watch, and so a root contributed since the last open is covered too.
pub fn opened(buffer: u32, roots: &[String]) {
    OPEN.with(|o| o.set(Some(buffer)));
    arm(roots);
}

/// `org-agenda-mode` went off in `buffer`, or `buffer` closed.
pub fn closed(buffer: u32) {
    OPEN.with(|o| {
        if o.get() == Some(buffer) {
            o.set(None);
        }
    });
}

/// The open agenda's buffer.
pub fn open_buffer() -> Option<u32> {
    OPEN.with(Cell::get)
}

/// Watch every directory an agenda root's files live in. Idempotent on the
/// host side: watching an already-watched path arms nothing new.
///
/// A refused watch (a root outside org's read grant) is not reported. The
/// agenda still works there, it just does not refresh by itself, which is
/// what it did before this existed.
pub fn arm(roots: &[String]) {
    for dir in watch_dirs(roots) {
        let _ = host_services::watch(&dir);
    }
}

/// lattice saved `path`. Its watcher echo, when it arrives, is ignored once.
pub fn saved(path: String) {
    let now = now_ms();
    SAVED.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|(_, at)| now.saturating_sub(*at) < SELF_SAVE_WINDOW_MS);
        s.push((path, now));
    });
}

/// Whether a watcher batch should re-scan the open agenda: some path in it is
/// an agenda file that lattice did not just save itself.
pub fn should_refresh(paths: &[String], roots: &[String]) -> bool {
    let now = now_ms();
    SAVED.with(|s| {
        let mut s = s.borrow_mut();
        s.retain(|(_, at)| now.saturating_sub(*at) < SELF_SAVE_WINDOW_MS);
        let mut external = false;
        for path in paths.iter().filter(|p| is_agenda_path(p, roots)) {
            // Consumed, so a sync that rewrites the same file seconds after a
            // `:w` still refreshes on its own, second, report.
            match s.iter().position(|(saved, _)| saved == path) {
                Some(i) => {
                    s.remove(i);
                }
                None => external = true,
            }
        }
        external
    })
}

/// The directories to watch for `roots`.
///
/// A directory root is watched as itself. A file root is watched through its
/// PARENT, because a watch on the file follows the inode, and git, rsync and
/// every atomic-save editor replace a file by writing a new one and renaming it
/// over the old. A watch on the old inode would see one change and then go
/// deaf.
///
/// An empty root is "the project root" and has no stable path to watch, so it
/// contributes nothing.
pub fn watch_dirs(roots: &[String]) -> Vec<String> {
    let mut dirs: Vec<String> = Vec::new();
    for root in roots {
        let root = root.trim().trim_end_matches('/');
        if root.is_empty() {
            continue;
        }
        let dir = if crate::roam_scan::is_org(root) {
            match root.rsplit_once('/') {
                Some((parent, _)) if !parent.is_empty() => parent,
                _ => continue,
            }
        } else {
            root
        };
        if !dirs.iter().any(|d| d == dir) {
            dirs.push(dir.to_string());
        }
    }
    dirs
}

/// Whether the agenda scans `path` under `roots`.
///
/// Mirrors the agenda's own rule: a directory root means the `.org` files
/// directly in it, not its subtree, and a file root means that file. A
/// recursive watch on a directory root also reports its subdirectories (and a
/// repository's `.git`), and a change there must not re-scan a view that does
/// not show it.
pub fn is_agenda_path(path: &str, roots: &[String]) -> bool {
    if !crate::roam_scan::is_org(path) {
        return false;
    }
    let parent = path.rsplit_once('/').map_or("", |(p, _)| p);
    roots.iter().any(|root| {
        let root = root.trim().trim_end_matches('/');
        !root.is_empty() && (path == root || parent == root)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots(r: &[&str]) -> Vec<String> {
        r.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_directory_root_means_the_org_files_directly_in_it() {
        let r = roots(&["/org"]);
        assert!(is_agenda_path("/org/inbox.org", &r));
        assert!(
            !is_agenda_path("/org/roam/note.org", &r),
            "the agenda does not descend, so neither does its refresh"
        );
        assert!(!is_agenda_path("/org/.git/index", &r));
        assert!(!is_agenda_path("/org/inbox.org_archive", &r));
        assert!(!is_agenda_path("/organised/inbox.org", &r));
        assert!(is_agenda_path("/org/inbox.org", &roots(&["/org/"])));
    }

    #[test]
    fn a_file_root_means_that_file() {
        let r = roots(&["/notes/work.org"]);
        assert!(is_agenda_path("/notes/work.org", &r));
        assert!(!is_agenda_path("/notes/home.org", &r));
    }

    #[test]
    fn the_project_root_entry_matches_nothing() {
        assert!(!is_agenda_path("/anything.org", &roots(&[""])));
        assert!(watch_dirs(&roots(&["", "  "])).is_empty());
    }

    #[test]
    fn a_file_root_is_watched_through_its_directory() {
        assert_eq!(
            watch_dirs(&roots(&[
                "/org/",
                "/notes/work.org",
                "/notes/home.org",
                "/org"
            ])),
            vec!["/org".to_string(), "/notes".to_string()],
            "deduplicated, file roots by their parent"
        );
    }

    #[test]
    fn lattices_own_save_does_not_refresh_but_a_second_change_does() {
        let r = roots(&["/org"]);
        saved("/org/inbox.org".to_string());
        assert!(!should_refresh(&["/org/inbox.org".to_string()], &r));
        assert!(
            should_refresh(&["/org/inbox.org".to_string()], &r),
            "the save is consumed by its own echo, so the next change is external"
        );
    }

    #[test]
    fn a_batch_with_any_external_agenda_file_refreshes() {
        let r = roots(&["/org"]);
        saved("/org/a.org".to_string());
        assert!(should_refresh(
            &["/org/a.org".to_string(), "/org/b.org".to_string()],
            &r
        ));
        assert!(!should_refresh(
            &[
                "/org/.git/ORIG_HEAD".to_string(),
                "/org/roam/x.org".to_string()
            ],
            &r
        ));
    }

    #[test]
    fn only_the_tracked_buffer_closes_the_agenda() {
        OPEN.with(|o| o.set(Some(7)));
        closed(8);
        assert_eq!(open_buffer(), Some(7));
        closed(7);
        assert_eq!(open_buffer(), None);
    }
}
