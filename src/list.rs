//! Task-list policy shared by row gestures, keyboard shortcuts and toolbar actions.
use crate::model::{Category, Status, Task};
use std::{cmp::Reverse, collections::HashSet};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    All,
    Downloading,
    Finished,
    Trash,
    Category(Category),
}

impl Tab {
    pub const PRIMARY: [Self; 4] = [Self::All, Self::Downloading, Self::Finished, Self::Trash];

    pub fn label(self) -> &'static str {
        match self {
            Self::Downloading => "下载中",
            Self::Finished => "已完成",
            Self::All => "全部任务",
            Self::Trash => "回收站",
            Self::Category(category) => category.label(),
        }
    }

    fn includes(self, task: &Task) -> bool {
        if task.status == Status::Removed {
            return self == Self::Trash;
        }
        match self {
            Self::Downloading => !task.status.is_finished(),
            Self::Finished => task.status.is_finished(),
            Self::All => true,
            Self::Trash => false,
            Self::Category(category) => task.category() == category,
        }
    }

    #[cfg(test)]
    pub fn count(self, tasks: &[Task]) -> usize {
        tasks.iter().filter(|task| self.includes(task)).count()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    Name,
    Size,
    Progress,
}

impl Sort {
    pub fn label(self) -> &'static str {
        match self {
            Self::Newest => "最新添加",
            Self::Oldest => "最早添加",
            Self::Name => "文件名称",
            Self::Size => "文件大小",
            Self::Progress => "下载进度",
        }
    }
}

#[derive(Default)]
pub struct Actions {
    pub selected: Vec<String>,
    pub pause: Vec<String>,
    pub resume: Vec<String>,
}

/// Badge positions follow Tab::PRIMARY and Category's declaration order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub primary: [usize; 4],
    pub categories: [usize; 6],
    /// Keep the section in place even when the query hides every file.
    pub has_categories: bool,
}

// Follow Task::progress for completion and unknown sizes. Comparing integer
// ratios in u128 keeps the final bytes distinct even for a u64::MAX total.
fn progress_ratio(task: &Task) -> (u128, u128) {
    if task.status.is_finished() {
        (1, 1)
    } else if task.total == 0 {
        (0, 1)
    } else {
        (task.done.min(task.total).into(), task.total.into())
    }
}

#[derive(Default)]
pub struct ListState {
    pub tab: Tab,
    pub sort: Sort,
    pub query: String,
    // Positions can change between a click and the next engine snapshot.
    picked: HashSet<String>,
    anchor: Option<String>,
    selection_revision: u64,
}

impl ListState {
    pub fn has_query(&self) -> bool {
        !self.query.trim().is_empty()
    }

    pub fn counts(&self, tasks: &[Task]) -> Counts {
        let mut counts = Counts::default();
        let [all, downloading, finished, trash] = &mut counts.primary;
        let searching = self.has_query();
        for task in tasks {
            let removed = task.status == Status::Removed;
            counts.has_categories |= !removed;
            if searching && !task.matches(&self.query) {
                continue;
            }
            if removed {
                *trash += 1;
                continue;
            }
            *all += 1;
            if task.status.is_finished() {
                *finished += 1;
            } else {
                *downloading += 1;
            }
            counts.categories[task.category() as usize] += 1;
        }
        counts
    }

    fn includes(&self, task: &Task) -> bool {
        self.tab.includes(task) && task.matches(&self.query)
    }

    pub fn visible(&self, tasks: &[Task]) -> Vec<usize> {
        let mut rows: Vec<_> = (0..tasks.len())
            .filter(|&i| self.includes(&tasks[i]))
            .collect();
        // Stable sorting preserves the store's order within a batch or a tie.
        match self.sort {
            Sort::Newest => rows.sort_by_key(|&i| Reverse(tasks[i].created)),
            Sort::Oldest => rows.sort_by_key(|&i| tasks[i].created),
            Sort::Name => rows.sort_by_cached_key(|&i| tasks[i].name.to_lowercase()),
            Sort::Size => rows.sort_by_key(|&i| Reverse(tasks[i].total)),
            Sort::Progress => rows.sort_by(|&a, &b| {
                let (a_done, a_total) = progress_ratio(&tasks[a]);
                let (b_done, b_total) = progress_ratio(&tasks[b]);
                (b_done * a_total).cmp(&(a_done * b_total))
            }),
        }
        rows
    }

