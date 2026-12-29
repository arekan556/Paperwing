//! The session outlives its window. Only this worker writes the profile and
//! forwards committed changes to GPUI. A close drains every queued action and
//! transfer acknowledgment before releasing the single-instance lock.
mod additions;
#[cfg(test)]
mod admission_tests;
mod preference_save;
#[cfg(test)]
mod recycle_tests;
#[cfg(test)]
mod transfer_tests;

use crate::{
    bridge::{self, Incoming},
    engine::{self, Command, Event},
    model::{Settings, Status, Submission, Task},
    storage::Store,
};
use additions::Additions;
use anyhow::{Context, Result};
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    thread,
    time::Duration,
};

/// An immutable render snapshot; none of its methods can block on SQLite.
pub struct Catalog {
    settings: Settings,
    transparency: u8,
    sounds_enabled: bool,
    tasks: Vec<Task>,
    live: HashSet<String>,
}
impl From<&Store> for Catalog {
    fn from(store: &Store) -> Self {
        Self {
            settings: store.settings().clone(),
            transparency: store.transparency(),
            sounds_enabled: store.sounds_enabled(),
            tasks: store.tasks().to_vec(),
            live: store
                .tasks()
                .iter()
                .filter(|t| store.live(&t.gid))
                .map(|t| t.gid.clone())
                .collect(),
        }
    }
}
impl Catalog {
    pub fn transparency(&self) -> u8 {
        self.transparency
    }
    pub fn sounds_enabled(&self) -> bool {
        self.sounds_enabled
    }
    pub fn settings(&self) -> &Settings {
        &self.settings
    }
    pub fn tasks(&self) -> &[Task] {
        &self.tasks
    }
    pub fn live(&self, id: &str) -> bool {
        self.live.contains(id)
    }
}

/// An explicit submit (manual send or clipboard) survives cancellation of
/// any automatic browser transfers merged into the same selected row.
#[derive(Debug)]
pub struct IncomingTask {
    pub item: Submission,
    pub receipts: Vec<String>,
    pub independent: bool,
}

#[derive(Debug)]
pub enum Request {
    Engine(Command),
    ReceiveBatch(Vec<IncomingTask>),
    Appearance(u8, bool),
    CloseChoice(bool),
    Preferences(Settings, u8, bool),
    Retry(String, Command),
    Archive(Vec<String>),
    Restore(Vec<String>),
    Forget(Vec<String>),
    #[cfg(any(windows, test))]
    Purge(Vec<String>),
}

pub enum Update {
    Browser(Incoming),
    AppearanceSaved(std::result::Result<u8, String>),
    CloseChoiceSaved(std::result::Result<bool, String>),
    Refresh(Catalog),
    Ready,
    Offline(String),
    Error(String),
    PreferencesFailed(String),
    Added(usize),
    Removed(usize),
    Configured,
    SourceChanged {
        gid: String,
        retained: bool,
    },
    SourceConflict {
        gid: String,
        source: String,
        reason: String,
        done: u64,
        total: Option<u64>,
    },
    SourceChangeFailed {
        gid: String,
        error: String,
    },
    Edited(&'static str),
}

struct Journal {
    profile: PathBuf,
    store: Store,
    out: Sender<Update>,
    additions: Additions,
    preferences: Option<PendingPreferences>,
    starting: bool,
}

enum PendingPreferences {
    Save(Settings, Option<(u8, bool)>),
    // The engine accepted the new limits but the SQLite transaction failed.
    // Wait for the original values before unlocking the settings dialog.
    Revert(String),
}

fn durable<T>(mut write: impl FnMut() -> Result<T>) -> Result<T> {
    // In particular, a transient busy database must not permanently drop the
    // only final snapshot of a completed download.
    let mut delay = Duration::from_millis(50);
    for _ in 0..3 {
        match write() {
            Ok(value) => return Ok(value),
            Err(error) if !error.is::<rusqlite::Error>() => return Err(error),
            Err(_) => {
                thread::sleep(delay);
                delay *= 2;
            }
        }
    }
    write().context("无法保存用户数据")
}

impl Journal {
    fn notify(&self, update: Update) {
        // Losing the window is a normal part of graceful shutdown.
        let _ = self.out.send(update);
    }
    fn refresh(&mut self) {
        self.additions.progress.refresh(&self.profile, &self.store);
        self.notify(Update::Refresh(Catalog::from(&self.store)));
    }
    fn record(&mut self, event: Event, commands: Option<&Sender<Command>>) -> Result<()> {
        match event {
            Event::Ready(_name) => self.starting = true,
            Event::Snapshot(tasks) => {
                if let Err(error) = durable(|| self.store.ingest(tasks.clone())) {
                    self.cancel_additions();
                    return Err(error);
                }
                self.confirm_additions()?;
                self.refresh();
                if self.starting {
                    self.starting = false;
                    self.notify(Update::Ready);
                }
            }
            Event::Offline(error) => {
                self.cancel_additions();
                self.preferences = None;
                self.store.disconnected();
                self.refresh();
                self.notify(Update::Offline(error));
            }
            Event::Error(error) => self.notify(Update::Error(error)),
            Event::ConfigureFailed(error) => self.configure_failed(error)?,
            Event::SourceChanged { gid, retained } => {
                self.notify(Update::SourceChanged { gid, retained })
            }
            Event::SourceConflict {
                gid,
                source,
                reason,
                done,
                total,
            } => self.notify(Update::SourceConflict {
                gid,
                source,
                reason,
                done,
                total,
            }),
            Event::SourceChangeFailed { gid, error } => {
                self.notify(Update::SourceChangeFailed { gid, error })
            }
            Event::Configured(settings) => self.configured(settings, commands)?,
            Event::Added(gids) => self.added(gids),
            Event::Removed(gids) => {
                if !gids.is_empty() {
                    durable(|| self.store.trash(&gids))?;
                    self.refresh();
                }
                self.notify(Update::Removed(gids.len()));
            }
        }
        Ok(())
    }

