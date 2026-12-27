//! Rule lookup and live bucket assignment, owned by the HTTP queue thread.
use super::limiter::Bucket;
use crate::{
    model::Task,
    site_rules::{self, Rule},
};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(super) struct Sites {
    by_host: HashMap<String, usize>,
    buckets: Vec<Option<Arc<Bucket>>>,
    // Only the job id and the selected rule are cached. Never retain another
    // copy of a signed URL. Edits invalidate the affected job or all bindings.
    by_job: HashMap<String, Option<usize>>,
}

impl Sites {
    pub(super) fn new(rules: &[Rule]) -> Self {
        let mut sites = Self::default();
        sites.replace(rules);
        sites
    }

    pub(super) fn replace(&mut self, rules: &[Rule]) {
        let mut next = Self::default();
        for (index, rule) in rules.iter().enumerate() {
            next.by_host.insert(rule.host.clone(), index);
            let bucket = (rule.limit > 0).then(|| {
                if let Some(&previous) = self.by_host.get(&rule.host)
                    && let Some(bucket) = &self.buckets[previous]
                {
                    // Preserve outstanding credit and FIFO order when a rule
                    // just moves in the list or another site is edited.
                    bucket.set_limit(rule.limit);
                    return bucket.clone();
                }
                Arc::new(Bucket::new(rule.limit))
            });
            next.buckets.push(bucket);
        }
        *self = next;
    }

    pub(super) fn forget(&mut self, gid: &str) {
        self.by_job.remove(gid);
    }

    pub(super) fn for_task(&mut self, task: &Task) -> Option<usize> {
        if self.by_host.is_empty() {
            return None;
        }
        if let Some(cached) = self.by_job.get(&task.gid) {
            return *cached;
        }
        let index = site_rules::match_source(&self.by_host, &task.source);
        self.by_job.insert(task.gid.clone(), index);
        index
    }

    pub(super) fn bucket(&self, index: Option<usize>) -> Option<Arc<Bucket>> {
        self.buckets[index?].clone()
    }
}

#[cfg(test)]
mod tests;
