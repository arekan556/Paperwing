//! The native profile owns one SQLite connection. The engine owns transfer
//! checkpoints. Persist identity and lifecycle changes, not every speed sample.
pub(crate) mod output;
mod recycle;

use crate::model::{Settings, Status, Task};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

// This database has its own identity and version, separate from the Tauri
// profile. Never initialize an existing database belonging to another app.
const APPLICATION_ID: u32 = 0x5046_4750;
const VERSION: u32 = 1;

pub struct Store {
    db: Connection,
    settings: Settings,
    transparency: u8,
    sounds_enabled: bool,
    tasks: Vec<Task>,
    index: HashMap<String, usize>,
    live: HashSet<String>,
    dismissed: HashSet<String>,
}

#[derive(Serialize, Deserialize)]
struct Details {
    path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    output_stamp: Option<output::Stamp>,
    done: u64,
    error: String,
    was_finished: bool,
}

impl Store {
    pub fn open(dir: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir).context("无法创建用户数据目录")?;
        let mut db = Connection::open(dir.join("history.db")).context("无法打开下载记录")?;
        initialize(&mut db)?;
        let mut settings: Settings = db
            .query_row("SELECT data FROM gpui_settings WHERE id=1", [], |row| {
                row.get::<_, String>(0)
            })
            .optional()?
            .map(|data| serde_json::from_str(&data))
            .transpose()
            .context("下载设置损坏")?
            .unwrap_or_default();
        // An offline build can replace a build with a built-in feed. This
        // must not lock the user out of the entire download history.
        let updates = &mut settings.extra.updates;
        #[cfg(windows)]
        {
            if !updates.full_url.is_empty()
                && crate::update::validate_mirror(&updates.full_url).is_err()
            {
                updates.full_url.clear();
                updates.automatic = false;
            }
            if (updates.automatic || !updates.source.is_empty())
                && crate::preferences::feed(updates.source()).is_err()
            {
                updates.automatic = false;
                updates.source.clear();
            }
        }
        #[cfg(not(windows))]
        {
            // A profile copied from Windows may still contain the Windows feed.
            // Keep custom addresses for a return trip, but never arm the installer.
            updates.automatic = false;
        }
        validate(&settings)?;
        // Old profiles have no appearance table. A missing or unreadable
        // cosmetic preference must not prevent transfers from resuming.
        let (transparency, sounds_enabled) = db
            .query_row(
                "SELECT transparency, sound_enabled FROM gpui_appearance
                 WHERE id=1 AND transparency BETWEEN 0 AND 100 AND sound_enabled IN (0,1)",
                [],
                |row| Ok((row.get::<_, u8>(0)?, row.get::<_, bool>(1)?)),
            )
            .unwrap_or((50, true));
        let dismissed = db
            .prepare("SELECT gid FROM gpui_dismissed")?
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let tasks = load_history(&db).context("读取下载记录失败，原始记录已保留")?;
        let mut store = Self {
            db,
            settings,
            transparency,
            sounds_enabled,
            tasks,
            index: HashMap::new(),
            live: HashSet::new(),
            dismissed,
        };
        store.reindex();
        Ok(store)
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn transparency(&self) -> u8 {
        self.transparency
    }

    pub fn sounds_enabled(&self) -> bool {
        self.sounds_enabled
    }

    pub fn save_appearance(&mut self, value: u8, sounds_enabled: bool) -> Result<()> {
        self.save_preferences(None, Some((value, sounds_enabled)))
    }

    pub fn save_settings(&mut self, settings: &Settings) -> Result<()> {
        self.save_preferences(Some(settings), None)
    }

