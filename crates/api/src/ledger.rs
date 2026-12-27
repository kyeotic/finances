//! Accounts, transactions, and the merchants, categories and envelopes they belong to.

use serde::{Deserialize, Serialize};

/// `GET /api/accounts` lists these.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub name: String,
    pub institution: Option<String>,
    /// Its last digits.
    pub mask: Option<String>,
    pub kind: AccountKind,
    /// The balance that the bank gives already has pending charges taken out.
    pub pending_taken_out: bool,
    /// The one that holds the money for its bill, if it's a card.
    pub envelope: Option<LabelRef>,
    pub transactions: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AccountKind {
    /// Its money is there to spend. An account that nobody said anything about is one of these.
    Checking,
    Savings,
    /// A credit card. Only the bank says so, not the user.
    Card,
}

/// `PUT /api/accounts/{id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AccountSettings {
    /// Checking or savings.
    pub kind: AccountKind,
    /// See [`Account::pending_taken_out`].
    pub pending_taken_out: bool,
}

/// An account at a source that isn't matched to one of ours yet. `GET /api/accounts/unassigned`
/// lists these; nothing is imported for them until `POST /api/accounts/assign`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UnassignedAccount {
    pub id: String,
    /// `plaid` or `beacon`.
    pub source: String,
    pub name: String,
    pub institution: Option<String>,
    pub mask: Option<String>,
    /// Our accounts it may be.
    pub choices: Vec<Account>,
    /// The choice that is most likely it: the same bank, linked before.
    pub suggested: Option<String>,
}

/// `POST /api/accounts/assign` takes a list of these.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssignAccount {
    /// An [`UnassignedAccount`]'s id.
    pub id: String,
    /// `None` makes a new account.
    pub account_id: Option<String>,
}

/// What an import did: `POST /api/import/beacon` (the CSV file as the body) and `POST
/// /api/plaid/sync`, and `POST /api/plaid/items/{id}/refresh`, which costs money.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Imported {
    /// Transactions we didn't have.
    pub added: usize,
    /// Ones another source had already reported.
    pub matched: usize,
    /// Ones this source had reported before, and changed since.
    pub updated: usize,
    /// Pending rows, which a Beacon import leaves out.
    pub skipped_pending: usize,
    /// Our accounts that a Beacon import leaves out, because Plaid reports them now.
    pub left_out: Vec<String>,
    /// Accounts were found that need assigning first. Their transactions aren't in yet: import again
    /// afterwards.
    pub needs_accounts: bool,
    /// Plaid is still collecting a bank's history: sync again later.
    pub preparing: bool,
    /// Banks that failed, and why.
    pub failed: Vec<String>,
    /// Banks whose transactions are in but not their balances, and why.
    pub balances_failed: Vec<String>,
}

/// The largest logo the server takes, in bytes.
pub const MAX_LOGO: usize = 1 << 20;

/// A merchant's logo. `PUT /api/labels/merchants/{id}/logo` takes an image and makes it the user's
/// choice, and `DELETE` goes back to the source's, if there is one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Logo {
    /// Where the image is. It's another address each time the user chooses one, as browsers keep
    /// images.
    pub url: String,
    /// The user chose it, instead of a source.
    pub chosen: bool,
}

/// `POST /api/logos/look-up`: the images that could be a logo at an address, the best first, as
/// `data:` URLs. `POST /api/labels/merchants/{id}/logo/find` has Claude find the addresses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LookUpLogo {
    /// An image or a web page, where `https://` can be left out, or an image itself as a `data:` URL.
    pub address: String,
}

/// What `POST /api/import/beacon-logos` did.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImportedLogos {
    /// Merchants of ours that have a logo from the file.
    pub merchants: usize,
}

/// Which list of `/api/labels/{kind}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LabelKind {
    Merchants,
    Categories,
    Envelopes,
}

/// A merchant, category or envelope. `GET /api/labels/{kind}` lists them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Label {
    pub id: String,
    pub name: String,
    /// The folder a category is in, or an envelope's group. `None` for merchants.
    pub folder: Option<String>,
    /// A merchant's, if it has one.
    pub logo: Option<Logo>,
    pub transactions: u64,
    /// The sum of them; negative is money out.
    pub total_cents: i64,
    /// When the user last put a transaction in this category, in UTC. `None` for the other kinds.
    pub last_set_at: Option<String>,
    /// An envelope the user has put away.
    pub archived: bool,
}

/// `POST /api/labels/{kind}` makes one, or finds the one with this name; `PUT
/// /api/labels/{kind}/{id}` renames one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabelName {
    pub name: String,
    /// Categories need one.
    pub folder: Option<String>,
}

/// A reference to a merchant, category or envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LabelRef {
    pub id: String,
    pub name: String,
}