    pub fn clear(&mut self) {
        if !self.picked.is_empty() {
            self.picked.clear();
            self.selection_revision += 1;
        }
        self.anchor = None;
    }

    /// Changes with the set of selected IDs. Anchor-only edits do not affect actions.
    pub fn selection_revision(&self) -> u64 {
        self.selection_revision
    }

    pub fn selected(&self, gid: &str) -> bool {
        self.picked.contains(gid)
    }

    pub fn select(&mut self, tasks: &[Task], gid: &str, ctrl: bool, shift: bool) {
        // Ignore stale row events if the task has just left the current tab.
        if !tasks
            .iter()
            .any(|task| task.gid == gid && self.includes(task))
        {
            return;
        }
        if shift && let Some(anchor) = self.anchor.as_deref() {
            let rows = self.visible(tasks);
            let position = |id: &str| rows.iter().position(|&i| tasks[i].gid == id);
            if let (Some(a), Some(b)) = (position(anchor), position(gid)) {
                let range = &rows[a.min(b)..=a.max(b)];
                if (!ctrl && range.len() != self.picked.len())
                    || range.iter().any(|&i| !self.selected(&tasks[i].gid))
                {
                    if !ctrl {
                        self.picked.clear();
                    }
                    self.picked
                        .extend(range.iter().map(|&i| tasks[i].gid.clone()));
                    self.selection_revision += 1;
                }
                return;
            }
        }
        if ctrl && self.picked.remove(gid) {
            if self.anchor.as_deref() == Some(gid) {
                self.anchor = None;
            }
        } else {
            if !ctrl {
                if self.picked.len() == 1 && self.selected(gid) {
                    self.anchor = Some(gid.to_owned());
                    return;
                }
                self.picked.clear();
            }
            self.picked.insert(gid.to_owned());
            self.anchor = Some(gid.to_owned());
        }
        self.selection_revision += 1;
    }

    pub fn toggle_all(&mut self, tasks: &[Task]) {
        let all_selected = tasks
            .iter()
            .filter(|task| self.includes(task))
            .all(|task| self.selected(&task.gid));
        if all_selected {
            self.clear();
        } else {
            self.picked = tasks
                .iter()
                .filter(|task| self.includes(task))
                .map(|task| task.gid.clone())
                .collect();
            self.anchor = None;
            self.selection_revision += 1;
        }
    }

    pub fn reconcile(&mut self, tasks: &[Task]) {
        if self.picked.is_empty() {
            return;
        }
        let kept = tasks
            .iter()
            .filter(|task| self.selected(&task.gid) && self.includes(task))
            .map(|task| task.gid.as_str())
            .collect::<HashSet<_>>();
        if kept.len() != self.picked.len() {
            self.picked.retain(|gid| kept.contains(gid.as_str()));
            self.selection_revision += 1;
        }
        if self.anchor.as_ref().is_some_and(|gid| !self.selected(gid)) {
            self.anchor = None;
        }
    }

    pub fn selection(&self, tasks: &[Task]) -> Vec<String> {
        if self.picked.is_empty() {
            return vec![];
        }
        self.visible(tasks)
            .into_iter()
            .filter(|&i| self.selected(&tasks[i].gid))
            .map(|i| tasks[i].gid.clone())
            .collect()
    }

    /// The header, rows and bulk commands share one filtered sort order.
    pub fn actions(&self, tasks: &[Task], visible: &[usize]) -> Actions {
        let mut actions = Actions::default();
        for &i in visible {
            let task = &tasks[i];
            if self.selected(&task.gid) {
                actions.selected.push(task.gid.clone());
            } else if !self.picked.is_empty() {
                // A stale selection never widens a bulk action to the full queue.
                continue;
            }
            if task.status.is_running() {
                actions.pause.push(task.gid.clone());
            }
            if task.status == Status::Paused {
                actions.resume.push(task.gid.clone());
            }
        }
        actions
    }

