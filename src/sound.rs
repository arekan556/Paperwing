//! Notification sounds react to committed session transitions, never to a
//! render, progress percentage, speed change or a row moving in the list.
use crate::model::{Status, Task};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};

// A failure takes priority over a concurrent completion.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub(crate) enum Cue {
    Complete,
    Error,
}

#[derive(Default)]
pub(crate) struct Sounds {
    previous: Option<HashMap<String, Status>>,
    last: Option<(Cue, Instant)>,
}

#[derive(Default, PartialEq, Debug)]
pub(crate) struct Changes {
    pub complete: usize,
    pub failed: usize,
}

impl Sounds {
    pub(crate) fn observe(&mut self, tasks: &[Task], online: bool, sounds: bool) -> Changes {
        let (cue, changes) = self.advance(tasks, online, sounds, Instant::now());
        if let Some(cue) = cue {
            play(cue);
        }
        changes
    }

    fn advance(
        &mut self,
        tasks: &[Task],
        online: bool,
        sounds: bool,
        now: Instant,
    ) -> (Option<Cue>, Changes) {
        let live = online && self.previous.is_some();
        let mut changes = Changes::default();
        let mut old = self.previous.take().unwrap_or_default();
        let mut next = HashMap::with_capacity(tasks.len());
        for task in tasks {
            let (id, prior) = match old.remove_entry(&task.gid) {
                Some((id, state)) => (id, Some(state)),
                None => (task.gid.clone(), None),
            };
            if live {
                match transition(prior, task.status) {
                    Some(Cue::Complete) => changes.complete += 1,
                    Some(Cue::Error) => changes.failed += 1,
                    None => {}
                }
            }
            next.insert(id, task.status);
        }
        self.previous = Some(next);
        if !live || !sounds {
            self.last = None;
            return (None, changes);
        }
        let cue = if changes.failed > 0 {
            Cue::Error
        } else if changes.complete > 0 {
            Cue::Complete
        } else {
            return (None, changes);
        };
        // Coalesce a burst across consecutive HTTP and BT polls.
        if self.last.is_some_and(|(prior, at)| {
            cue <= prior && now.saturating_duration_since(at) < Duration::from_millis(650)
        }) {
            return (None, changes);
        }
        self.last = Some((cue, now));
        (Some(cue), changes)
    }
}

fn transition(prior: Option<Status>, current: Status) -> Option<Cue> {
    use Status::*;
    match (prior, current) {
        (Some(Removed | Complete | Seeding), _) => None,
        (_, Complete | Seeding) => Some(Cue::Complete),
        (None | Some(Waiting | Active | Paused), Error) => Some(Cue::Error),
        _ => None,
    }
}

#[cfg(windows)]
pub(crate) fn preview(cue: Cue) {
    play(cue);
}

fn play(cue: Cue) {
    #[cfg(feature = "frame-trace")]
    if std::env::var("PEREGRINE_SOUND_TRACE").as_deref() == Ok("1") {
        let event = match cue {
            Cue::Complete => "complete",
            Cue::Error => "error",
        };
        eprintln!("PEREGRINE_SOUND {event}");
        return;
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

        #[repr(align(4))]
        struct Wave<const N: usize>([u8; N]);
        macro_rules! wav {
            ($file:literal) => {{
                const DATA: &[u8; include_bytes!($file).len()] = include_bytes!($file);
                static CLIP: Wave<{ DATA.len() }> = Wave(*DATA);
                CLIP.0.as_ptr().cast::<u16>()
            }};
        }
        let bytes = match cue {
            Cue::Complete => wav!("../assets/sounds/complete.wav"),
            Cue::Error => wav!("../assets/sounds/error.wav"),
        };
        // SND_MEMORY interprets the pointer as a WAV, not a string. These
        // aligned static buffers live beyond asynchronous playback. A missing
        // audio device must neither block the queue nor cause a default beep.
        unsafe {
            let _ = PlaySoundW(
                bytes,
                std::ptr::null_mut(),
                SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
            );
        }
    }
    #[cfg(not(windows))]
    let _ = cue;
}

#[cfg(test)]
mod tests {
    use super::{Cue, Duration, Instant, Sounds, Status, Task};
    use Status::*;