    pub fn save_preferences(
        &mut self,
        settings: Option<&Settings>,
        appearance: Option<(u8, bool)>,
    ) -> Result<()> {
        if let Some(settings) = settings {
            validate(settings)?;
        }
        if let Some((value, _)) = appearance {
            ensure!(value <= 100, "透明度应为 0 至 100");
        }
        // Both tabs share a commit. A failed write in the second tab must
        // leave both SQLite and the published in-memory snapshot untouched.
        let tx = self.db.transaction()?;
        if let Some(settings) = settings {
            tx.execute(
                "INSERT INTO gpui_settings(id,data) VALUES(1,?1)
                 ON CONFLICT(id) DO UPDATE SET data=excluded.data",
                [serde_json::to_string(settings)?],
            )?;
        }
        if let Some((value, sounds_enabled)) = appearance {
            // Keep older profiles compatible until the first appearance save.
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS gpui_appearance (
                id INTEGER PRIMARY KEY CHECK(id=1),
                transparency INTEGER NOT NULL CHECK(transparency BETWEEN 0 AND 100),
                sound_enabled INTEGER NOT NULL DEFAULT 1 CHECK(sound_enabled IN (0,1))
             )",
            )?;
            tx.execute(
                "INSERT INTO gpui_appearance(id,transparency,sound_enabled) VALUES(1,?1,?2)
             ON CONFLICT(id) DO UPDATE SET transparency=excluded.transparency,
                sound_enabled=excluded.sound_enabled",
                params![value, sounds_enabled],
            )?;
        }
        tx.commit()?;
        if let Some(settings) = settings {
            self.settings = settings.clone();
        }
        if let Some((value, sounds_enabled)) = appearance {
            self.transparency = value;
            self.sounds_enabled = sounds_enabled;
        }
        Ok(())
    }

    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }

    pub fn task(&self, gid: &str) -> Option<&Task> {
        self.index.get(gid).and_then(|&i| self.tasks.get(i))
    }

    pub fn live(&self, gid: &str) -> bool {
        self.live.contains(gid)
    }

    pub fn disconnected(&mut self) {
        self.live.clear();
        for task in &mut self.tasks {
            clear_rates(task);
        }
    }

    fn reindex(&mut self) {
        self.tasks
            .sort_unstable_by(|a, b| b.created.cmp(&a.created).then_with(|| a.gid.cmp(&b.gid)));
        self.index = self
            .tasks
            .iter()
            .enumerate()
            .map(|(i, t)| (t.gid.clone(), i))
            .collect();
    }

    /// Accept a full successful snapshot only. An RPC failure is a disconnect,
    /// never an empty queue. Both protocol workers have to contribute.
    pub fn ingest(&mut self, snapshot: Vec<Task>) -> Result<()> {
        let mut incoming = HashMap::with_capacity(snapshot.len());
        for mut task in snapshot {
            ensure!(!task.gid.is_empty(), "引擎返回了空任务编号");
            if self.dismissed.contains(&task.gid) || task.status == Status::Removed {
                continue;
            }
            // A planned name or an inherited display path is never proof of
            // publication. Only the engine can identify a completed output.
            if !task.status.is_finished() || task.path.as_os_str().is_empty() {
                task.output_stamp = None;
            }
            if let Some(&i) = self.index.get(&task.gid) {
                let old = &self.tasks[i];
                task.created = old.created;
                if !old.source.is_empty()
                    && old.source != task.source
                    && !can_update_source(&old.source, &task)
                {
                    task.source.clone_from(&old.source);
                }
                if task.path.as_os_str().is_empty() {
                    task.path.clone_from(&old.path);
                }
            }
            incoming.insert(task.gid.clone(), task);
        }
        let live: HashSet<_> = incoming.keys().cloned().collect();
        for previous in &self.tasks {
            if (previous.status.is_running() || previous.status == Status::Paused)
                && !live.contains(&previous.gid)
            {
                let mut missing = previous.clone();
                retire(&mut missing);
                incoming.insert(missing.gid.clone(), missing);
            }
        }

        let mut writes = incoming
            .values()
            .filter(|task| {
                self.index.get(&task.gid).is_none_or(|&i| {
                    let old = &self.tasks[i];
                    old.status != task.status
                        || old.name != task.name
                        || old.path != task.path
                        || old.output_stamp != task.output_stamp
                        || old.source != task.source
                        || old.total != task.total
                        || old.error != task.error
                        || (matches!(task.status, Status::Complete | Status::Error)
                            && old.done != task.done)
                })
            })
            .peekable();
        if writes.peek().is_some() {
            let tx = self.db.transaction()?;
            for task in writes {
                upsert(&tx, task, false)?;
            }
            tx.commit()?;
        }

        // The in-memory view is only published after all writes succeeded.
        self.live = live;
        for (gid, task) in incoming {
            if let Some(&i) = self.index.get(&gid) {
                self.tasks[i] = task;
            } else {
                self.tasks.push(task);
            }
        }
        if self.index.len() != self.tasks.len() {
            self.reindex();
        }
        Ok(())
    }

    pub fn trash(&mut self, gids: &[String]) -> Result<()> {
        self.edit(gids, Edit::Trash)
    }

    pub fn restore(&mut self, gids: &[String]) -> Result<()> {
        self.edit(gids, Edit::Restore)
    }

    pub fn forget(&mut self, gids: &[String]) -> Result<()> {
        self.edit(gids, Edit::Forget)
    }

    /// These edits affect records only. They never remove files or submit work.
    fn edit(&mut self, gids: &[String], action: Edit) -> Result<()> {
        let mut changed = Vec::new();
        let targets: HashSet<_> = gids.iter().collect();
        let tx = self.db.transaction()?;
        for &gid in &targets {
            let Some(&i) = self.index.get(gid) else {
                continue;
            };
            let mut task = self.tasks[i].clone();
            match action {
                Edit::Trash if task.status != Status::Removed => {
                    let finished = task.status.is_finished();
                    task.status = Status::Removed;
                    clear_rates(&mut task);
                    upsert(&tx, &task, finished)?;
                }
                Edit::Restore if task.status == Status::Removed => {
                    let finished: bool = tx.query_row(
                        "SELECT json_extract(meta,'$.was_finished') FROM download_history WHERE gid=?1",
                        [gid], |row| row.get(0),
                    )?;
                    task.status = if finished {
                        Status::Complete
                    } else {
                        Status::Error
                    };
                    if !finished && task.error.is_empty() {
                        task.error = "任务已停止，请重试".into();
                    }
                    upsert(&tx, &task, false)?;
                }
                Edit::Forget => {
                    tx.execute("DELETE FROM download_history WHERE gid=?1", [gid])?;
                }
                _ => continue,
            }
            // A delayed engine snapshot may still include an archived result.
            // Keep only the opaque ID so a delayed poll cannot recreate it.
            tx.execute(
                "INSERT OR IGNORE INTO gpui_dismissed(gid) VALUES(?1)",
                [gid],
            )?;
            changed.push((i, task));
        }
        tx.commit()?;
        for (i, task) in changed {
            self.live.remove(&task.gid);
            self.dismissed.insert(task.gid.clone());
            self.tasks[i] = task;
        }
        if matches!(action, Edit::Forget) {
            self.tasks.retain(|task| !targets.contains(&task.gid));
            self.reindex();
        }
        Ok(())
    }
}