    fn delete_recycled(&mut self, ids: &[String], with_files: bool) {
        let result = if with_files {
            // Never automatically repeat destructive filesystem work.
            self.store.delete_recycled(&self.profile, ids, true)
        } else {
            durable(|| self.store.delete_recycled(&self.profile, ids, false))
        };
        self.refresh();
        let notice = match result {
            Ok(_) if !with_files => Update::Edited("已永久删除记录，下载文件已保留"),
            Ok(0) => Update::Edited("已永久删除记录，没有需要删除的本地文件"),
            Ok(_) => Update::Edited("已永久删除记录和本地文件"),
            Err(error) => {
                let message = if with_files {
                    format!("{error:#}。记录已保留，可取消勾选后仅删除记录")
                } else {
                    format!("未能删除回收站记录：{error:#}")
                };
                self.notify(Update::Error(message));
                // Error alone can also come from unrelated transfers. Settle
                // this request without clearing selection or hiding the error.
                Update::Removed(0)
            }
        };
        self.notify(notice);
    }

    fn edit(&mut self, op: Request, commands: &Sender<Command>) -> Result<()> {
        if self.preferences.is_some()
            && matches!(
                &op,
                Request::Preferences(..)
                    | Request::Appearance(..)
                    | Request::Engine(Command::Configure(_))
            )
        {
            self.notify(Update::Error("正在保存设置".into()));
            return Ok(());
        }
        let send = |command| {
            commands
                .send(command)
                .map_err(|_| anyhow::anyhow!("引擎已退出"))
        };
        let text = match op {
            Request::ReceiveBatch(items) => return self.submit_incoming(items, commands),
            Request::Engine(Command::Add(batch)) => return self.submit(batch, commands),
            Request::Engine(Command::Pause(ids) | Command::Resume(ids)) if ids.is_empty() => {
                return Ok(());
            }
            Request::Retry(old, Command::Add(batch)) => {
                return self.resubmit(old, batch, commands);
            }
            Request::Engine(Command::Configure(settings)) => {
                return self.save_preferences(settings, None, commands);
            }
            Request::Preferences(settings, value, sounds) => {
                if value > 100 {
                    self.notify(Update::PreferencesFailed("透明度应为 0 至 100".into()));
                    return Ok(());
                }
                return self.save_preferences(settings, Some((value, sounds)), commands);
            }
            Request::CloseChoice(tray) => {
                if self.preferences.is_some() {
                    self.notify(Update::CloseChoiceSaved(Err(
                        "正在保存设置，请稍后再试".into()
                    )));
                    return Ok(());
                }
                let mut settings = self.store.settings().clone();
                settings.close_to_tray = tray;
                settings.close_choice_made = true;
                // This belongs to the window. Do not reconfigure network workers
                // or flush unrelated pending form fields when closing.
                let result = durable(|| self.store.save_settings(&settings))
                    .map(|()| tray)
                    .map_err(|_| "未能保存关闭方式，请重试".to_string());
                if result.is_ok() {
                    self.refresh();
                }
                self.notify(Update::CloseChoiceSaved(result));
                return Ok(());
            }
            Request::Appearance(value, sounds_enabled) => {
                // Never submit an engine reconfiguration or stop a transfer
                // because a display preference could not be persisted.
                let result = durable(|| self.store.save_appearance(value, sounds_enabled))
                    .map(|()| value)
                    .map_err(|error| format!("无法保存外观和提示音：{error:#}"));
                if result.is_ok() {
                    self.refresh();
                }
                self.notify(Update::AppearanceSaved(result));
                return Ok(());
            }
            Request::Engine(command) | Request::Retry(_, command) => return send(command),
            Request::Restore(ids) => {
                durable(|| self.store.restore(&ids))?;
                "已还原记录，未完成的任务可以重试"
            }
            Request::Forget(ids) => {
                self.delete_recycled(&ids, false);
                return Ok(());
            }
            #[cfg(any(windows, test))]
            Request::Purge(ids) => {
                self.delete_recycled(&ids, true);
                return Ok(());
            }
            Request::Archive(ids) => {
                let (live, history): (Vec<_>, Vec<_>) =
                    ids.into_iter().partition(|id| self.store.live(id));
                if !history.is_empty() {
                    durable(|| self.store.trash(&history))?;
                    self.refresh();
                }
                if !live.is_empty() {
                    return send(Command::Remove(live));
                }
                self.notify(Update::Removed(history.len()));
                return Ok(());
            }
        };
        self.refresh();
        self.notify(Update::Edited(text));
        Ok(())
    }

