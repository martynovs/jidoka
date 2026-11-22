//! An Outpost's Event stream reconciled with the Factory by cursor ([ADR 0007](../../../docs/adr/0007-state-and-events-are-written-together-and-reconciled-by-cursors.md)).
//!
//! The Outpost numbers its Events from 1 as they happen, with or without a link, and sends batches. The Factory keeps the Events that
//! continue its stream and answers how far it holds it, so a batch that is lost, repeated or late does no harm: the Outpost sends
//! again from what it last heard held.

/// A batch of Events by their sequence numbers, `first` to `last` inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Batch {
    /// The sequence number of the first Event.
    pub first: u64,
    /// The sequence number of the last Event.
    pub last: u64,
}

/// What an Outpost keeps about its own Event stream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sender {
    recorded: u64,
    sent: u64,
    heard: u64,
}

impl Sender {
    /// How many Events the Outpost has recorded: their sequence numbers are 1 to this.
    #[must_use]
    pub fn recorded(&self) -> u64 {
        self.recorded
    }

    /// How many Events it has sent since it last started or restarted.
    #[must_use]
    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// How far it last heard the Factory hold its stream.
    #[must_use]
    pub fn heard(&self) -> u64 {
        self.heard
    }

    /// Record one more Event.
    pub fn record(&mut self) {
        self.recorded += 1;
    }

    /// The Events after those already sent, up to `last`; `None` when there is nothing new up to `last`.
    pub fn send(&mut self, last: u64) -> Option<Batch> {
        if last <= self.sent || last > self.recorded {
            return None;
        }
        let batch = Batch {
            first: self.sent + 1,
            last,
        };
        self.sent = last;
        Some(batch)
    }

    /// The Events after what the Factory last said it holds, up to `last`, because a batch was lost or an answer is late.
    pub fn resend(&mut self, last: u64) -> Option<Batch> {
        if last <= self.heard || last > self.recorded {
            return None;
        }
        let batch = Batch {
            first: self.heard + 1,
            last,
        };
        self.sent = last;
        Some(batch)
    }

    /// Take the Factory's answer, if it is not older than the last one.
    pub fn hear(&mut self, held: u64) -> bool {
        if held < self.heard {
            return false;
        }
        self.heard = held;
        true
    }

    /// The Outpost restarts: it knows nothing of what it sent or heard, and asks the Factory again.
    pub fn restart(&mut self) {
        self.sent = 0;
        self.heard = 0;
    }
}

/// How far the Factory holds one Outpost's Event stream without a gap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held(u64);

impl Held {
    /// The cursor of a stream held up to `up_to`, as it was stored.
    #[must_use]
    pub fn at(up_to: u64) -> Self {
        Self(up_to)
    }

    /// The sequence number of the last Event held; every Event up to it is held.
    #[must_use]
    pub fn up_to(self) -> u64 {
        self.0
    }

    /// Keep the Events of a batch that reaches back to what is held, and ignore one that starts after a gap.
    pub fn receive(&mut self, batch: Batch) -> bool {
        if batch.first > self.0 + 1 {
            return false;
        }
        self.0 = self.0.max(batch.last);
        true
    }
}