enum Edit {
    Trash,
    Restore,
    Forget,
}

pub(crate) fn validate(settings: &Settings) -> Result<()> {
    settings.extra.validate()?;
    crate::model::validate_directory(&settings.directory)?;
    ensure!(
        (1..=32).contains(&settings.concurrent),
        "同时下载任务数应为 1 至 32"
    );
    ensure!(
        (1..=16).contains(&settings.connections),
        "连接数应为 1 至 16"
    );
    ensure!(
        settings.download_limit.max(settings.upload_limit) <= 1_000_000 * 1024,
        "传输速度限制超出范围"
    );
    Ok(())
}

fn can_update_source(previous: &str, task: &Task) -> bool {
    if task.gid.starts_with("http-") {
        return !task.source.is_empty();
    }
    // A restored local torrent may report a magnet. Keep its original path.
    // For magnets, rebuild only so= on the old URI and compare byte-for-byte.
    // This also preserves the exact info hash, tracker escapes and fragment.
    if !task.gid.starts_with("bt-") || !previous.starts_with("magnet:") {
        return false;
    }
    let Some((_, files)) = crate::model::magnet_key(&task.source) else {
        return false;
    };
    crate::engine::bt::source_with_selection(previous, files.as_deref())
        .is_ok_and(|expected| expected == task.source)
}