    fn snapshot(statuses: &[Status]) -> Vec<Task> {
        statuses
            .iter()
            .enumerate()
            .map(|(index, &status)| Task {
                gid: index.to_string(),
                status,
                ..Task::default()
            })
            .collect()
    }

    fn events() -> impl FnMut(&[Status], u64, bool) -> Option<Cue> {
        let start = Instant::now();
        let mut sounds = Sounds::default();
        move |states, ms, enabled| {
            sounds
                .advance(
                    &snapshot(states),
                    true,
                    enabled,
                    start + Duration::from_millis(ms),
                )
                .0
        }
    }

    #[test]
    fn startup_disconnect_and_restored_queue_are_silent() {
        let mut tick = events();
        assert_eq!(tick(&[Complete, Error, Waiting, Active], 0, true), None);
        assert_eq!(tick(&[Complete, Error, Active, Active], 900, true), None);
        assert_eq!(tick(&[Complete, Error, Waiting, Error], 1800, false), None);
        assert_eq!(tick(&[Complete, Error, Active, Error], 2800, true), None);
    }

    #[test]
    fn paused_admission_and_repeated_samples_are_silent() {
        let mut tick = events();
        tick(&[], 0, true);
        assert_eq!(tick(&[Paused], 10, true), None);
        assert_eq!(tick(&[Waiting], 15, true), None);
        assert_eq!(tick(&[Active], 300, true), None);
        assert_eq!(tick(&[Active], 1200, true), None);
        assert_eq!(tick(&[Paused], 1300, true), None);
        assert_eq!(tick(&[Active], 1400, true), None);
    }

    #[test]
    fn fast_transfers_still_announce_completion_and_finish_only_once() {
        let mut tick = events();
        tick(&[], 0, true);
        assert_eq!(tick(&[Active], 10, true), None);
        assert_eq!(tick(&[Seeding], 12, true), Some(Cue::Complete));
        assert_eq!(tick(&[Complete], 1700, true), None);
        assert_eq!(tick(&[Complete, Complete], 2000, true), Some(Cue::Complete));
    }

    #[test]
    fn a_batch_coalesces_without_losing_a_failure() {
        let mut tick = events();
        tick(&[], 0, true);
        assert_eq!(tick(&[Active, Active], 10, true), None);
        assert_eq!(
            tick(&[Complete, Active, Active], 50, true),
            Some(Cue::Complete)
        );
        assert_eq!(tick(&[Complete, Complete, Active], 220, true), None);
        assert_eq!(
            tick(&[Complete, Complete, Error, Complete], 290, true),
            Some(Cue::Error)
        );
        assert_eq!(
            tick(&[Complete, Complete, Error, Complete], 990, true),
            None
        );
    }

    #[test]
    fn desktop_notices_are_independent_of_playback() {
        let mut sounds = Sounds::default();
        let now = Instant::now();
        let events = |states: &[Status]| snapshot(states);
        assert_eq!(
            sounds
                .advance(&events(&[Complete, Error]), false, true, now)
                .1,
            super::Changes::default()
        );
        assert_eq!(
            sounds
                .advance(
                    &events(&[Complete, Error, Active, Waiting, Paused]),
                    true,
                    true,
                    now
                )
                .1,
            super::Changes::default()
        );
        let (cue, changes) = sounds.advance(
            &events(&[Complete, Error, Complete, Error, Complete]),
            true,
            false,
            now,
        );
        assert_eq!(cue, None);
        assert_eq!(
            changes,
            super::Changes {
                complete: 2,
                failed: 1
            }
        );
    }

    #[test]
    fn restoring_records_and_unmuting_do_not_replay_events() {
        let mut tick = events();
        tick(&[Active, Complete], 0, true);
        assert_eq!(tick(&[Removed, Removed], 20, true), None);
        assert_eq!(tick(&[Error, Complete], 900, true), None);
        assert_eq!(tick(&[Active, Complete], 1000, false), None);
        assert_eq!(tick(&[Complete, Complete], 1100, false), None);
        assert_eq!(tick(&[Complete, Complete], 3000, true), None);
    }
}