    fn serve(
        &mut self,
        requests: Receiver<Request>,
        commands: &Sender<Command>,
        events: &Receiver<Event>,
    ) -> Result<()> {
        let mut inbox_check = std::time::Instant::now();
        loop {
            // Bound each pass so a busy transfer cannot delay a pause or close.
            for _ in 0..64 {
                match events.try_recv() {
                    Ok(event) => self.record(event, Some(commands))?,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => anyhow::bail!("下载引擎意外退出"),
                }
            }
            if inbox_check.elapsed() >= Duration::from_millis(125) {
                inbox_check = std::time::Instant::now();
                self.additions.progress.tick(&self.profile, &self.store);
                if self.profile.join("inbox").is_dir() {
                    // Deliver a burst together. Keep pause, exit and progress
                    // responsive even if many browser windows are sending at once.
                    for _ in 0..16 {
                        match bridge::take(&self.profile) {
                            Ok(Some(draft)) => self.deliver_draft(draft),
                            Ok(None) => break,
                            Err(err) => {
                                self.notify(Update::Error(format!("浏览器任务读取失败：{err}")));
                                break;
                            }
                        }
                    }
                }
            }
            match requests.recv_timeout(Duration::from_millis(25)) {
                Ok(Request::Engine(Command::Shutdown)) | Err(RecvTimeoutError::Disconnected) => {
                    return Ok(());
                }
                Ok(request) => self.edit(request, commands)?,
                Err(RecvTimeoutError::Timeout) => (),
            }
        }
    }
}

pub fn run(
    root: PathBuf,
    store: Store,
    requests: Receiver<Request>,
    out: Sender<Update>,
) -> Result<()> {
    let settings = store.settings().clone();
    let (commands, input) = mpsc::channel();
    let (output, events) = mpsc::channel();
    let inbox_root = root.clone();
    let engine = thread::Builder::new()
        .name("paperwing-router".into())
        .spawn(move || engine::run(root, settings, input, output))?;
    let mut journal = Journal {
        profile: inbox_root,
        store,
        out,
        additions: Additions::default(),
        preferences: None,
        starting: true,
    };
    let mut result = journal.serve(requests, &commands, &events);
    journal.close_drafts();
    if result.is_err() {
        journal.cancel_additions();
    }
    let _ = commands.send(Command::Shutdown);
    drop(commands);
    // This loop is deliberately independent of GPUI and its window lifetime.
    for event in events {
        let recorded = journal.record(event, None);
        if result.is_ok() {
            result = recorded;
        }
    }
    if engine.join().is_err() {
        result = Err(anyhow::anyhow!("下载引擎异常退出"));
    }
    if let Err(err) = &result {
        journal.notify(Update::Offline(format!("{err:#}")));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn journal_for_test(root: &std::path::Path) -> Result<(Journal, Receiver<Update>)> {
        let (out, updates) = mpsc::channel();
        Ok((
            Journal {
                profile: root.to_owned(),
                store: Store::open(root)?,
                out,
                additions: Additions::default(),
                preferences: None,
                starting: false,
            },
            updates,
        ))
    }

    #[test]
    fn close_choice_commits_only_the_window_preference_before_ack() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let (mut journal, events) = journal_for_test(dir.path())?;
        let (commands, rx) = mpsc::channel();
        let mut saved = journal.store.settings().clone();
        saved.download_limit = 432_123;
        saved.connections = 3;
        journal
            .store
            .save_preferences(Some(&saved), Some((77, false)))?;
        journal.edit(Request::CloseChoice(false), &commands)?;
        saved.close_choice_made = true;
        saved.close_to_tray = false;
        assert!(
            matches!(events.try_recv()?,Update::Refresh(c) if c.settings()==&saved && c.transparency()==77 && !c.sounds_enabled())
        );
        assert!(matches!(
            events.try_recv()?,
            Update::CloseChoiceSaved(Ok(false))
        ));
        assert!(rx.try_recv().is_err());
        assert_eq!(Store::open(dir.path())?.settings(), &saved);
        Ok(())
    }

    #[test]
    fn an_unrelated_resume_error_does_not_discard_an_inflight_save() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (mut journal, updates) = journal_for_test(root.path())?;
        let (commands, engine) = mpsc::channel();
        let settings = Settings {
            directory: root.path().join("downloads"),
            concurrent: 3,
            ..Default::default()
        };
        journal.edit(Request::Preferences(settings.clone(), 72, false), &commands)?;
        assert!(matches!(engine.try_recv()?, Command::Configure(actual) if actual==settings));
        journal.record(
            Event::Error("earlier resume failed".into()),
            Some(&commands),
        )?;
        assert!(
            matches!(updates.try_recv()?,Update::Error(reason) if reason=="earlier resume failed")
        );
        assert!(journal.preferences.is_some());
        assert!(updates.try_recv().is_err());
        journal.record(Event::Configured(settings.clone()), Some(&commands))?;
        assert!(journal.preferences.is_none());
        assert!(
            matches!(updates.try_recv()?, Update::Refresh(c) if c.settings()==&settings && c.transparency()==72 && !c.sounds_enabled())
        );
        assert!(matches!(updates.try_recv()?, Update::Configured));
        assert!(updates.try_recv().is_err());
        drop(journal);
        let saved = Store::open(root.path())?;
        assert_eq!(saved.settings(), &settings);
        assert_eq!(saved.transparency(), 72);
        assert!(!saved.sounds_enabled());
        Ok(())
    }

