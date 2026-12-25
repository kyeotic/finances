//! Envelopes, what's in them, and the income that funds them.

use crate::ledger::LabelRef;
use serde::{Deserialize, Serialize};

/// How often a deposit is expected. It never triggers a funding: the deposit does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Frequency {
    Weekly,
    EveryTwoWeeks,
    TwiceAMonth,
    Monthly,
}

impl Frequency {
    pub const ALL: [Self; 4] = [
        Self::Weekly,
        Self::EveryTwoWeeks,
        Self::TwiceAMonth,
        Self::Monthly,
    ];

    /// The days from one deposit to the next, on average.
    pub fn days(self) -> f64 {
        match self {
            Self::Weekly => 7.0,
            Self::EveryTwoWeeks => 14.0,
            Self::TwiceAMonth => 365.25 / 24.0,
            Self::Monthly => 365.25 / 12.0,
        }
    }

    /// Two deposits fewer days apart than this count once, such as a salary and a bonus. It leaves
    /// room for one that is late and a next one that is early.
    pub fn min_days_apart(self) -> i64 {
        match self {
            Self::Weekly => 4,
            Self::EveryTwoWeeks => 8,
            Self::TwiceAMonth => 5,
            Self::Monthly => 15,
        }
    }
}

/// What a funding adds to an envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// The same each time, up to a balance of `stop_cents`.
    Fixed { cents: i64, stop_cents: Option<i64> },
    /// A share of what's missing, so that the envelope has `cents` by `due`.
    ReadyBy {
        cents: i64,
        /// `YYYY-MM-DD`.
        due: String,
        /// `due` comes again every so many months. `None`: it's once.
        repeat_months: Option<u32>,
    },
}

/// How an envelope is funded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeFunding {
    pub schedule_id: String,
    pub rule: Rule,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub id: String,
    pub name: String,
    /// The heading it's under.
    pub group: Option<String>,
    pub archived: bool,
    /// `None` until the user gives it one: until then it isn't funded, and counts nothing.
    pub balance_cents: Option<i64>,
    /// Their transactions go here.
    pub categories: Vec<LabelRef>,
    pub funding: Option<EnvelopeFunding>,
    /// What the next funding adds, if nothing changes before.
    pub next_cents: i64,
}

/// `GET /api/envelopes?day=YYYY-MM-DD`, with the day it is for the user. Beacon's Free-to-Spend isn't
/// among them: it's the money that is in none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelopes {
    /// By group, those without one last, and then by name.
    pub envelopes: Vec<Envelope>,
    pub schedules: Vec<Schedule>,
}

/// `POST /api/envelopes` makes one that is empty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewEnvelope {
    pub name: String,
    /// The day it is for the user, here and below.
    pub day: String,
}

/// `PUT /api/envelopes/{id}` replaces all of these.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeSettings {
    pub name: String,
    /// One that doesn't exist yet is made.
    pub group: Option<String>,
    pub archived: bool,
    /// Ids. A category moves here from the envelope it had, for transactions from `day` on.
    pub categories: Vec<String>,
    pub funding: Option<EnvelopeFunding>,
    /// Make the balance this. `None` leaves it alone.
    pub balance_cents: Option<i64>,
    pub day: String,
}

/// `POST /api/envelopes/move` moves money from one envelope to another.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Move {
    pub from: String,
    pub to: String,
    pub cents: i64,
    pub day: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Start,
    Funding,
    Move,
    Correction,
}

/// What went in or out of an envelope besides transactions. `GET /api/envelopes/{id}/entries` lists
/// the latest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub date: String,
    pub kind: EntryKind,
    pub cents: i64,
    /// The schedule that funded it, or the other envelope of a move.
    pub with: Option<String>,
}

/// One time that a schedule funded its envelopes.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Funding {
    pub id: String,
    pub date: String,
    /// What all envelopes got.
    pub cents: i64,
    /// A deposit triggered it, instead of the user.
    pub by_deposit: bool,
}

/// An income of the user's: who pays, and how often to expect it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: String,
    pub name: String,
    pub frequency: Frequency,
    /// Who pays: a deposit from this merchant funds the envelopes.
    pub payer: Option<LabelRef>,
    pub min_cents: i64,
    /// The latest first, without those undone.
    pub fundings: Vec<Funding>,
    /// When the next one is expected. `None` before the first.
    pub next: Option<String>,
}

/// `POST /api/funding` makes a schedule, and `PUT /api/funding/{id}` replaces its settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScheduleSettings {
    pub name: String,
    pub frequency: Frequency,
    /// A merchant's id. Its deposits from `day` on fund the envelopes.
    pub payer_id: Option<String>,
    /// A smaller deposit doesn't count.
    pub min_cents: i64,
    pub day: String,
}

/// `POST /api/funding/{id}/fund` funds without a deposit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FundNow {
    pub day: String,
}

/// A merchant who paid the user before. `GET /api/funding/payers` lists them, those who paid most in
/// the last year first.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Payer {
    pub merchant: LabelRef,
    /// The latest first.
    pub deposits: Vec<Deposit>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Deposit {
    pub date: String,
    pub cents: i64,
}
