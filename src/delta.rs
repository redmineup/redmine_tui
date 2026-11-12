//! Incremental reads (P1-4): journal changes of one issue after a timestamp or a journal id.
//! Not change-data-capture: it only sees what the Server shows the caller (see docs/cli-contract.md).
use crate::ops::Error;
use crate::reads::Api;
use crate::session::map_err;
use serde_json::{Value, json};

/// Where an incremental read starts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cursor {
    /// Journals created or edited at or after this instant (epoch seconds, inclusive).
    Since(i64),
    /// Journals with an id greater than this one.
    AfterJournal(u64),
}

/// The journals chosen by `select`, plus the cursor to continue from.
#[derive(Debug, PartialEq)]
pub struct Selected {
    pub rows: Vec<Value>,
    pub total: usize,
    pub next_after_journal: u64,
    pub next_since: Option<String>,
}

fn bad_ts(s: &str) -> Error {
    Error::validation(
        "invalid_timestamp",
        &format!(
            "'{s}': expected an ISO 8601 UTC time such as 2026-11-10T12:00:00Z (or with an offset like +02:00), or a date YYYY-MM-DD (start of that day, UTC)"
        ),
    )
}

/// Days since 1970-01-01 of a proleptic Gregorian date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `2026-11-10T12:00:00Z`, the same with an offset (`+02:00`), or a bare date (00:00:00 UTC). A zone is required
/// on a time so the instant never depends on the Server's or the caller's local zone; fractions are dropped.
pub fn parse_ts(s: &str) -> Result<i64, Error> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        regex::Regex::new(
            r"^(\d{4})-(\d{2})-(\d{2})(?:T(\d{2}):(\d{2}):(\d{2})(?:\.\d+)?(?:(Z)|([+-])(\d{2}):(\d{2})))?$",
        )
        .expect("static pattern")
    });
    let c = re.captures(s.trim()).ok_or_else(|| bad_ts(s))?;
    let n = |i: usize| {
        c.get(i)
            .map_or(0, |m| m.as_str().parse::<i64>().unwrap_or(0))
    };
    let (y, mo, d) = (n(1), n(2), n(3));
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let dim = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=12).contains(&mo) || d < 1 || d > dim[(mo - 1) as usize] {
        return Err(bad_ts(s));
    }
    let (h, mi, se) = (n(4), n(5), n(6));
    if h > 23 || mi > 59 || se > 59 {
        return Err(bad_ts(s));
    }
    let offset = match c.get(8).map(|m| m.as_str()) {
        Some(sign) => {
            let (oh, om) = (n(9), n(10));
            if oh > 23 || om > 59 {
                return Err(bad_ts(s));
            }
            (oh * 3600 + om * 60) * if sign == "-" { -1 } else { 1 }
        }
        None => 0,
    };
    Ok(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se - offset)
}

pub fn format_ts(t: i64) -> String {
    let (y, m, d) = civil_from_days(t.div_euclid(86_400));
    let r = t.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        r / 3600,
        r % 3600 / 60,
        r % 60
    )
}

fn row(j: &Value, created: i64, updated: i64) -> Value {
    let mut o = crate::reads::journal_row(j, true);
    o["updated_on"] = j["updated_on"].clone();
    o["edited"] = json!(updated > created);
    o
}

/// Journals the cursor selects, oldest first, at most `limit`. `Since` is inclusive and also returns journals whose
/// note was edited at or after it; it orders by (created_on, id), which is how Redmine orders them, because the Server
/// reverses the list for a user who prefers newest-first comments. `AfterJournal` is exclusive and orders by id (ids
/// follow insertion), so a continuation never skips a journal that a `limit` cut off.
pub fn select(journals: &[Value], cursor: Cursor, limit: usize) -> Selected {
    let mut all: Vec<(i64, i64, u64, &Value)> = journals
        .iter()
        .filter_map(|j| {
            let id = j["id"].as_u64()?;
            let c = j["created_on"]
                .as_str()
                .and_then(|s| parse_ts(s).ok())
                .unwrap_or(i64::MAX);
            let u = j["updated_on"]
                .as_str()
                .and_then(|s| parse_ts(s).ok())
                .unwrap_or(c);
            Some((c, u, id, j))
        })
        .collect();
    let high = all.iter().map(|x| x.2).max().unwrap_or(0);
    all.retain(|(c, u, id, _)| match cursor {
        Cursor::Since(t) => *c >= t || *u >= t,
        Cursor::AfterJournal(n) => *id > n,
    });
    match cursor {
        Cursor::Since(_) => all.sort_by_key(|x| (x.0, x.2)),
        Cursor::AfterJournal(_) => all.sort_by_key(|x| x.2),
    }
    let total = all.len();
    let kept = &all[..total.min(limit)];
    let floor = match cursor {
        Cursor::AfterJournal(n) => n,
        Cursor::Since(_) => 0,
    };
    let next_after_journal = if kept.len() == total {
        high.max(floor)
    } else {
        // Never skip: if a cut-off journal has a lower id than a kept one (created_on out of id order), step back so
        // the continuation repeats a kept journal rather than losing the cut-off one.
        let kept_max = kept.iter().map(|x| x.2).max().unwrap_or(0);
        let cut_min = all[kept.len()..]
            .iter()
            .map(|x| x.2)
            .min()
            .unwrap_or(u64::MAX);
        kept_max.min(cut_min.saturating_sub(1)).max(floor)
    };
    Selected {
        total,
        next_after_journal,
        next_since: kept
            .last()
            .and_then(|x| x.3["created_on"].as_str().map(str::to_string)),
        rows: kept.iter().map(|(c, u, _, j)| row(j, *c, *u)).collect(),
    }
}

