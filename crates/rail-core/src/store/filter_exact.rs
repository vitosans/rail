//! Literal message criteria for contextual split creation. JSON preserves quoted subjects
//! and label identifiers without reinterpreting them as Rail filter operators.

use std::fmt;

use rusqlite::types::Value;
use serde::{Deserialize, Serialize};

use super::{MAX_FILTER_CHARS, mailbox_is};

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ExactMatch {
    Sender(String),
    Domain(String),
    Recipient(String),
    Subject(String),
    /// The stable account address and provider label ID (labels may share display names).
    Label {
        account: String,
        remote_id: String,
    },
}

impl fmt::Debug for ExactMatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.kind())
    }
}

impl ExactMatch {
    fn kind(&self) -> &'static str {
        match self {
            Self::Sender(_) => "sender",
            Self::Domain(_) => "domain",
            Self::Recipient(_) => "recipient",
            Self::Subject(_) => "subject",
            Self::Label { .. } => "label",
        }
    }

    pub(super) fn valid(&self) -> bool {
        let safe = |s: &str| {
            !s.trim().is_empty()
                && !s.chars().any(|c| {
                    c.is_control()
                        || crate::config::is_format_char(c)
                        || matches!(c, '\u{2028}' | '\u{2029}')
                })
        };
        match self {
            Self::Sender(s) | Self::Recipient(s) => {
                safe(s) && crate::splits::normalize_mailbox(s).is_ok()
            }
            Self::Domain(s) => safe(s) && !s.contains('@') && !s.chars().any(char::is_whitespace),
            Self::Subject(s) => safe(s),
            Self::Label { account, remote_id } => safe(account) && safe(remote_id),
        }
    }

    /// A round-trippable filter, or None if it would exceed the split definition limit.
    pub fn to_filter_text(&self) -> Option<String> {
        if !self.valid() {
            return None;
        }
        let encoded = format!("exact:{}", serde_json::to_string(self).ok()?);
        (encoded.len() <= MAX_FILTER_CHARS).then_some(encoded)
    }

    pub(super) fn description(&self) -> String {
        match self {
            Self::Sender(v) | Self::Recipient(v) | Self::Subject(v) | Self::Domain(v) => {
                format!("{} is {v}", self.kind())
            }
            Self::Label { remote_id, .. } => format!("provider label {remote_id}"),
        }
    }

    pub(super) fn message_condition(&self) -> (String, Vec<Value>) {
        match self {
            Self::Sender(address) => (mailbox_is("m.from_json"), vec![Value::Text(address.clone())]),
            Self::Recipient(address) => {
                let any = ["m.to_json", "m.cc_json", "m.bcc_json"].map(mailbox_is).join(" OR ");
                (format!("({any})"), vec![Value::Text(address.clone()); 3])
            }
            Self::Domain(domain) => {
                let suffix = format!("@{domain}");
                let sql = "EXISTS (SELECT 1 FROM json_each(CASE WHEN json_valid(m.from_json)
                    THEN m.from_json ELSE '[]' END) j
                    WHERE substr(json_extract(j.value, '$.address'), -length(?)) = ? COLLATE NOCASE)";
                (sql.into(), vec![Value::Text(suffix.clone()), Value::Text(suffix)])
            }
            Self::Subject(subject) => ("m.subject = ? COLLATE NOCASE".into(), vec![Value::Text(subject.clone())]),
            Self::Label { account, remote_id } => (
                "EXISTS (SELECT 1 FROM message_folders mf JOIN folders f ON f.id=mf.folder_id
                 JOIN accounts a ON a.id=f.account_id
                 WHERE mf.message_id=m.id AND f.account_id=m.account_id AND a.address=? AND f.remote_id=?)".into(),
                vec![Value::Text(account.clone()), Value::Text(remote_id.clone())],
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::filter::{parse, parse_local};

    #[test]
    fn exact_message_rules_match_literal_headers_within_the_thread_account() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute_batch(
            r#"CREATE TABLE threads(id INTEGER, account_id INTEGER);
               CREATE TABLE messages(thread_id INTEGER, account_id INTEGER, subject TEXT,
                    from_json TEXT, to_json TEXT, cc_json TEXT, bcc_json TEXT);
               INSERT INTO threads VALUES (1,1),(2,1),(3,1),(4,1);
               INSERT INTO messages VALUES
                 (1,1,'Rate 10%_A','[{"address":"Sales@Shop.Example"}]','[]','[]','[{"address":"Box@Mail.Example"}]'),
                 (2,1,'Rate 100XA','[{"address":"sales@sub.shop.example"}]','[{"address":"xbox@mail.example"}]','[]','[]'),
                 (3,1,'Re: Rate 10%_A','[{"address":"sales@shop.example.test"}]','[]','[{"name":"box@mail.example","address":"other@mail.example"}]','[]'),
                 (4,2,'Rate 10%_A','[{"address":"sales@shop.example"}]','[{"address":"box@mail.example"}]','[]','[]');"#,
        ).unwrap();
        for rule in [
            ExactMatch::Sender("sales@shop.example".into()),
            ExactMatch::Domain("shop.example".into()),
            ExactMatch::Recipient("box@mail.example".into()),
            ExactMatch::Subject("Rate 10%_A".into()),
        ] {
            let filter = parse_local(&rule.to_filter_text().unwrap());
            let (condition, values) = filter.message_sql(0).unwrap();
            let query = format!("SELECT t.id FROM threads t WHERE {condition} ORDER BY t.id");
            let mut statement = conn.prepare(&query).unwrap();
            let ids: Vec<i64> = statement
                .query_map(rusqlite::params_from_iter(values), |row| row.get(0))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            assert_eq!(ids, [1], "{rule:?}");
        }
    }

    #[test]
    fn a_literal_criterion_round_trips_without_reinterpreting_its_contents() {
        let rule = ExactMatch::Subject(r#"Re: "A" \ B %_ from:<x@y.test>"#.into());
        let text = rule.to_filter_text().unwrap();
        assert_eq!(parse_local(&text).exact, Some(rule));
        assert!(
            parse(&text).exact.is_none(),
            "legacy searches keep their established grammar"
        );
        for bad in [r#"exact:{"subject":""}"#, r#"exact:{"unknown":"mail"}"#] {
            assert!(!parse_local(bad).has_condition());
            assert_eq!(parse_local(bad).message_sql(0).unwrap().0, "0");
        }
        assert!(
            ExactMatch::Subject("hidden\u{202e}text".into())
                .to_filter_text()
                .is_none()
        );
        assert!(
            ExactMatch::Subject("x".repeat(1024))
                .to_filter_text()
                .is_none()
        );
    }
}