    #[test]
    fn invalid_and_uncommitted_settings_use_the_dedicated_rejection_channel() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (mut journal, updates) = journal_for_test(root.path())?;
        let (commands, engine) = mpsc::channel();
        let old = journal.store.settings().clone();
        let invalid = Settings {
            connections: 0,
            ..old.clone()
        };
        journal.edit(Request::Preferences(invalid, 30, true), &commands)?;
        assert!(matches!(updates.try_recv()?, Update::PreferencesFailed(_)));
        assert!(engine.try_recv().is_err() && journal.preferences.is_none());
        let settings = Settings {
            concurrent: 2,
            ..old.clone()
        };
        journal.edit(
            Request::Engine(Command::Configure(settings.clone())),
            &commands,
        )?;
        assert!(matches!(engine.try_recv()?, Command::Configure(_)));
        let db = rusqlite::Connection::open(root.path().join("history.db"))?;
        db.execute_batch(
            "CREATE TRIGGER refuse_settings BEFORE INSERT ON gpui_settings
             BEGIN SELECT RAISE(ABORT,'read only'); END;",
        )?;
        journal.record(Event::Configured(settings), Some(&commands))?;
        assert!(matches!(engine.try_recv()?, Command::Configure(actual) if actual==old));
        assert!(updates.try_recv().is_err());
        journal.record(Event::Configured(old.clone()), Some(&commands))?;
        assert!(matches!(updates.try_recv()?, Update::PreferencesFailed(_)));
        assert_eq!(journal.store.settings(), &old);
        assert!(updates.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn unified_preferences_wait_for_the_engine_and_discard_rejected_changes() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (mut journal, updates) = journal_for_test(root.path())?;
        let (commands, engine) = mpsc::channel();
        let settings = Settings {
            directory: root.path().join("downloads"),
            ..Default::default()
        };
        journal.edit(
            Request::Preferences(settings.clone(), 101, false),
            &commands,
        )?;
        assert!(matches!(updates.try_recv()?, Update::PreferencesFailed(_)));
        assert!(engine.try_recv().is_err());
        for response in [
            Event::ConfigureFailed("rejected".into()),
            Event::Offline("offline".into()),
        ] {
            journal.edit(Request::Preferences(settings.clone(), 0, false), &commands)?;
            assert!(matches!(engine.try_recv()?, Command::Configure(s) if s == settings));
            assert!(updates.try_recv().is_err());
            journal.record(response, Some(&commands))?;
            assert!(journal.preferences.is_none());
            assert!(matches!(
                updates.try_recv()?,
                Update::PreferencesFailed(_) | Update::Refresh(_)
            ));
            journal.record(Event::Configured(settings.clone()), Some(&commands))?;
            assert_ne!(journal.store.settings(), &settings);
            assert_eq!(journal.store.transparency(), 50);
            assert!(journal.store.sounds_enabled());
            while updates.try_recv().is_ok() {}
        }
        journal.edit(
            Request::Engine(Command::Configure(settings.clone())),
            &commands,
        )?;
        assert!(matches!(engine.try_recv()?, Command::Configure(s) if s == settings));
        journal.record(Event::Configured(settings.clone()), Some(&commands))?;
        assert!(
            matches!(updates.try_recv()?, Update::Refresh(c) if c.transparency() == 50 && c.sounds_enabled())
        );
        assert!(matches!(updates.try_recv()?, Update::Configured));
        journal.edit(Request::Preferences(settings.clone(), 87, false), &commands)?;
        assert!(matches!(engine.try_recv()?, Command::Configure(s) if s == settings));
        journal.record(Event::Configured(settings.clone()), Some(&commands))?;
        assert!(
            matches!(updates.try_recv()?, Update::Refresh(c) if c.transparency() == 87 && !c.sounds_enabled() && c.settings() == &settings)
        );
        assert!(matches!(updates.try_recv()?, Update::Configured));
        assert!(updates.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn failed_combined_write_restores_engine_limits_without_a_success_notice() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (mut journal, updates) = journal_for_test(root.path())?;
        let (commands, engine) = mpsc::channel();
        let old = journal.store.settings().clone();
        let settings = Settings {
            concurrent: 2,
            ..old.clone()
        };
        journal.store.save_appearance(13, true)?;
        let db = rusqlite::Connection::open(root.path().join("history.db"))?;
        db.execute_batch(
            "CREATE TRIGGER refuse BEFORE UPDATE ON gpui_appearance
             BEGIN SELECT RAISE(ABORT,'read only'); END;",
        )?;
        journal.edit(Request::Preferences(settings.clone(), 0, false), &commands)?;
        assert!(matches!(engine.try_recv()?, Command::Configure(s) if s == settings));
        journal.record(Event::Configured(settings), Some(&commands))?;
        assert!(matches!(engine.try_recv()?, Command::Configure(s) if s == old));
        assert!(updates.try_recv().is_err());
        journal.record(Event::Error("unrelated transfer".into()), Some(&commands))?;
        assert!(matches!(updates.try_recv()?, Update::Error(_)));
        assert!(matches!(
            journal.preferences,
            Some(PendingPreferences::Revert(_))
        ));
        journal.record(Event::Configured(old.clone()), Some(&commands))?;
        assert!(matches!(updates.try_recv()?, Update::PreferencesFailed(_)));
        assert!(updates.try_recv().is_err());
        assert_eq!(journal.store.settings(), &old);
        assert_eq!(journal.store.transparency(), 13);
        assert!(journal.store.sounds_enabled());
        Ok(())
    }

    #[test]
    fn combined_save_survives_shutdown_without_a_window() -> Result<()> {
        let root = tempfile::tempdir()?;
        let settings = Settings {
            directory: root.path().join("combined"),
            concurrent: 3,
            ..Default::default()
        };
        let (commands, input) = mpsc::channel();
        let (output, events) = mpsc::channel();
        drop(events);
        commands
            .send(Request::Preferences(settings.clone(), 0, false))
            .expect("queue preferences");
        commands
            .send(Request::Engine(Command::Shutdown))
            .expect("shutdown");
        run(
            root.path().to_owned(),
            Store::open(root.path())?,
            input,
            output,
        )?;
        let reopened = Store::open(root.path())?;
        assert_eq!(reopened.settings(), &settings);
        assert_eq!(reopened.transparency(), 0);
        assert!(!reopened.sounds_enabled());
        Ok(())
    }

    #[test]
    fn appearance_errors_are_local_and_a_success_publishes_the_snapshot_first() -> Result<()> {
        let root = tempfile::tempdir()?;
        let (mut journal, updates) = journal_for_test(root.path())?;
        let (commands, engine) = mpsc::channel();
        journal.edit(Request::Appearance(101, false), &commands)?;
        assert!(matches!(
            updates.try_recv()?,
            Update::AppearanceSaved(Err(_))
        ));
        assert_eq!(journal.store.transparency(), 50);
        assert!(journal.store.sounds_enabled());
        journal.edit(Request::Appearance(100, false), &commands)?;
        assert!(
            matches!(updates.try_recv()?, Update::Refresh(c) if c.transparency() == 100 && !c.sounds_enabled())
        );
        assert!(matches!(
            updates.try_recv()?,
            Update::AppearanceSaved(Ok(100))
        ));
        assert!(engine.try_recv().is_err());
        Ok(())
    }

    #[test]
    fn close_without_polling_the_ui_drains_configure_add_and_remove() -> Result<()> {
        let root = tempfile::tempdir()?;
        let directory = root.path().join("downloads");
        let settings = Settings {
            directory: directory.clone(),
            concurrent: 3,
            ..Default::default()
        };
        let store = Store::open(root.path())?;
        let (commands, input) = mpsc::channel();
        let (output, events) = mpsc::channel();
        drop(events);
        commands
            .send(Request::Appearance(0, false))
            .expect("queue appearance");
        commands
            .send(Request::Engine(Command::Configure(settings.clone())))
            .expect("queue request");
        commands
            .send(Request::Engine(Command::Add(vec![Submission {
                directory,
                filename: None,
                files: None,
                paused: true,
                source: "http://127.0.0.1:1/test.bin".into(),
            }])))
            .expect("queue request");
        commands
            .send(Request::Engine(Command::Shutdown))
            .expect("queue request");
        run(root.path().to_owned(), store, input, output)?;
        let store = Store::open(root.path())?;
        assert_eq!(store.transparency(), 0);
        assert!(!store.sounds_enabled());
        assert_eq!(store.settings(), &settings);
        assert_eq!(store.tasks().len(), 1);
        let gid = store.tasks()[0].gid.clone();

        let (commands, input) = mpsc::channel();
        let (output, events) = mpsc::channel();
        let folder = root.path().to_owned();
        let session = thread::spawn(move || run(folder, store, input, output));
        while !matches!(events.recv_timeout(Duration::from_secs(5))?, Update::Ready) {}
        drop(events);
        commands
            .send(Request::Archive(vec![gid]))
            .expect("queue request");
        drop(commands);
        session.join().expect("manager")?;
        let store = Store::open(root.path())?;
        assert_eq!(store.tasks()[0].status, Status::Removed);
        Ok(())
    }
    #[test]
    fn a_transient_write_failure_retries_without_a_new_snapshot() -> Result<()> {
        let mut attempts = 0;
        durable(|| {
            attempts += 1;
            if attempts == 1 {
                return Err(rusqlite::Error::InvalidQuery.into());
            }
            Ok(())
        })?;
        assert_eq!(attempts, 2);
        Ok(())
    }
}
