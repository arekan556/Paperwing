//! An asynchronous transfer error is not a response to Configure. Only a
//! matching engine acknowledgment or an explicit rejection settles a save.
use super::{Command, Journal, PendingPreferences, Result, Sender, Settings, Update, durable};

impl Journal {
    pub(super) fn save_preferences(
        &mut self,
        settings: Settings,
        appearance: Option<(u8, bool)>,
        commands: &Sender<Command>,
    ) -> Result<()> {
        if let Err(error) = crate::storage::validate(&settings) {
            self.notify(Update::PreferencesFailed(format!("{error:#}")));
            return Ok(());
        }
        if commands.send(Command::Configure(settings.clone())).is_err() {
            self.notify(Update::PreferencesFailed("下载引擎已退出".into()));
            anyhow::bail!("下载引擎已退出");
        }
        self.preferences = Some(PendingPreferences::Save(settings, appearance));
        Ok(())
    }

    pub(super) fn configure_failed(&mut self, error: String) -> Result<()> {
        match self.preferences.take() {
            Some(PendingPreferences::Save(..)) => {
                self.notify(Update::PreferencesFailed(error));
            }
            Some(PendingPreferences::Revert(reason)) => {
                let message = format!("{reason}。引擎无法恢复原设置：{error}");
                self.notify(Update::PreferencesFailed(message.clone()));
                anyhow::bail!("{message}");
            }
            // A disconnect already cleared the pending transaction.
            None => {}
        }
        Ok(())
    }

    pub(super) fn configured(
        &mut self,
        settings: Settings,
        commands: Option<&Sender<Command>>,
    ) -> Result<()> {
        let (expected, appearance) = match self.preferences.take() {
            Some(PendingPreferences::Save(expected, appearance)) => (expected, appearance),
            Some(PendingPreferences::Revert(message)) => {
                if &settings != self.store.settings() {
                    self.notify(Update::PreferencesFailed("引擎未恢复原设置".into()));
                    anyhow::bail!("引擎未恢复原设置");
                }
                self.notify(Update::PreferencesFailed(message));
                return Ok(());
            }
            None => return Ok(()),
        };
        let commit = durable(|| {
            anyhow::ensure!(settings == expected, "引擎确认的设置与提交内容不一致");
            match appearance {
                Some(value) => self.store.save_preferences(Some(&settings), Some(value)),
                None => self.store.save_settings(&settings),
            }
        });
        if let Err(error) = commit {
            let message = format!("设置未保存：{error:#}");
            // Restore the old limits for both downloads-only and combined
            // edits. At shutdown there is no running worker to restore.
            if !commands.is_some_and(|tx| {
                tx.send(Command::Configure(self.store.settings().clone()))
                    .is_ok()
            }) {
                self.notify(Update::PreferencesFailed(message));
                return Err(error);
            }
            self.preferences = Some(PendingPreferences::Revert(message));
            return Ok(());
        }
        self.refresh();
        self.notify(Update::Configured);
        Ok(())
    }
}
