use serde_json::Value;

use crate::db::{Db, InsertPrOutcome};

use super::MutationScope;

pub fn upsert_local_review_checked(
    db: &Db,
    expected: &MutationScope,
    current: &MutationScope,
    endpoint: &str,
    review: &Value,
) -> anyhow::Result<()> {
    expected.ensure_current(current)?;
    db.upsert_local_review_scoped(endpoint, 0, review)
}

pub fn local_pr_update_checked(
    db: &Db,
    expected: &MutationScope,
    current: &MutationScope,
    endpoint: &str,
    repo: &str,
    number: i64,
    field: &str,
    value: &Value,
) -> anyhow::Result<()> {
    expected.ensure_current(current)?;
    db.local_pr_update_scoped(endpoint, 0, repo, number, field, value)
}

pub fn copy_prs_to_scoped_checked(
    src: &Db,
    dst: &Db,
    expected: &MutationScope,
    current: &MutationScope,
    endpoint: &str,
    keys: &[(String, i64)],
) -> anyhow::Result<(usize, usize, usize)> {
    expected.ensure_current(current)?;
    Db::copy_prs_to_scoped(src, dst, endpoint, keys)
}

pub fn delete_prs_checked(
    db: &Db,
    expected: &MutationScope,
    current: &MutationScope,
    keys: &[(String, i64)],
) -> anyhow::Result<usize> {
    expected.ensure_current(current)?;
    db.delete_prs(keys)
}

pub fn insert_pr_from_inbox_checked(
    db: &Db,
    expected: &MutationScope,
    current: &MutationScope,
    pr: &Value,
) -> anyhow::Result<InsertPrOutcome> {
    expected.ensure_current(current)?;
    db.insert_pr_from_inbox(pr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workbench::MutationScopeMismatch;

    fn pr(number: i64) -> Value {
        serde_json::json!({
            "repo": "o/r", "number": number, "title": "kept", "head_sha": "head-1",
            "status": "pending", "source": "inbox"
        })
    }

    fn assert_mismatch(error: &anyhow::Error) {
        assert_eq!(
            error
                .downcast_ref::<MutationScopeMismatch>()
                .expect("scope mismatch")
                .code(),
            "generation_mismatch"
        );
    }

    #[test]
    fn checked_mutations_reject_true_aba_without_any_write_side_effects() {
        let expected = MutationScope::new("a", 1);
        let current = MutationScope::new("a", 3);
        let db = Db::open_memory().unwrap();
        db.upsert_pr(&pr(1)).unwrap();

        assert_mismatch(
            &local_pr_update_checked(
                &db,
                &expected,
                &current,
                "",
                "o/r",
                1,
                "priority",
                &serde_json::json!(3),
            )
            .unwrap_err(),
        );
        assert_mismatch(
            &insert_pr_from_inbox_checked(&db, &expected, &current, &pr(2)).unwrap_err(),
        );
        assert_mismatch(
            &upsert_local_review_checked(
                &db,
                &expected,
                &current,
                "",
                &serde_json::json!({
                    "repo": "o/r", "number": 1, "head_sha": "head-1", "score": 9.0
                }),
            )
            .unwrap_err(),
        );
        assert_mismatch(
            &delete_prs_checked(&db, &expected, &current, &[("o/r".into(), 1)]).unwrap_err(),
        );
        let dst = Db::open_memory().unwrap();
        assert_mismatch(
            &copy_prs_to_scoped_checked(&db, &dst, &expected, &current, "", &[("o/r".into(), 1)])
                .unwrap_err(),
        );

        let row = db.get_pr_full("o/r", 1).unwrap().unwrap();
        assert_eq!(row["priority"], 0);
        assert!(!db.pr_exists("o/r", 2).unwrap());
        assert!(db.get_review("o/r", 1).unwrap().is_none());
        assert!(!db.is_tombstoned("o/r", 1).unwrap());
        assert!(db.outbox_drain_scoped("", 0).unwrap().is_empty());
        assert!(dst.list_pr_keys().unwrap().is_empty());
    }
}
