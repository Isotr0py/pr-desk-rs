use serde::Deserialize;
use serde_json::Value;

pub const LIST_CONTRACT_FIXTURE_JSON: &str =
    include_str!("../../webui/src/test/fixtures/workbench-list.json");

#[derive(Debug, Deserialize)]
pub struct ListContractFixture {
    pub rows: Vec<Value>,
    pub repository_updated_desc: GroupShape,
    pub repository_updated_asc: GroupShape,
    pub priority_score_desc: GroupShape,
    pub score_ascending_numbers: Vec<i64>,
    pub score_descending_numbers: Vec<i64>,
    pub pinned_tie_break_ids: Vec<String>,
}

#[derive(Debug, Deserialize, PartialEq, Eq)]
pub struct GroupShape {
    pub labels: Vec<String>,
    pub numbers: Vec<Vec<i64>>,
}

pub fn list_contract_fixture() -> ListContractFixture {
    serde_json::from_str(LIST_CONTRACT_FIXTURE_JSON).expect("list contract fixture must be valid")
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::{build_sections, compare_rows_with_identity};

    fn sorted(rows: &[Value], column: &str, ascending: bool) -> Vec<Value> {
        let mut rows = rows.to_vec();
        rows.sort_by(|a, b| compare_rows_with_identity(a, b, column, ascending));
        rows
    }

    fn numbers(rows: &[Value]) -> Vec<i64> {
        rows.iter()
            .map(|row| row["number"].as_i64().unwrap_or(0))
            .collect()
    }

    fn grouped(rows: &[Value], column: &str, ascending: bool, by_repo: bool) -> GroupShape {
        let mut groups: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for row in rows {
            let key = if by_repo {
                row["repo"].as_str().unwrap_or("").to_string()
            } else {
                row["priority"].as_i64().unwrap_or(0).to_string()
            };
            groups.entry(key).or_default().push(row.clone());
        }
        let mut labels = Vec::new();
        let mut numbers = Vec::new();
        for (key, rows) in groups {
            labels.push(if by_repo {
                key
            } else {
                match key.parse::<i64>().unwrap_or(0) {
                    0 => "—".into(),
                    priority => super::super::priority_label(priority).into(),
                }
            });
            numbers.push(self::numbers(&sorted(&rows, column, ascending)));
        }
        GroupShape { labels, numbers }
    }

    fn ids(rows: &[Value]) -> Vec<String> {
        rows.iter()
            .map(|row| {
                format!(
                    "{}#{}",
                    row["repo"].as_str().unwrap_or(""),
                    row["number"].as_i64().unwrap_or(0)
                )
            })
            .collect()
    }

    #[test]
    fn rust_and_web_share_one_list_answer_fixture() {
        let fixture = list_contract_fixture();
        assert_eq!(
            grouped(&fixture.rows, "upd", false, true),
            fixture.repository_updated_desc
        );
        assert_eq!(
            grouped(&fixture.rows, "upd", true, true),
            fixture.repository_updated_asc
        );
        assert_eq!(
            grouped(&fixture.rows, "score", false, false),
            fixture.priority_score_desc
        );
        assert_eq!(
            numbers(&sorted(&fixture.rows, "score", true)),
            fixture.score_ascending_numbers
        );
        assert_eq!(
            numbers(&sorted(&fixture.rows, "score", false)),
            fixture.score_descending_numbers
        );

        let tied: Vec<Value> = fixture
            .rows
            .iter()
            .map(|row| {
                let mut row = row.clone();
                row["score"] = serde_json::json!(9.0);
                row["pinned"] = serde_json::json!(if row["number"].as_i64() == Some(2) {
                    1
                } else {
                    0
                });
                row
            })
            .collect();
        assert_eq!(
            ids(&sorted(&tied, "score", false)),
            fixture.pinned_tie_break_ids
        );
    }

    #[test]
    fn native_sections_use_the_same_updated_directions() {
        let fixture = list_contract_fixture();
        let descending = build_sections(&fixture.rows, "en", "upd", false);
        assert_eq!(
            descending
                .iter()
                .map(|section| section.key)
                .collect::<Vec<_>>(),
            ["needs-review", "reviewed"]
        );
        assert_eq!(
            descending[0]
                .idxs
                .iter()
                .map(|index| fixture.rows[*index]["number"].as_i64().unwrap_or(0))
                .collect::<Vec<_>>(),
            [3, 2]
        );
        let ascending = build_sections(&fixture.rows, "en", "upd", true);
        assert_eq!(
            ascending[0]
                .idxs
                .iter()
                .map(|index| fixture.rows[*index]["number"].as_i64().unwrap_or(0))
                .collect::<Vec<_>>(),
            [2, 3]
        );
    }
}