    #[cfg(test)]
    fn targets(&self, tasks: &[Task], pause: bool) -> Vec<String> {
        let actions = self.actions(tasks, &self.visible(tasks));
        if pause { actions.pause } else { actions.resume }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tasks() -> Vec<Task> {
        [
            ("a", "clip.MP4", Status::Active),
            ("b", "ALBUM.flac", Status::Paused),
            ("c", "演示.pdf", Status::Error),
            ("d", "data.zip", Status::Waiting),
            ("e", "Tool.exe", Status::Complete),
            ("f", "live.mkv", Status::Seeding),
            ("g", "old.mp4", Status::Removed),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (gid, name, status))| Task {
            gid: gid.into(),
            name: name.into(),
            status,
            source: format!("https://host.test/links/{gid}"),
            created: 100 - i as i64,
            ..Task::default()
        })
        .collect()
    }

    #[test]
    fn startup_shows_finished_tasks_and_keeps_trash_out_of_select_all() {
        let tasks = tasks();
        let mut list = ListState::default();
        assert_eq!(list.tab, Tab::All);
        assert_eq!(list.visible(&tasks), [0, 1, 2, 3, 4, 5]);
        list.toggle_all(&tasks);
        assert_eq!(list.selection(&tasks), ["a", "b", "c", "d", "e", "f"]);
    }

    #[test]
    fn primary_tabs_follow_sidebar_order_without_file_categories() {
        assert_eq!(
            Tab::PRIMARY,
            [Tab::All, Tab::Downloading, Tab::Finished, Tab::Trash]
        );
    }

    #[test]
    fn counts_and_visible_rows_share_the_same_tab_policy() {
        let tasks = tasks();
        let mut list = ListState::default();
        for (tab, expected) in [
            (Tab::Downloading, vec![0, 1, 2, 3]),
            (Tab::Finished, vec![4, 5]),
            (Tab::All, vec![0, 1, 2, 3, 4, 5]),
            (Tab::Trash, vec![6]),
            (Tab::Category(Category::Video), vec![0, 5]),
            (Tab::Category(Category::Music), vec![1]),
            (Tab::Category(Category::Archive), vec![3]),
            (Tab::Category(Category::Document), vec![2]),
            (Tab::Category(Category::Program), vec![4]),
            (Tab::Category(Category::Other), vec![]),
        ] {
            list.tab = tab;
            assert_eq!(tab.count(&tasks), expected.len());
            assert_eq!(list.visible(&tasks), expected);
        }
    }

    #[test]
    fn sidebar_counts_intersect_search_with_each_tab_independently() {
        let tasks = tasks();
        let mut list = ListState {
            tab: Tab::Category(Category::Music),
            query: "  mP4 ".into(),
            ..Default::default()
        };
        assert!(list.has_query());
        let counts = list.counts(&tasks);
        assert_eq!(counts.primary, [1, 1, 0, 1]);
        assert_eq!(counts.categories, [1, 0, 0, 0, 0, 0]);

        list.query = "LINKS/F".into();
        let counts = list.counts(&tasks);
        assert_eq!(counts.primary, [1, 0, 1, 0]);
        assert_eq!(counts.categories, [1, 0, 0, 0, 0, 0]);

        list.query = " \t\u{3000}".into();
        assert!(!list.has_query());
        let counts = list.counts(&tasks);
        assert_eq!(counts.primary, [6, 4, 2, 1]);
        assert_eq!(counts.categories, [2, 1, 1, 1, 1, 0]);
    }

    #[test]
    fn category_section_depends_on_non_trashed_tasks_even_when_search_hides_them() {
        let tasks = tasks();
        let list = ListState {
            query: "old".into(),
            ..Default::default()
        };
        let counts = list.counts(&tasks);
        assert!(counts.has_categories);
        assert_eq!(counts.primary, [0, 0, 0, 1]);
        assert_eq!(counts.categories, [0; 6]);

        let trash_only = list.counts(&tasks[6..]);
        assert!(!trash_only.has_categories);
        assert_eq!(trash_only.primary, [0, 0, 0, 1]);
        assert_eq!(trash_only.categories, [0; 6]);
        assert!(!list.counts(&[]).has_categories);
    }

