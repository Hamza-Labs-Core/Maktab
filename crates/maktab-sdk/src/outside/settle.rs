//! Decides when a file that someone else writes is ready to be read.

/// How a file looks from outside, without reading it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileSample {
    pub size: u64,
    pub modified_ms: u64,
    /// Whether it can be opened. Some programs lock a file while they write it.
    pub can_open: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SettleConfig {
    /// How long a file must stay the same.
    pub quiet_ms: u64,
    /// The longest wait while a program never stops writing. At most a minute.
    pub cap_ms: u64,
}

impl Default for SettleConfig {
    fn default() -> Self {
        Self {
            quiet_ms: 2_000,
            cap_ms: Self::MAX_CAP_MS,
        }
    }
}

impl SettleConfig {
    pub const MAX_CAP_MS: u64 = 60_000;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Settled {
    /// There is nothing new.
    Nothing,
    /// It changed, and may still be changing.
    Waiting,
    /// It can be read. This stays so until [`Settle::handled`].
    Ready,
}

/// Watches the samples of one file. Times are milliseconds of any clock that only goes forward.
#[derive(Clone, Debug)]
pub struct Settle {
    config: SettleConfig,
    last: Option<FileSample>,
    /// When the file last looked different.
    changed_at: u64,
    /// When the first change came that wasn't handled yet.
    waiting_since: Option<u64>,
}

impl Settle {
    /// `now` is how the file looks at the start, which is not a change.
    pub fn new(config: SettleConfig, now: Option<FileSample>) -> Self {
        let cap_ms = config.cap_ms.min(SettleConfig::MAX_CAP_MS);
        Self {
            config: SettleConfig {
                quiet_ms: config.quiet_ms.min(cap_ms),
                cap_ms,
            },
            last: now,
            changed_at: 0,
            waiting_since: None,
        }
    }

    /// `None` means that the file isn't there. Many programs replace a file by removing it first.
    pub fn observe(&mut self, now_ms: u64, sample: Option<FileSample>) -> Settled {
        if sample != self.last {
            self.last = sample;
            self.changed_at = now_ms;
            self.waiting_since.get_or_insert(now_ms);
        }
        let Some(since) = self.waiting_since else {
            return Settled::Nothing;
        };
        let can_open = sample.is_some_and(|sample| sample.can_open);
        let has_waited = now_ms.saturating_sub(since) >= self.config.cap_ms;
        if can_open && (has_waited || self.is_unchanging(now_ms)) {
            Settled::Ready
        } else {
            Settled::Waiting
        }
    }

    /// Whether the file has looked the same for the quiet time.
    pub fn is_unchanging(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.changed_at) >= self.config.quiet_ms
    }

    /// Whether nobody is writing the file, so the app may.
    pub fn is_quiet(&self, now_ms: u64) -> bool {
        self.waiting_since.is_none() && self.is_unchanging(now_ms)
    }

    /// The change was read. The next one starts a new wait.
    pub fn handled(&mut self) {
        self.waiting_since = None;
    }

    /// Look at the file again, even if it doesn't change.
    pub fn look_again(&mut self, now_ms: u64) {
        self.waiting_since.get_or_insert(now_ms);
    }
}
