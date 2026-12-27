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

/// When a day comes again.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    Weeks(u32),
    Months(u32),
}

/// What an envelope should hold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Target {
    pub cents: i64,
    /// `YYYY-MM-DD`, the day it's needed.
    pub due: Option<String>,
    /// `None`: `due` is once.
    pub repeat: Option<Repeat>,
}

impl Target {
    /// What each deposit has to add for an empty envelope to reach the target each time it's due. `None` if
    /// that's once.
    pub fn each_time(&self, frequency: Frequency) -> Option<i64> {
        let days = match self.repeat? {
            Repeat::Weeks(n) => f64::from(n) * Frequency::Weekly.days(),
            Repeat::Months(n) => f64::from(n) * Frequency::Monthly.days(),
        };
        // Rounded up, but not because of how a float is stored.
        Some((self.cents as f64 * frequency.days() / days - 1e-6).ceil() as i64)
    }
}

/// What a funding adds to an envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rule {
    /// [`Target::each_time`], whatever the envelope holds, up to a balance of `stop_cents`. The target has
    /// to repeat.
    Fixed { stop_cents: Option<i64> },
    /// A share of what's missing, so that the envelope reaches its target by the day it's due.
    ReadyBy,
    /// The same each time, or what `ReadyBy` adds if that's more. It doesn't stop at the target, only
    /// at a balance of `stop_cents`. The target has to repeat.
    CatchUp { stop_cents: Option<i64> },
    /// Like `ReadyBy`, but what was spent since the start of the day `from` counts as saved: the target is
    /// all that's put in, and not a balance to have. It can't repeat.
    Total { from: String },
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
    /// How much of the target is there: the balance, or with `Rule::Total` what was put in.
    pub saved_cents: Option<i64>,
    /// Their transactions go here.
    pub categories: Vec<LabelRef>,
    /// Theirs too, whatever the category.
    pub merchants: Vec<LabelRef>,
    pub target: Option<Target>,
    /// The target's day, or if that's over the next time it's due.
    pub next_due: Option<String>,
    pub funding: Option<EnvelopeFunding>,
    /// What the next funding adds, on its schedule's `on` and if nothing changes before.
    pub next_cents: i64,
    /// Why that's nothing, if it's funded at all.
    pub nothing: Option<Nothing>,
    /// The target's day that this funding saves for.
    pub saves_for: Option<String>,
}

/// Why a funding adds nothing to an envelope.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Nothing {
    Archived,
    /// Until the user gives it one, or on days before.
    NoBalance,
    /// The target is there.
    Reached,
    /// The target was needed once, and its day is over.
    Over,
    /// The balance is where the rule stops.
    Stopped,
    /// The schedule has funded within a few days of the deposit, so it doesn't fund any envelope.
    TooSoon,
}

/// `GET /api/envelopes?day=YYYY-MM-DD`, with the day it is for the user. `&on=YYYY-MM-DD` works out the
/// next fundings as if the deposits came then. Beacon's Free-to-Spend isn't among them: it's the money
/// that is in none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelopes {
    /// By group, those without one last, and then by name.
    pub envelopes: Vec<Envelope>,
    /// In the same order, also those without envelopes.
    pub groups: Vec<Group>,
    pub schedules: Vec<Schedule>,
}

/// `POST /api/envelopes/groups` makes one from a `LabelName`, and `DELETE /api/envelopes/groups/{id}`
/// removes one that is empty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: String,
    pub name: String,
    /// `#rrggbb`
    pub color: Option<String>,
}

/// `PUT /api/envelopes/{id}/group` puts an envelope in another group.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToGroup {
    /// `None`: in no group.
    pub group_id: Option<String>,
}

/// `POST /api/envelopes` makes one that is empty.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewEnvelope {
    pub name: String,
    /// One that doesn't exist yet is made.
    pub group: Option<String>,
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
    /// The same for merchants.
    pub merchants: Vec<String>,
    pub target: Option<Target>,
    pub funding: Option<EnvelopeFunding>,
    /// Make the balance this. `None` leaves it alone.
    pub balance_cents: Option<i64>,
    pub day: String,
}

/// `PUT /api/envelopes/names` renames these envelopes and groups, all of them or none.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EnvelopeNames {
    /// With their new names.
    pub envelopes: Vec<LabelRef>,
    pub groups: Vec<GroupName>,
}

/// A new name for a group, on all envelopes in it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupName {
    pub from: String,
    pub to: String,
}

/// What an import of Beacon's buckets would do. `POST /api/import/beacon-buckets/plan` works it out from
/// the file that `beacon-buckets.js` saves and changes nothing. `POST /api/import/beacon-buckets` does
/// it, as the user corrected it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BucketPlan {
    /// When the file was saved. The balances are as of the end of this day.
    pub day: String,
    pub buckets: Vec<PlannedBucket>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlannedBucket {
    /// Beacon's.
    pub name: String,
    /// The envelope to fill in. `None`: a new one with this name.
    pub envelope_id: Option<String>,
    pub group: Option<String>,
    pub group_color: Option<String>,
    /// It's a vault: its money is in savings. It gets no balance, target or funding.
    pub archived: bool,
    pub balance_cents: Option<i64>,
    pub target: Option<Target>,
    pub funding: Option<EnvelopeFunding>,
    pub categories: Vec<LabelRef>,
    pub merchants: Vec<LabelRef>,
    /// What can't be brought over, for the user.
    pub problems: Vec<String>,
}

/// `PUT /api/accounts/{id}/envelope`: the envelope that holds the money for a credit card's bill, from
/// the end of `day` on.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CardEnvelope {
    /// `None`: none does.
    pub envelope_id: Option<String>,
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

/// How large a payer's next deposit should be: the average of their latest, without unusual ones.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExpectedDeposit {
    pub cents: i64,
    /// How many deposits this is the average of.
    pub count: usize,
    /// The unusual ones since the first of these, the latest first.
    pub left_out: Vec<Deposit>,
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
    /// The payer's latest of `min_cents` or more, also from before this was an income.
    pub last_deposit: Option<Deposit>,
    pub next_deposit: Option<ExpectedDeposit>,
    /// The latest first, without those undone.
    pub fundings: Vec<Funding>,
    /// When the next one is expected, going by the last funding or, before the first, by the payer's last
    /// deposit. `None` without either.
    pub next: Option<String>,
    /// The day that `next_cents` is worked out for: the one asked for, else `next`, but not before today.
    pub on: String,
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

/// A name without case, emoji and punctuation, to compare and sort by.
pub fn plain(name: &str) -> String {
    let letters = name.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

/// Where a group's name puts it. An emoji before it doesn't change its place.
pub fn group_order(name: &str) -> (String, String) {
    (plain(name), name.into())
}
