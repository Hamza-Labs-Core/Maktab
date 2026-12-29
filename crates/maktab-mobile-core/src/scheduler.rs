//! The bounded queue of tiles: what is at the centre of the screen comes first, the same tile
//! is never drawn twice, and a full queue gives up what matters least.

use crate::error::MobileError;
use crate::tiles::{PixelRect, TileKey};
use maktab_protocol::mobile::MAX_QUEUED_JOBS;

/// A tile somebody waits for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Job {
    pub id: u64,
    pub key: TileKey,
    pub rect: PixelRect,
    /// Whole pixels of the surface at this zoom.
    pub size: (u32, u32),
    pub generation: u64,
    /// Smaller comes first.
    pub priority: u32,
    /// How many requests share it.
    pub interest: u32,
    order: u64,
}

/// A request before it has a number.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Wanted {
    pub key: TileKey,
    pub rect: PixelRect,
    pub size: (u32, u32),
    pub generation: u64,
    pub priority: u32,
}

/// What became of a cancelled request.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Cancel {
    /// Nobody waits any more, and the job is gone.
    Removed,
    /// Another request still waits for the same tile.
    Shared,
    Unknown,
}

#[derive(Debug, Default)]
pub struct JobQueue {
    jobs: Vec<Job>,
    next: u64,
}

impl JobQueue {
    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }

    pub fn jobs(&self) -> &[Job] {
        &self.jobs
    }

    /// Take a request in. Returns its job and the job it pushed out of a full queue.
    pub fn push(&mut self, wanted: Wanted) -> Result<(u64, Option<Job>), MobileError> {
        if let Some(job) = self.jobs.iter_mut().find(|job| job.key == wanted.key) {
            job.interest += 1;
            job.generation = job.generation.max(wanted.generation);
            job.priority = job.priority.min(wanted.priority);
            return Ok((job.id, None));
        }
        let mut pushed_out = None;
        if self.jobs.len() >= MAX_QUEUED_JOBS {
            let worst = self
                .jobs
                .iter()
                .enumerate()
                .max_by_key(|(_, job)| (job.priority, job.order))
                .map(|(at, job)| (at, job.priority));
            match worst {
                Some((at, priority)) if priority > wanted.priority => {
                    pushed_out = Some(self.jobs.swap_remove(at));
                }
                _ => return Err(MobileError::BudgetExceeded),
            }
        }
        self.next += 1;
        self.jobs.push(Job {
            id: self.next,
            key: wanted.key,
            rect: wanted.rect,
            size: wanted.size,
            generation: wanted.generation,
            priority: wanted.priority,
            interest: 1,
            order: self.next,
        });
        Ok((self.next, pushed_out))
    }

    /// The job to do next.
    pub fn pop(&mut self) -> Option<Job> {
        let at = self
            .jobs
            .iter()
            .enumerate()
            .min_by_key(|(_, job)| (job.priority, job.order))
            .map(|(at, _)| at)?;
        Some(self.jobs.swap_remove(at))
    }

    pub fn cancel(&mut self, id: u64) -> Cancel {
        let Some(at) = self.jobs.iter().position(|job| job.id == id) else {
            return Cancel::Unknown;
        };
        self.jobs[at].interest -= 1;
        if self.jobs[at].interest > 0 {
            return Cancel::Shared;
        }
        self.jobs.swap_remove(at);
        Cancel::Removed
    }

    /// Keep only the tiles of a new view, now for `generation`.
    pub fn follow(&mut self, generation: u64, wanted: impl Fn(&TileKey) -> bool) {
        self.jobs.retain_mut(|job| {
            job.generation = generation;
            // Asked for again below by the caller, once.
            job.interest = 0;
            wanted(&job.key)
        });
    }

    pub fn clear(&mut self) {
        self.jobs.clear();
    }
}
