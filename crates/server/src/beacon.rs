//! Beacon Budget's CSV export (docs/transactions.md). An error names the line, never what's in it.

use crate::store::ledger::{BEACON, Delivery, Named, NamedCategory, NewReport, SourceAccount, day};
use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::collections::HashMap;

const COLUMNS: [&str; 11] = [
    "Date",
    "Amount",
    "Account Name",
    "Account Bank",
    "Raw Description",
    "Description",
    "Notes",
    "Category Folder",
    "Category",
    "Bucket",
    "Pending",
];

/// Read an export. Pending rows are left out, and counted: their posted version is in a later
/// export, with nothing to say it's the same one.
pub fn read(file: &[u8]) -> Result<(Delivery<'static>, usize)> {
    let file = file.strip_prefix(b"\xef\xbb\xbf").unwrap_or(file);
    let mut csv = csv::Reader::from_reader(file);
    let headers = csv.headers().context("this isn't a CSV file")?.clone();
    let at: HashMap<&str, usize> = headers.iter().enumerate().map(|(i, h)| (h, i)).collect();
    if let Some(missing) = COLUMNS.iter().find(|c| !at.contains_key(*c)) {
        bail!("this isn't an export from Beacon: it has no {missing} column");
    }

    let mut accounts: Vec<SourceAccount> = vec![];
    let mut reports = vec![];
    let mut pending = 0;
    let mut same_rows: HashMap<String, usize> = HashMap::new();
    for (i, row) in csv.records().enumerate() {
        let line = i + 2;
        let row = row.map_err(|_| anyhow::anyhow!("row {line} can't be read"))?;
        let get = |column: &str| {
            at.get(column)
                .and_then(|i| row.get(*i))
                .unwrap_or("")
                .trim()
        };
        if !get("Split").is_empty() {
            bail!("row {line} is part of a split transaction, which Kyeeper can't import yet");
        }
        if get("Pending") == "Yes" {
            pending += 1;
            continue;
        }
        let date = get("Date");
        if day(date).is_none() {
            bail!("row {line} has no valid date");
        }
        let amount_cents =
            cents(get("Amount")).with_context(|| format!("row {line} has no valid amount"))?;
        let (bank, account) = (get("Account Bank"), get("Account Name"));
        let account_key = format!("{bank} › {account}");
        if !accounts.iter().any(|a| a.external_key == account_key) {
            accounts.push(SourceAccount {
                external_key: account_key.clone(),
                name: account.into(),
                institution: text(bank),
                kind: None,
                mask: None,
            });
        }

        // The export has no ids. Rows with the same account, date, amount and text are told apart by
        // counting them.
        let raw = get("Raw Description");
        let same = format!("{account_key}\n{date}\n{amount_cents}\n{raw}");
        let n = same_rows.entry(same.clone()).or_default();
        *n += 1;
        let hash: String = Sha256::digest(same.as_bytes())[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();

        let named = |name: &str| {
            text(name).map(|name| Named {
                key: name.clone(),
                name,
            })
        };
        let description = text(get("Description")).unwrap_or_else(|| raw.into());
        let (folder, category) = (get("Category Folder"), get("Category"));
        let payload: serde_json::Map<String, serde_json::Value> = headers
            .iter()
            .zip(&row)
            .map(|(h, v)| (h.to_string(), v.into()))
            .collect();
        reports.push(NewReport {
            account_key,
            external_id: format!("{hash}#{n}"),
            replaces: None,
            date: date.into(),
            time: None,
            posted_date: None,
            amount_cents,
            pending: false,
            raw_description: raw.into(),
            name: None,
            merchant: named(&description),
            description,
            note: text(get("Notes")),
            category: text(category).map(|name| NamedCategory {
                key: format!("{folder} › {name}"),
                folder_and_name: Some((folder.into(), name)),
            }),
            envelope: named(get("Bucket")),
            logo_url: None,
            payload: serde_json::Value::from(payload).to_string(),
        });
    }
    let delivery = Delivery {
        source: BEACON,
        sandbox: false,
        accounts,
        reports,
        removed: vec![],
        cursor: None,
    };
    Ok((delivery, pending))
}

fn text(v: &str) -> Option<String> {
    (!v.is_empty()).then(|| v.to_string())
}

/// `-1234.5` as -123450, without going through a float.
fn cents(amount: &str) -> Option<i64> {
    let (sign, digits) = match amount.strip_prefix('-') {
        Some(rest) => (-1, rest),
        None => (1, amount),
    };
    let (whole, part) = digits.split_once('.').unwrap_or((digits, ""));
    if whole.is_empty()
        || part.len() > 2
        || !(whole.to_string() + part)
            .bytes()
            .all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let whole: i64 = whole.parse().ok()?;
    let part: i64 = format!("{part:0<2}").parse().ok()?;
    whole
        .checked_mul(100)?
        .checked_add(part)
        .map(|cents| sign * cents)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "\u{feff}Date,Amount,Account Name,Account Bank,Raw Description,Description,Notes,Category Folder,Category,Bucket,Round-Up,Pending,Split\r\n";

    #[test]
    fn rows_become_reports() {
        let csv = format!(
            "{HEADER}2026-03-02,-2.50,Everyday,Test Bank,CITY BUS 12,City Bus,\"to work, late\",Transport,Transit,Free-to-Spend,,No,\r\n\
             2026-03-02,-2.50,Everyday,Test Bank,CITY BUS 12,City Bus,,Transport,Transit,Free-to-Spend,,No,\r\n\
             2026-03-01,1500.5,Savings,Test Bank,PAYROLL,Payroll,,Income,Salary,Free-to-Spend,,No,\r\n\
             2026-03-01,-9.00,Everyday,Test Bank,LUNCH,Lunch,,Food,Restaurants,Food,,Yes,\r\n"
        );
        let (d, pending) = read(csv.as_bytes()).unwrap();
        assert_eq!((d.accounts.len(), d.reports.len(), pending), (2, 3, 1));
        assert_eq!(d.reports[0].amount_cents, -250);
        assert_eq!(d.reports[0].note.as_deref(), Some("to work, late"));
        assert_eq!(d.reports[2].amount_cents, 150_050);
        assert_ne!(
            d.reports[0].external_id, d.reports[1].external_id,
            "two rides"
        );
        // A newer export has the same rows further down.
        let newer = csv.replacen(
            HEADER,
            &format!(
                "{HEADER}2026-03-03,-4.00,Everyday,Test Bank,CAFE,Cafe,,Food,Coffee,Food,,No,\r\n"
            ),
            1,
        );
        let (again, _) = read(newer.as_bytes()).unwrap();
        let ids =
            |d: &Delivery| -> Vec<_> { d.reports.iter().map(|r| r.external_id.clone()).collect() };
        assert_eq!(ids(&again)[1..], ids(&d)[..]);
    }

    #[test]
    fn a_bad_file_is_refused_without_quoting_it() {
        let refused = |rows: &str| {
            let csv = format!("{HEADER}{rows}");
            format!("{:#}", read(csv.as_bytes()).err().unwrap())
        };
        let split = refused("2026-03-02,-2.50,A,B,RAW,Desc,,F,C,X,,No,1 of 2\r\n");
        assert!(
            split.contains("row 2") && split.contains("split"),
            "{split}"
        );
        let amount = refused("2026-03-02,-2.505,A,B,RAW,Desc,,F,C,X,,No,\r\n");
        assert_eq!(amount, "row 2 has no valid amount");
        let date = refused("2026-02-30,-2.50,A,B,RAW,Desc,,F,C,X,,No,\r\n");
        assert_eq!(date, "row 2 has no valid date");
        assert!(read(b"a,b\n1,2\n").is_err());
    }
}