    #[test]
    fn search_intersects_category_without_exposing_trashed_files() {
        let tasks = tasks();
        let mut list = ListState {
            tab: Tab::Category(Category::Video),
            query: " mP4 ".into(),
            ..Default::default()
        };
        assert_eq!(list.visible(&tasks), [0]);
        list.query = "LINKS/F".into();
        assert_eq!(list.visible(&tasks), [5]);
        list.query = "演示".into();
        assert!(list.visible(&tasks).is_empty());
        list.tab = Tab::All;
        assert_eq!(list.visible(&tasks), [2]);
        list.query = "old".into();
        assert!(list.visible(&tasks).is_empty());
    }

    #[test]
    fn sort_handles_ties_unknown_sizes_and_displayed_completion() {
        let mut tasks = tasks();
        tasks[0].total = 100;
        tasks[0].done = 5;
        tasks[1].total = 10;
        tasks[1].done = 4;
        tasks[2].total = 100;
        tasks[2].done = 5;
        let mut list = ListState {
            tab: Tab::Downloading,
            sort: Sort::Oldest,
            ..Default::default()
        };
        assert_eq!(list.visible(&tasks), [3, 2, 1, 0]);
        list.sort = Sort::Name;
        assert_eq!(list.visible(&tasks), [1, 0, 3, 2]);
        list.sort = Sort::Size;
        assert_eq!(list.visible(&tasks), [0, 2, 1, 3]);
        list.sort = Sort::Progress;
        list.tab = Tab::All;
        assert_eq!(list.visible(&tasks), [4, 5, 1, 0, 2, 3]);
    }

    #[test]
    fn progress_sort_distinguishes_the_last_bytes_of_large_downloads() {
        let mut tasks = tasks();
        tasks[0].total = 1 << 25;
        tasks[0].done = tasks[0].total - 1;
        tasks[1].total = u64::MAX;
        tasks[1].done = u64::MAX - 2;
        tasks[2].total = u64::MAX;
        tasks[2].done = u64::MAX - 1;
        let list = ListState {
            sort: Sort::Progress,
            ..Default::default()
        };
        // Complete, seeding, three distinct fractions, then unknown size.
        assert_eq!(list.visible(&tasks), [4, 5, 2, 1, 0, 3]);
    }

    #[test]
    fn ctrl_toggles_and_plain_click_replaces_by_id() {
        let mut tasks = tasks();
        let mut list = ListState::default();
        list.select(&tasks, "a", false, false);
        list.select(&tasks, "d", true, false);
        tasks.reverse();
        list.reconcile(&tasks);
        assert_eq!(list.selection(&tasks), ["a", "d"]);
        list.select(&tasks, "a", true, false);
        assert_eq!(list.selection(&tasks), ["d"]);
        list.select(&tasks, "b", false, false);
        list.select(&tasks, "b", false, false);
        assert_eq!(list.selection(&tasks), ["b"]);
        list.select(&tasks, "b", true, false);
        assert!(list.selection(&tasks).is_empty());
    }

    #[test]
    fn removing_a_different_selection_preserves_the_range_anchor() {
        let tasks = tasks();
        let mut list = ListState::default();
        list.select(&tasks, "a", false, false);
        list.select(&tasks, "b", true, false);
        list.select(&tasks, "a", true, false);
        list.select(&tasks, "d", false, true);
        assert_eq!(list.selection(&tasks), ["b", "c", "d"]);

        list.select(&tasks, "b", true, false);
        list.select(&tasks, "f", false, true);
        assert_eq!(list.selection(&tasks), ["f"]);
    }

    #[test]
    fn ranges_follow_display_order_and_keep_anchor_when_reversed() {
        let tasks = tasks();
        let mut list = ListState {
            tab: Tab::Downloading,
            sort: Sort::Name,
            ..Default::default()
        };
        list.select(&tasks, "d", false, false);
        list.select(&tasks, "b", false, true);
        assert_eq!(list.selection(&tasks), ["b", "a", "d"]);
        list.select(&tasks, "c", false, true);
        assert_eq!(list.selection(&tasks), ["d", "c"]);
        list.select(&tasks, "a", true, true);
        assert_eq!(list.selection(&tasks), ["a", "d", "c"]);
        list.clear();
        list.select(&tasks, "b", false, true);
        assert_eq!(list.selection(&tasks), ["b"]);
    }