/// `issue changes`: one request (`include=journals`), then the cursor selects. `meta.complete` goes false (through
/// `sections.journals`) only when `limit` cut matching journals off; the Server itself never pages journals.
pub fn changes(
    api: &dyn Api,
    id: u64,
    since: Option<&str>,
    after_journal: Option<u64>,
    limit: usize,
) -> Result<(Value, Option<usize>), Error> {
    let cursor = match (since, after_journal) {
        (Some(s), None) => Cursor::Since(parse_ts(s)?),
        (None, Some(n)) => Cursor::AfterJournal(n),
        (None, None) => {
            return Err(Error::validation(
                "cursor_required",
                "give --since TIME or --after-journal ID",
            ));
        }
        (Some(_), Some(_)) => {
            return Err(Error::validation(
                "conflicting_cursors",
                "--since and --after-journal are two different cursors: use one",
            ));
        }
    };
    if limit == 0 {
        return Err(Error::validation(
            "invalid_limit",
            "--limit must be at least 1",
        ));
    }
    let v = api
        .get(
            &format!("/issues/{id}.json"),
            &[("include", "journals".into())],
        )
        .map_err(|e| map_err(e, false))?;
    let issue = &v["issue"];
    let Some(journals) = issue["journals"].as_array() else {
        return Err(Error::new(
            "bad_response",
            "response has no 'issue.journals'",
            12,
            false,
        ));
    };
    let sel = select(journals, cursor, limit);
    let out = json!({
        "issue_id": id,
        "issue_updated_on": issue["updated_on"],
        "since": since.map(|s| parse_ts(s).map(format_ts)).transpose()?,
        "after_journal": after_journal,
        "journals": sel.rows,
        "next_cursor": {"after_journal": sel.next_after_journal, "since": sel.next_since},
        "sections": {"journals": crate::reads::count(sel.total, sel.rows.len())},
        "untrusted": ["journals.notes", "journals.details"],
    });
    Ok((crate::reads::scrub(&out), None))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn j(id: u64, created: &str, updated: &str) -> Value {
        json!({"id": id, "created_on": created, "updated_on": updated, "notes": format!("n{id}"),
               "private_notes": false, "user": {"id": 1, "name": "A"}, "details": []})
    }
    fn ids(s: &Selected) -> Vec<u64> {
        s.rows.iter().map(|r| r["id"].as_u64().unwrap()).collect()
    }

    #[test]
    fn since_with_limit_continues_through_after_journal_without_skip_or_repeat() {
        let t = "2026-01-01T00:00:00Z";
        let journals: Vec<Value> = (1..=5).map(|i| j(i, t, t)).collect();
        let mut seen = vec![];
        let mut s = select(&journals, Cursor::Since(parse_ts(t).unwrap()), 2);
        loop {
            seen.extend(ids(&s));
            if s.rows.len() == s.total {
                break;
            }
            s = select(&journals, Cursor::AfterJournal(s.next_after_journal), 2);
        }
        assert_eq!(seen, vec![1, 2, 3, 4, 5]);
        // next_since is inclusive: with more same-second journals than the limit it repeats the page (documented).
        let first = select(&journals, Cursor::Since(parse_ts(t).unwrap()), 2);
        let again = select(
            &journals,
            Cursor::Since(parse_ts(first.next_since.as_deref().unwrap()).unwrap()),
            2,
        );
        assert_eq!(ids(&first), ids(&again));
    }

    #[test]
    fn a_cut_never_skips_a_journal_whose_id_is_lower_than_a_kept_one() {
        // id 3 was created before id 2 (clock skew): ordered by (created_on, id) the page is [3], cut-off is [2]
        let journals = vec![
            j(3, "2026-01-01T00:00:00Z", "2026-01-01T00:00:00Z"),
            j(2, "2026-01-01T00:00:01Z", "2026-01-01T00:00:01Z"),
        ];
        let s = select(&journals, Cursor::Since(0), 1);
        assert_eq!(ids(&s), vec![3]);
        let next = select(&journals, Cursor::AfterJournal(s.next_after_journal), 5);
        assert!(ids(&next).contains(&2), "{:?}", ids(&next));
    }

    #[test]
    fn timestamps_parse_to_utc_seconds_and_format_back() {
        assert_eq!(parse_ts("1970-01-01T00:00:00Z").unwrap(), 0);
        assert_eq!(parse_ts("2026-11-10T12:00:00Z").unwrap(), 1_794_312_000);
        assert_eq!(
            parse_ts("2026-11-10T14:00:00+02:00").unwrap(),
            parse_ts("2026-11-10T12:00:00Z").unwrap()
        );
        assert_eq!(
            parse_ts("2026-11-10").unwrap(),
            parse_ts("2026-11-10T00:00:00Z").unwrap()
        );
        assert_eq!(format_ts(1_794_312_000), "2026-11-10T12:00:00Z");
        assert_eq!(
            format_ts(parse_ts("2024-02-29T23:59:59Z").unwrap()),
            "2024-02-29T23:59:59Z"
        );
    }

    #[test]
    fn bad_timestamps_are_validation_errors() {
        for bad in [
            "",
            "yesterday",
            "2026-13-01",
            "2026-02-30",
            "2026-11-10T25:00:00Z",
            "2026-11-10T12:00:00",
            "12:00",
        ] {
            let e = parse_ts(bad).unwrap_err();
            assert_eq!(e.code, "invalid_timestamp", "{bad}");
            assert_eq!(e.exit_code(), 2);
        }
    }

    #[test]
    fn since_is_inclusive_so_a_journal_in_the_same_second_is_never_missed() {
        let js = [
            j(1, "2026-11-10T11:59:59Z", "2026-11-10T11:59:59Z"),
            j(2, "2026-11-10T12:00:00Z", "2026-11-10T12:00:00Z"),
            j(3, "2026-11-10T12:00:00Z", "2026-11-10T12:00:00Z"),
            j(4, "2026-11-10T12:00:01Z", "2026-11-10T12:00:01Z"),
        ];
        let s = select(
            &js,
            Cursor::Since(parse_ts("2026-11-10T12:00:00Z").unwrap()),
            25,
        );
        assert_eq!(ids(&s), [2, 3, 4]);
        assert_eq!(s.next_after_journal, 4);
        assert_eq!(s.next_since.as_deref(), Some("2026-11-10T12:00:01Z"));
    }

    #[test]
    fn order_is_created_on_then_id_whatever_order_the_server_used() {
        // Redmine reverses the journals of a user who prefers newest-first comments.
        let js = [
            j(9, "2026-11-10T12:00:05Z", "2026-11-10T12:00:05Z"),
            j(7, "2026-11-10T12:00:00Z", "2026-11-10T12:00:00Z"),
            j(8, "2026-11-10T12:00:00Z", "2026-11-10T12:00:00Z"),
        ];
        let s = select(&js, Cursor::Since(0), 25);
        assert_eq!(ids(&s), [7, 8, 9]);
    }

    #[test]
    fn an_edited_note_is_returned_by_since_and_flagged() {
        let js = [j(1, "2026-11-01T10:00:00Z", "2026-11-10T13:00:00Z")];
        let s = select(
            &js,
            Cursor::Since(parse_ts("2026-11-10T12:00:00Z").unwrap()),
            25,
        );
        assert_eq!(ids(&s), [1]);
        assert_eq!(s.rows[0]["edited"], true);
        let s = select(&js, Cursor::AfterJournal(1), 25);
        assert!(s.rows.is_empty(), "the id cursor cannot see edits");
    }

    #[test]
    fn after_journal_is_exclusive_ordered_by_id_and_has_gaps_for_hidden_journals() {
        let js = [
            j(10, "2026-11-10T12:00:00Z", "2026-11-10T12:00:00Z"),
            j(14, "2026-11-10T12:00:00Z", "2026-11-10T12:00:00Z"),
            j(12, "2026-11-10T12:00:00Z", "2026-11-10T12:00:00Z"),
        ];
        let s = select(&js, Cursor::AfterJournal(10), 25);
        assert_eq!(ids(&s), [12, 14]);
        assert_eq!(s.next_after_journal, 14);
    }

    #[test]
    fn nothing_new_keeps_the_cursor_where_it_was() {
        let js = [j(10, "2026-11-10T12:00:00Z", "2026-11-10T12:00:00Z")];
        let s = select(&js, Cursor::AfterJournal(10), 25);
        assert!(s.rows.is_empty() && s.total == 0);
        assert_eq!(s.next_after_journal, 10);
        assert_eq!(s.next_since, None);
    }

    #[test]
    fn a_limit_truncates_and_the_cursor_continues_after_the_last_returned() {
        let js: Vec<Value> = (1..=5)
            .map(|i| j(i, "2026-11-10T12:00:00Z", "2026-11-10T12:00:00Z"))
            .collect();
        let first = select(&js, Cursor::AfterJournal(0), 2);
        assert_eq!(
            (ids(&first), first.total, first.next_after_journal),
            (vec![1, 2], 5, 2)
        );
        let next = select(&js, Cursor::AfterJournal(first.next_after_journal), 2);
        assert_eq!(ids(&next), [3, 4]);
        let last = select(&js, Cursor::AfterJournal(next.next_after_journal), 2);
        assert_eq!((ids(&last), last.total), (vec![5], 1));
    }
}