/// The user's changes to a transaction, which win over every source. `None` leaves a field to the
/// sources. `PUT /api/transactions/{id}/edits` replaces them all.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Edits {
    pub description: Option<String>,
    pub note: Option<String>,
    pub merchant_id: Option<String>,
    /// For this transaction alone. It wins over a [`MerchantDefault`], too.
    pub category_id: Option<String>,
    pub envelope_id: Option<String>,
    /// Exempt from analysis: reports leave the transaction out. No source has a say in it.
    pub exempt: bool,
    /// Whether it's an internal transfer, instead of what we worked out.
    pub transfer: Option<bool>,
}

/// Which of a merchant's transactions a [`MerchantDefault`] covers, counted from one of them. Each
/// covers that one's whole day, and also what is imported later.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Reach {
    Earlier,
    Later,
    All,
}

/// `PUT /api/transactions/{id}/merchant-default`: the category of the transactions of its merchant,
/// except those with one of their own in [`Edits::category_id`]. This transaction loses its own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MerchantDefault {
    /// `None` goes back to the sources' categories.
    pub category_id: Option<String>,
    pub reach: Reach,
}

/// `GET /api/transactions/{id}/merchant-categories`: what a [`MerchantDefault`] would change. Not
/// found for a transaction without a merchant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MerchantCategories {
    /// The merchant has a default category, for some days at least.
    pub has_default: bool,
    /// The merchant's transactions without this one, the most frequent category first.
    pub others: Vec<MerchantCategory>,
}

/// How many transactions have a category, by the [`Reach`] that covers them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MerchantCategory {
    pub category: Option<LabelRef>,
    /// The user chose it for each of these alone, so no default changes them.
    pub own: bool,
    pub earlier: u64,
    pub later: u64,
    pub all: u64,
}

/// A transaction as the user sees it, their edits applied.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transaction {
    pub id: String,
    /// `YYYY-MM-DD`: when it was made, or when it posted if the source doesn't say.
    pub date: String,
    /// When on that day, as `YYYY-MM-DDTHH:MM:SSZ`. `None` if no source says, as most don't.
    pub time: Option<String>,
    /// Negative is money out.
    pub amount_cents: i64,
    pub pending: bool,
    pub description: String,
    pub note: Option<String>,
    pub account: String,
    pub merchant: Option<LabelRef>,
    /// The merchant's, if it has one.
    pub logo: Option<Logo>,
    pub category: Option<LabelRef>,
    /// Plaid's category, when we have none of our own for it.
    pub plaid_category: Option<String>,
    pub envelope: Option<LabelRef>,
    /// An internal transfer: money moved between the user's own accounts, neither spending nor income.
    pub transfer: bool,
    /// The account on its other side, if that side was found.
    pub transfer_account: Option<String>,
    pub edits: Edits,
}

/// `GET /api/transactions`, newest first, or with the largest amounts first if `sort` is `amount`. The
/// query's `merchant`, `category`, `envelope` and `account` take an id, or several with commas in
/// between (`none` for transactions without a merchant, category or envelope). An envelope that holds the
/// money for a card's bill also lists what the card added to it, unless `cards` is `none`. `transfer` takes
/// `none` or `only`, `q` searches, and `offset` pages. For the transactions behind a [`Flow`],
/// `counted=true` leaves out what reports leave out, `period` is the report's, and `flow` takes `in` or `out`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transactions {
    pub transactions: Vec<Transaction>,
    /// How many match, on all pages, and their sums.
    pub count: u64,
    pub in_cents: i64,
    pub out_cents: i64,
}

/// What came in or went out in one category. Transactions without a category are two of these: what
/// came in, and what went out.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Flow {
    pub category: Option<LabelRef>,
    pub folder: Option<String>,
    /// The sum, never zero; negative is money out. A refund counts against its category.
    pub cents: i64,
}

/// `GET /api/reports/flow`: the transactions of the query's `period` by category, largest first,
/// without those that are exempt from analysis or internal transfers. `period` is `YYYY` or
/// `YYYY-MM`; without it, it's all of them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MoneyFlow {
    pub flows: Vec<Flow>,
    /// The date of the user's first transaction, in any period. `None` if they have none.
    pub since: Option<String>,
}

/// What one source said about a transaction. `GET /api/transactions/{id}/reports` lists them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub id: String,
    pub source: String,
    pub date: String,
    pub amount_cents: i64,
    /// The bank's text.
    pub raw_description: String,
}

/// Two transactions that may be one. `GET /api/duplicates` lists them; `POST
/// /api/duplicates/merge` and `/api/duplicates/dismiss` settle one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Duplicate {
    pub a: Transaction,
    pub b: Transaction,
}

/// The ids of a [`Duplicate`]'s transactions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Pair {
    pub a: String,
    pub b: String,
}