    #[test]
    fn selection_revision_tracks_changes_even_when_the_count_stays_the_same() {
        let mut tasks = tasks();
        let mut list = ListState::default();
        let mut revision = list.selection_revision();
        let mut changed = |list: &ListState| {
            assert!(list.selection_revision() > revision);
            revision = list.selection_revision();
        };
        list.select(&tasks, "a", false, false);
        changed(&list);
        list.select(&tasks, "b", false, false);
        changed(&list);
        list.select(&tasks, "c", false, true);
        changed(&list);
        list.select(&tasks, "a", false, true);
        changed(&list);
        list.select(&tasks, "c", true, true);
        changed(&list);
        list.select(&tasks, "c", true, false);
        changed(&list);
        list.toggle_all(&tasks);
        changed(&list);
        tasks[0].status = Status::Removed;
        list.reconcile(&tasks);
        changed(&list);
        list.toggle_all(&tasks);
        changed(&list);
        list.toggle_all(&tasks);
        changed(&list);
        list.clear();
        changed(&list);
    }

    #[test]
    fn redundant_selection_and_refresh_keep_the_cached_selection_valid() {
        let tasks = tasks();
        let mut list = ListState::default();
        list.select(&tasks, "b", false, false);
        let revision = list.selection_revision();
        list.select(&tasks, "b", false, false);
        list.select(&tasks, "b", false, true);
        list.select(&tasks, "g", true, false);
        list.reconcile(&tasks);
        assert_eq!(list.selection_revision(), revision);
        list.clear();
        let revision = list.selection_revision();
        list.clear();
        list.toggle_all(&[]);
        assert_eq!(list.selection_revision(), revision);
    }

    #[test]
    fn select_all_is_limited_to_visible_rows_and_never_implicit_for_new_results() {
        let mut tasks = tasks();
        tasks[2].name = "archive.zip".into();
        let mut list = ListState {
            query: ".zip".into(),
            ..Default::default()
        };
        list.select(&tasks, "c", false, false);
        list.toggle_all(&tasks);
        assert_eq!(list.selection(&tasks), ["c", "d"]);
        list.query.clear();
        assert_eq!(list.selection(&tasks), ["c", "d"]);
        list.toggle_all(&tasks);
        assert_eq!(list.selection(&tasks), ["a", "b", "c", "d", "e", "f"]);
        list.toggle_all(&tasks);
        assert!(list.selection(&tasks).is_empty());
        list.toggle_all(&[]);
        assert!(list.selection(&tasks).is_empty());
    }

    #[test]
    fn stale_clicks_are_ignored_and_departed_anchors_are_forgotten() {
        let mut tasks = tasks();
        let mut list = ListState {
            tab: Tab::Downloading,
            ..Default::default()
        };
        list.select(&tasks, "b", false, false);
        list.select(&tasks, "g", false, false);
        list.select(&tasks, "missing", true, true);
        assert_eq!(list.selection(&tasks), ["b"]);
        tasks[1].status = Status::Complete;
        assert!(list.selection(&tasks).is_empty());
        assert!(list.targets(&tasks, true).is_empty());
        list.reconcile(&tasks);
        tasks[1].status = Status::Paused;
        list.select(&tasks, "d", false, true);
        assert_eq!(list.selection(&tasks), ["d"]);
    }

    #[test]
    fn bulk_controls_scope_by_selection_then_eligibility() {
        let tasks = tasks();
        let mut list = ListState {
            tab: Tab::All,
            ..Default::default()
        };
        assert_eq!(list.targets(&tasks, true), ["a", "d", "f"]);
        assert_eq!(list.targets(&tasks, false), ["b"]);
        list.select(&tasks, "c", false, false);
        assert!(list.targets(&tasks, true).is_empty());
        assert!(list.targets(&tasks, false).is_empty());
        list.select(&tasks, "a", true, false);
        list.select(&tasks, "b", true, false);
        assert_eq!(list.targets(&tasks, true), ["a"]);
        assert_eq!(list.targets(&tasks, false), ["b"]);
        list.query = "zip".into();
        assert!(list.targets(&tasks, true).is_empty());
        list.clear();
        assert_eq!(list.targets(&tasks, true), ["d"]);
        list.tab = Tab::Trash;
        list.query.clear();
        assert!(list.targets(&tasks, true).is_empty());
        assert!(list.targets(&tasks, false).is_empty());
    }
}