fn clear_rates(task: &mut Task) {
    task.speed = 0;
    task.upload = 0;
    task.connections = 0;
}

fn retire(task: &mut Task) {
    clear_rates(task);
    match task.status {
        Status::Seeding => task.status = Status::Complete,
        Status::Active | Status::Waiting | Status::Paused => {
            task.status = Status::Error;
            task.error = "下载会话中未找到此任务，请重试".into();
        }
        _ => {}
    }
}

fn initialize(db: &mut Connection) -> Result<()> {
    let id: u32 = db.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let version: u32 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if id == 0 && version == 0 {
        let empty: bool = db.query_row(
            "SELECT NOT EXISTS(SELECT 1 FROM sqlite_master)",
            [],
            |row| row.get(0),
        )?;
        ensure!(empty, "无法识别已有数据库，未更改原始记录");
        let tx = db.transaction()?;
        tx.execute_batch(include_str!("storage/schema.sql"))?;
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
        tx.pragma_update(None, "user_version", VERSION)?;
        tx.commit()?;
    } else {
        ensure!(
            id == APPLICATION_ID && version == VERSION,
            "不支持此数据库版本 ({version})，未更改原始记录"
        );
    }
    db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON;")?;
    Ok(())
}

fn upsert(tx: &Transaction<'_>, task: &Task, was_finished: bool) -> Result<()> {
    let status = match task.status {
        Status::Active => "active",
        Status::Waiting => "waiting",
        Status::Paused => "paused",
        Status::Complete => "complete",
        Status::Seeding => "seeding",
        Status::Error => "error",
        Status::Removed => "removed",
    };
    let details = Details {
        path: task.path.clone(),
        output_stamp: task.output_stamp.clone(),
        done: task.done,
        error: task.error.clone(),
        was_finished,
    };
    tx.prepare_cached(
        "INSERT INTO download_history(gid,name,uri,dir,total_length,status,added_at,meta)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(gid) DO UPDATE SET name=excluded.name,uri=excluded.uri,
            dir=excluded.dir,total_length=excluded.total_length,status=excluded.status,meta=excluded.meta"
    )?.execute(params![
        task.gid, task.name, task.source, task.path.parent().and_then(Path::to_str),
        task.total, status, task.created, serde_json::to_string(&details)?,
    ])?;
    Ok(())
}

fn load_history(db: &Connection) -> Result<Vec<Task>> {
    let mut query =
        db.prepare("SELECT gid,name,uri,total_length,status,added_at,meta FROM download_history")?;
    let mut rows = query.query([])?;
    let mut tasks = Vec::new();
    while let Some(row) = rows.next()? {
        let status = match row.get::<_, String>(4)?.as_str() {
            "active" => Status::Active,
            "waiting" => Status::Waiting,
            "paused" => Status::Paused,
            "complete" => Status::Complete,
            "seeding" => Status::Seeding,
            "error" => Status::Error,
            "removed" => Status::Removed,
            _ => bail!("无法识别下载状态"),
        };
        let details: Details = serde_json::from_str(&row.get::<_, String>(6)?)?;
        let mut task = Task {
            gid: row.get(0)?,
            name: row.get(1)?,
            source: row.get(2)?,
            path: details.path,
            output_stamp: details.output_stamp,
            status,
            total: row.get(3)?,
            done: details.done,
            error: details.error,
            created: row.get(5)?,
            ..Default::default()
        };
        retire(&mut task);
        tasks.push(task);
    }
    Ok(tasks)
}

#[cfg(test)]
mod tests;
