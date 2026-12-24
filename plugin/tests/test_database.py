import base64
import importlib.util
import json
import sqlite3
import tempfile
import unittest
from pathlib import Path


_DATABASE_PATH = Path(__file__).resolve().parents[1] / "database.py"
_SPEC = importlib.util.spec_from_file_location("pr_desk_database", _DATABASE_PATH)
assert _SPEC is not None and _SPEC.loader is not None
_DATABASE = importlib.util.module_from_spec(_SPEC)
_SPEC.loader.exec_module(_DATABASE)
Database = _DATABASE.Database
SCHEMA_VERSION = _DATABASE.SCHEMA_VERSION


EXPECTED_COLUMNS = {
    "prs": {
        "repo", "number", "title", "author", "url", "head_sha", "status", "tags",
        "role", "on_board", "priority", "pinned", "ci_status", "review_decision",
        "turn", "updated_at", "source", "recent_commits", "extras_detail",
        "extras_updated_at", "author_orgs", "additions", "deletions",
        "importance_score", "importance_factors", "importance_version",
        "importance_updated_at", "importance_method", "importance_input_hash",
        "assignees", "ci_head_sha",
    },
    "reviews": {
        "repo", "number", "head_sha", "score", "dimensions", "summary",
        "flagged_files", "reviewed_at", "high_value", "oversized", "files_changed",
        "additions", "deletions", "size_label", "pushed", "comments",
        "scoring_version", "input_hash", "endpoint", "generation",
    },
    "todos": {
        "id", "text", "repo", "number", "done", "priority", "created_at",
        "done_at", "updated_at",
    },
    "sync_state": {"key", "value", "endpoint", "generation"},
    "outbox": {"id", "kind", "payload", "created_at", "endpoint", "generation"},
    "diff_cache": {"repo", "number", "diff", "fetched_at", "head_sha"},
    "deleted_prs": {"repo", "number", "deleted_at"},
    "sync_changes": {
        "id", "table_name", "key1", "key2", "key3", "deleted", "changed_at",
    },
    "agent_reviews": {
        "repo", "number", "session_id", "workspace", "requested_base_sha",
        "requested_head_sha", "reviewed_base_sha", "reviewed_head_sha",
        "active_run_id", "status", "verdict", "summary", "validation",
        "last_ci_status", "acknowledged_at", "error", "created_at", "updated_at",
    },
    "agent_review_runs": {
        "id", "repo", "number", "kind", "status", "base_sha", "head_sha",
        "parent_head_sha", "session_id", "workspace", "scope_complete",
        "report_json", "error", "created_at", "started_at", "finished_at",
    },
    "agent_findings": {
        "id", "repo", "number", "fingerprint", "severity", "category", "path",
        "start_line", "end_line", "title", "evidence", "suggestion", "status",
        "human_status", "first_head_sha", "last_head_sha", "resolution_note",
        "updated_at",
    },
    "agent_decisions": {
        "id", "repo", "number", "run_id", "kind", "title", "context",
        "options_json", "review_event", "merge_method", "status", "answer",
        "result", "created_at", "resolved_at",
    },
    "kimi_acp_sessions": {
        "repo", "number", "session_id", "cwd", "workspace_root", "base_sha",
        "head_sha", "created_at", "updated_at",
    },
}


class DatabaseTest(unittest.TestCase):
    def setUp(self):
        self.tempdir = tempfile.TemporaryDirectory()
        self.addCleanup(self.tempdir.cleanup)
        self.path = Path(self.tempdir.name) / "nested" / "pr-desk.sqlite3"
        self.db = Database(self.path)
        self.addCleanup(self.db.close)

    def test_full_v12_schema_and_ci_trigger(self):
        schema = self.db.schema()
        self.assertEqual(schema["user_version"], SCHEMA_VERSION)
        self.assertEqual(set(schema["tables"]), set(EXPECTED_COLUMNS))
        for table, expected in EXPECTED_COLUMNS.items():
            with self.subTest(table=table):
                self.assertEqual(
                    {column["name"] for column in schema["tables"][table]}, expected
                )
        object_names = {item["name"] for item in schema["objects"]}
        self.assertIn("prs_ci_status_head", object_names)
        self.assertIn("idx_agent_review_runs_active", object_names)
        self.assertIn("outbox_sync_scope", object_names)

        self.db.execute(
            "INSERT INTO prs(repo,number,head_sha,ci_status) VALUES (?,?,?,?)",
            ("o/r", 1, "head-a", "success"),
        )
        self.db.execute(
            "UPDATE prs SET ci_status='failure' WHERE repo='o/r' AND number=1"
        )
        row = self.db.query("SELECT ci_head_sha FROM prs")["rows"][0]
        self.assertEqual(row["ci_head_sha"], "head-a")

    def test_crud_ddl_returning_and_named_parameters(self):
        created = self.db.execute("CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT, value INTEGER)")
        self.assertEqual(created["affected_rows"], 0)
        inserted = self.db.execute(
            "INSERT INTO items(name,value) VALUES (:name,:value)",
            {"name": "one", "value": 10},
        )
        self.assertEqual(inserted["affected_rows"], 1)
        self.assertEqual(inserted["last_insert_id"], 1)
        self.db.execute("INSERT INTO items(name,value) VALUES (?,?)", ["two", 20])

        rows = self.db.query(
            "SELECT * FROM items WHERE value >= :minimum ORDER BY id",
            {"minimum": 10},
        )["rows"]
        self.assertEqual([row["name"] for row in rows], ["one", "two"])
        returned = self.db.execute(
            "UPDATE items SET value=value+? WHERE name=? RETURNING id,name,value",
            (5, "one"),
        )
        self.assertEqual(returned["rows"], [{"id": 1, "name": "one", "value": 15}])
        self.assertEqual(returned["affected_rows"], 1)
        deleted = self.db.execute(
            "DELETE FROM items WHERE id=? RETURNING name", (2,)
        )
        self.assertEqual(deleted["rows"], [{"name": "two"}])
        self.db.execute("DROP TABLE items")
        self.assertEqual(self.db.schema("items")["columns"], [])

    def test_query_is_read_only_and_recovers_after_errors(self):
        self.db.execute("CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT)")
        self.db.execute("INSERT INTO items(name) VALUES ('safe')")
        for sql in (
            "INSERT INTO items(name) VALUES ('bad')",
            "UPDATE items SET name='bad'",
            "DELETE FROM items",
            "CREATE TABLE forbidden(id INTEGER)",
            "PRAGMA user_version=99",
        ):
            with self.subTest(sql=sql), self.assertRaises(sqlite3.Error):
                self.db.query(sql)
        self.assertEqual(
            self.db.query("SELECT name FROM items")["rows"], [{"name": "safe"}]
        )
        self.assertEqual(self.db.schema()["user_version"], SCHEMA_VERSION)
        with self.assertRaises(sqlite3.Error):
            self.db.query("SELECT * FROM missing_table")
        self.assertEqual(self.db.query("SELECT 1 AS n")["rows"], [{"n": 1}])

    def test_query_pragma_whitelist_and_attach_cannot_escape(self):
        self.assertTrue(self.db.query("PRAGMA table_info(prs)")["rows"])
        self.assertEqual(
            self.db.query("PRAGMA user_version")["rows"],
            [{"user_version": SCHEMA_VERSION}],
        )
        escape_path = Path(self.tempdir.name) / "escaped.sqlite3"
        attach_sql = f"ATTACH DATABASE '{escape_path.as_posix()}' AS escaped"
        for sql in (
            "PRAGMA journal_mode",
            "PRAGMA journal_mode=OFF",
            "PRAGMA locking_mode=EXCLUSIVE",
            "PRAGMA writable_schema=ON",
            "PRAGMA query_only=OFF",
            "PRAGMA user_version=99",
            attach_sql,
            "DETACH DATABASE escaped",
            "SAVEPOINT escaped",
        ):
            with self.subTest(sql=sql), self.assertRaises(sqlite3.Error):
                self.db.query(sql)
            self.assertEqual(self.db.query("SELECT 1 AS n")["rows"], [{"n": 1}])
        self.db.execute("CREATE TABLE after_query(id INTEGER PRIMARY KEY)")
        self.db.execute("INSERT INTO after_query VALUES (1)")
        self.assertEqual(
            self.db.query("SELECT * FROM after_query")["rows"], [{"id": 1}]
        )
        self.assertEqual(self.db.schema()["user_version"], SCHEMA_VERSION)
        self.assertFalse(escape_path.exists())

    def test_query_limit_detects_truncation(self):
        self.db.execute("CREATE TABLE numbers(n INTEGER)")
        self.db.execute_batch(
            [{"sql": "INSERT INTO numbers VALUES (?)", "parameters": [n]} for n in range(3)]
        )
        result = self.db.query("SELECT n FROM numbers ORDER BY n", limit=2)
        self.assertEqual(result["rows"], [{"n": 0}, {"n": 1}])
        self.assertEqual(result["row_count"], 2)
        self.assertTrue(result["truncated"])
        complete = self.db.query("SELECT n FROM numbers ORDER BY n", limit=3)
        self.assertFalse(complete["truncated"])
        empty = self.db.query("SELECT n FROM numbers", limit=0)
        self.assertEqual(empty["rows"], [])
        self.assertTrue(empty["truncated"])
        with self.assertRaises(ValueError):
            self.db.query("SELECT 1", limit=-1)

    def test_blob_json_round_trip(self):
        payload = b"\x00\xff\x10binary"
        self.db.execute("CREATE TABLE blobs(id INTEGER PRIMARY KEY, data BLOB)")
        encoded = {"__type__": "blob", "base64": base64.b64encode(payload).decode("ascii")}
        self.db.execute("INSERT INTO blobs(data) VALUES (?)", [encoded])
        row = self.db.query("SELECT data FROM blobs")["rows"][0]["data"]
        self.assertEqual(row, encoded)
        self.assertEqual(base64.b64decode(row["base64"]), payload)
        returned = self.db.execute(
            "INSERT INTO blobs(data) VALUES (:data) RETURNING data",
            {"data": {"__type__": "blob", "base64": ""}},
        )
        self.assertEqual(returned["rows"][0]["data"]["base64"], "")
        with self.assertRaises(ValueError):
            self.db.execute(
                "INSERT INTO blobs(data) VALUES (?)",
                [{"__type__": "blob", "base64": "not base64!"}],
            )

    def test_execute_batch_success_and_atomic_rollback(self):
        result = self.db.execute_batch(
            [
                {"sql": "CREATE TABLE items(id INTEGER PRIMARY KEY, name TEXT UNIQUE)"},
                {"sql": "INSERT INTO items(name) VALUES (?)", "parameters": ["one"]},
                {
                    "sql": "INSERT INTO items(name) VALUES (:name) RETURNING id,name",
                    "parameters": {"name": "two"},
                },
                {"sql": "SELECT name FROM items ORDER BY id"},
            ]
        )
        self.assertEqual(result["statement_count"], 4)
        self.assertEqual(len(result["results"]), 4)
        self.assertEqual(result["results"][2]["rows"], [{"id": 2, "name": "two"}])
        self.assertNotIn("ok", result)

        with self.assertRaises(sqlite3.IntegrityError):
            self.db.execute_batch(
                [
                    {"sql": "INSERT INTO items(name) VALUES ('three')"},
                    {"sql": "CREATE TABLE rolled_back(id INTEGER)"},
                    {"sql": "INSERT INTO items(name) VALUES ('one')"},
                ]
            )
        self.assertEqual(
            self.db.query("SELECT name FROM items ORDER BY id")["rows"],
            [{"name": "one"}, {"name": "two"}],
        )
        self.assertEqual(self.db.schema("rolled_back")["columns"], [])

    def test_transaction_and_attach_injection_cannot_partially_commit(self):
        self.db.execute("CREATE TABLE batch_markers(value TEXT)")
        escape_path = Path(self.tempdir.name) / "batch-escaped.sqlite3"
        attach_sql = f"ATTACH DATABASE '{escape_path.as_posix()}' AS escaped"
        for sql in ("BEGIN", "COMMIT", "ROLLBACK", "SAVEPOINT s", attach_sql):
            with self.subTest(execute=sql), self.assertRaises(sqlite3.Error):
                self.db.execute(sql)

        for sql in ("COMMIT", "ROLLBACK", "SAVEPOINT s", "RELEASE s", attach_sql):
            with self.subTest(batch=sql), self.assertRaises(sqlite3.Error):
                self.db.execute_batch(
                    [
                        {"sql": "INSERT INTO batch_markers VALUES ('before')"},
                        {"sql": sql},
                        {"sql": "INSERT INTO batch_markers VALUES ('after')"},
                    ]
                )
            self.assertEqual(self.db.query("SELECT * FROM batch_markers")["rows"], [])
        self.db.execute("INSERT INTO batch_markers VALUES ('valid')")
        self.assertEqual(
            self.db.query("SELECT * FROM batch_markers")["rows"],
            [{"value": "valid"}],
        )
        self.assertFalse(escape_path.exists())

    def test_vacuum_is_allowed_only_outside_batch_transaction(self):
        self.db.execute("VACUUM")
        self.db.execute("CREATE TABLE vacuum_rollback(value TEXT)")
        with self.assertRaisesRegex(sqlite3.OperationalError, "cannot VACUUM"):
            self.db.execute_batch(
                [
                    {"sql": "INSERT INTO vacuum_rollback VALUES ('rolled back')"},
                    {"sql": "VACUUM"},
                ]
            )
        self.assertEqual(self.db.query("SELECT * FROM vacuum_rollback")["rows"], [])

    def test_schema_for_table_and_unknown_name(self):
        schema = self.db.schema("prs")
        self.assertEqual(schema["table"], "prs")
        self.assertEqual({column["name"] for column in schema["columns"]}, EXPECTED_COLUMNS["prs"])
        self.assertTrue(any(column["pk"] for column in schema["columns"]))
        self.assertIn("prs_ci_status_head", {item["name"] for item in schema["objects"]})
        unknown = self.db.schema('missing"; DROP TABLE prs; --')
        self.assertEqual(unknown["columns"], [])
        self.assertIn("prs", self.db.schema()["tables"])

    def test_legacy_migration_idempotence_and_reopen_persistence(self):
        legacy_path = Path(self.tempdir.name) / "legacy.sqlite3"
        conn = sqlite3.connect(legacy_path)
        conn.executescript(
            """
            CREATE TABLE prs (
                repo TEXT NOT NULL, number INTEGER NOT NULL, title TEXT, author TEXT, url TEXT,
                head_sha TEXT, status TEXT NOT NULL DEFAULT 'pending', tags TEXT NOT NULL DEFAULT '[]',
                role TEXT NOT NULL DEFAULT 'reviewer', on_board INTEGER NOT NULL DEFAULT 0,
                priority INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0,
                ci_status TEXT, review_decision TEXT, turn TEXT, updated_at TEXT,
                PRIMARY KEY (repo, number)
            );
            CREATE TABLE reviews (
                repo TEXT NOT NULL, number INTEGER NOT NULL, head_sha TEXT NOT NULL, score REAL,
                dimensions TEXT, summary TEXT, flagged_files TEXT, reviewed_at TEXT,
                high_value INTEGER NOT NULL DEFAULT 0, oversized INTEGER NOT NULL DEFAULT 0,
                files_changed INTEGER, additions INTEGER, deletions INTEGER, size_label TEXT,
                PRIMARY KEY (repo, number, head_sha)
            );
            CREATE TABLE todos (
                id INTEGER PRIMARY KEY AUTOINCREMENT, text TEXT NOT NULL, repo TEXT, number INTEGER,
                done INTEGER NOT NULL DEFAULT 0, priority INTEGER NOT NULL DEFAULT 0,
                created_at TEXT, done_at TEXT, updated_at TEXT
            );
            CREATE TABLE sync_state (key TEXT PRIMARY KEY, value TEXT);
            CREATE TABLE outbox (
                id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, payload TEXT NOT NULL,
                created_at TEXT
            );
            CREATE TABLE diff_cache (
                repo TEXT NOT NULL, number INTEGER NOT NULL, diff TEXT NOT NULL, fetched_at TEXT,
                PRIMARY KEY (repo, number)
            );
            CREATE TABLE deleted_prs (
                repo TEXT NOT NULL, number INTEGER NOT NULL, deleted_at TEXT,
                PRIMARY KEY (repo, number)
            );
            INSERT INTO prs(repo,number,title,updated_at)
            VALUES ('o/r',7,'kept','2026-01-01T00:00:00Z');
            INSERT INTO reviews(repo,number,head_sha,reviewed_at)
            VALUES ('o/r',7,'head','2026-01-02T00:00:00Z');
            INSERT INTO todos(id,text,updated_at)
            VALUES (3,'kept','2026-01-03T00:00:00Z');
            INSERT INTO deleted_prs(repo,number,deleted_at)
            VALUES ('o/r',8,'2026-01-04T00:00:00Z');
            PRAGMA user_version=1;
            """
        )
        conn.close()

        legacy = Database(legacy_path)
        legacy.close()
        legacy = Database(legacy_path)
        self.addCleanup(legacy.close)
        schema = legacy.schema()
        self.assertEqual(schema["user_version"], SCHEMA_VERSION)
        self.assertEqual(set(schema["tables"]), set(EXPECTED_COLUMNS))
        for table, expected in EXPECTED_COLUMNS.items():
            self.assertEqual(
                {column["name"] for column in schema["tables"][table]}, expected
            )
        self.assertEqual(
            legacy.query("SELECT repo,number,title,source FROM prs")["rows"],
            [{"repo": "o/r", "number": 7, "title": "kept", "source": "github"}],
        )
        self.assertEqual(
            legacy.query(
                "SELECT table_name,key1,key2,key3,deleted,changed_at "
                "FROM sync_changes ORDER BY id"
            )["rows"],
            [
                {
                    "table_name": "prs",
                    "key1": "o/r",
                    "key2": "7",
                    "key3": None,
                    "deleted": 0,
                    "changed_at": "2026-01-01T00:00:00Z",
                },
                {
                    "table_name": "reviews",
                    "key1": "o/r",
                    "key2": "7",
                    "key3": "head",
                    "deleted": 0,
                    "changed_at": "2026-01-02T00:00:00Z",
                },
                {
                    "table_name": "todos",
                    "key1": "3",
                    "key2": None,
                    "key3": None,
                    "deleted": 0,
                    "changed_at": "2026-01-03T00:00:00Z",
                },
                {
                    "table_name": "prs",
                    "key1": "o/r",
                    "key2": "8",
                    "key3": None,
                    "deleted": 1,
                    "changed_at": "2026-01-04T00:00:00Z",
                },
            ],
        )
        pulled = legacy.sync_pull("legacy-cursor")
        self.assertEqual([row["number"] for row in pulled["prs"]], [7])
        self.assertEqual(len(pulled["reviews"]), 1)
        self.assertEqual([row["id"] for row in pulled["todos"]], [3])
        self.assertEqual(
            pulled["deletions"],
            [{"table": "prs", "repo": "o/r", "number": 8}],
        )

    def test_future_version_is_rejected_without_downgrade(self):
        future_path = Path(self.tempdir.name) / "future.sqlite3"
        conn = sqlite3.connect(future_path)
        conn.execute("CREATE TABLE future_marker(value TEXT)")
        conn.execute(f"PRAGMA user_version={SCHEMA_VERSION + 1}")
        conn.close()
        with self.assertRaisesRegex(ValueError, "高于"):
            Database(future_path)
        conn = sqlite3.connect(future_path)
        self.assertEqual(conn.execute("PRAGMA user_version").fetchone()[0], SCHEMA_VERSION + 1)
        self.assertEqual(
            conn.execute(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='prs'"
            ).fetchone()[0],
            0,
        )
        conn.close()

    def test_sync_pull_full_and_incremental(self):
        self.db.execute(
            "INSERT INTO prs(repo,number,title,updated_at) VALUES (?,?,?,?)",
            ("o/r", 1, "old", "2026-01-01T00:00:00Z"),
        )
        self.db.execute(
            "INSERT INTO prs(repo,number,title,updated_at) VALUES (?,?,?,?)",
            ("o/r", 2, "new", "2026-02-01T00:00:00Z"),
        )
        self.db.execute(
            "INSERT INTO reviews(repo,number,head_sha,reviewed_at) VALUES (?,?,?,?)",
            ("o/r", 2, "head", "2026-02-02T00:00:00Z"),
        )
        self.db.execute(
            "INSERT INTO todos(text,updated_at) VALUES (?,?)",
            ("new todo", "2026-02-03T00:00:00Z"),
        )
        full = self.db.sync_pull()
        self.assertEqual(len(full["prs"]), 2)
        self.assertEqual(len(full["reviews"]), 1)
        self.assertEqual(len(full["todos"]), 1)
        self.assertEqual(full["deletions"], [])
        self.assertTrue(full["server_time"].isdigit())
        incremental = self.db.sync_pull(full["server_time"])
        self.assertEqual(incremental["prs"], [])
        self.assertEqual(incremental["reviews"], [])
        self.assertEqual(incremental["todos"], [])
        self.assertEqual(incremental["deletions"], [])

        legacy = self.db.sync_pull("2026-01-15T00:00:00Z")
        self.assertEqual(legacy["prs"], full["prs"])
        self.assertEqual(legacy["reviews"], full["reviews"])
        self.assertEqual(legacy["todos"], full["todos"])
        self.assertEqual(legacy["deletions"], [])
        self.assertEqual(legacy["server_time"], full["server_time"])
        repeated = self.db.sync_pull(legacy["server_time"])
        self.assertEqual(repeated["prs"], [])
        self.assertEqual(repeated["deletions"], [])

    def test_agent_dml_incremental_cursor_ignores_business_timestamps(self):
        empty = self.db.sync_pull()
        self.assertEqual(empty["server_time"], "0")
        timestamp = "2026-01-01T00:00:00Z"
        self.db.execute(
            "INSERT INTO prs(repo,number,title,updated_at) VALUES (?,?,?,?)",
            ("o/r", 1, "before", timestamp),
        )
        self.db.execute(
            "INSERT INTO reviews(repo,number,head_sha,summary,reviewed_at) "
            "VALUES (?,?,?,?,?)",
            ("o/r", 1, "head", "before", timestamp),
        )
        self.db.execute(
            "INSERT INTO todos(text,updated_at) VALUES (?,?)",
            ("before", timestamp),
        )
        full = self.db.sync_pull()
        self.assertGreater(int(full["server_time"]), 0)

        self.db.execute("UPDATE prs SET title='during' WHERE repo='o/r' AND number=1")
        self.db.execute("UPDATE prs SET title='after' WHERE repo='o/r' AND number=1")
        self.db.execute(
            "UPDATE reviews SET summary='after' WHERE repo='o/r' AND number=1"
        )
        self.db.execute("UPDATE todos SET text='after'")
        self.db.execute(
            "UPDATE sync_changes SET changed_at='2026-01-01T00:00:00.000000Z'"
        )
        incremental = self.db.sync_pull(full["server_time"])
        self.assertEqual(
            [(row["title"], row["updated_at"]) for row in incremental["prs"]],
            [("after", timestamp)],
        )
        self.assertEqual(
            [(row["summary"], row["reviewed_at"]) for row in incremental["reviews"]],
            [("after", timestamp)],
        )
        self.assertEqual(
            [(row["text"], row["updated_at"]) for row in incremental["todos"]],
            [("after", timestamp)],
        )
        self.assertEqual(incremental["deletions"], [])
        self.assertGreater(int(incremental["server_time"]), int(full["server_time"]))
        unchanged = self.db.sync_pull(incremental["server_time"])
        self.assertEqual(unchanged["prs"], [])
        self.assertEqual(unchanged["reviews"], [])
        self.assertEqual(unchanged["todos"], [])

    def test_sync_pull_deletion_and_reinsert_latest_event_only(self):
        self.db.execute("INSERT INTO prs(repo,number,title) VALUES ('o/r',1,'before')")
        self.db.execute(
            "INSERT INTO reviews(repo,number,head_sha,summary) "
            "VALUES ('o/r',1,'head','before')"
        )
        self.db.execute("INSERT INTO todos(id,text) VALUES (9,'before')")
        cursor = self.db.sync_pull()["server_time"]

        self.db.execute("UPDATE prs SET title='updated' WHERE repo='o/r' AND number=1")
        self.db.execute("DELETE FROM prs WHERE repo='o/r' AND number=1")
        self.db.execute("UPDATE reviews SET summary='updated'")
        self.db.execute("DELETE FROM reviews WHERE repo='o/r' AND number=1")
        self.db.execute("UPDATE todos SET text='updated' WHERE id=9")
        self.db.execute("DELETE FROM todos WHERE id=9")
        deleted = self.db.sync_pull(cursor)
        self.assertEqual(deleted["prs"], [])
        self.assertEqual(deleted["reviews"], [])
        self.assertEqual(deleted["todos"], [])
        self.assertEqual(
            deleted["deletions"],
            [
                {"table": "prs", "repo": "o/r", "number": 1},
                {"table": "reviews", "repo": "o/r", "number": 1, "head_sha": "head"},
                {"table": "todos", "id": 9},
            ],
        )
        self.assertEqual(
            self.db.query("SELECT repo,number FROM deleted_prs")["rows"],
            [{"repo": "o/r", "number": 1}],
        )

        self.db.execute("INSERT INTO prs(repo,number,title) VALUES ('o/r',1,'after')")
        self.db.execute(
            "INSERT INTO reviews(repo,number,head_sha,summary) "
            "VALUES ('o/r',1,'head','after')"
        )
        self.db.execute("INSERT INTO todos(id,text) VALUES (9,'after')")
        restored = self.db.sync_pull(deleted["server_time"])
        self.assertEqual([row["title"] for row in restored["prs"]], ["after"])
        self.assertEqual([row["summary"] for row in restored["reviews"]], ["after"])
        self.assertEqual([row["text"] for row in restored["todos"]], ["after"])
        self.assertEqual(restored["deletions"], [])
        legacy = self.db.sync_pull("2026-01-01T00:00:00Z")
        self.assertEqual(legacy["prs"], restored["prs"])
        self.assertEqual(legacy["reviews"], restored["reviews"])
        self.assertEqual(legacy["todos"], restored["todos"])
        self.assertEqual(legacy["deletions"], [])

    def test_sync_pull_key_changes_and_future_cursor_resynchronize(self):
        self.db.execute("INSERT INTO prs(repo,number,title) VALUES ('o/r',1,'pr')")
        self.db.execute(
            "INSERT INTO reviews(repo,number,head_sha,summary) "
            "VALUES ('o/r',1,'old-head','review')"
        )
        self.db.execute("INSERT INTO todos(id,text) VALUES (9,'todo')")
        cursor = self.db.sync_pull()["server_time"]

        self.db.execute("UPDATE prs SET repo='n/r',number=2 WHERE repo='o/r' AND number=1")
        self.db.execute(
            "UPDATE reviews SET repo='n/r',number=2,head_sha='new-head' "
            "WHERE repo='o/r' AND number=1 AND head_sha='old-head'"
        )
        self.db.execute("UPDATE todos SET id=10 WHERE id=9")
        changed = self.db.sync_pull(cursor)
        self.assertEqual(
            changed["deletions"],
            [
                {"table": "prs", "repo": "o/r", "number": 1},
                {
                    "table": "reviews",
                    "repo": "o/r",
                    "number": 1,
                    "head_sha": "old-head",
                },
                {"table": "todos", "id": 9},
            ],
        )
        self.assertEqual([(row["repo"], row["number"]) for row in changed["prs"]], [("n/r", 2)])
        self.assertEqual(
            [(row["repo"], row["number"], row["head_sha"]) for row in changed["reviews"]],
            [("n/r", 2, "new-head")],
        )
        self.assertEqual([row["id"] for row in changed["todos"]], [10])

        reset_server = self.db.sync_pull(str(int(changed["server_time"]) + 1000))
        self.assertEqual(reset_server["prs"], changed["prs"])
        self.assertEqual(reset_server["reviews"], changed["reviews"])
        self.assertEqual(reset_server["todos"], changed["todos"])

    def test_sync_push_applies_all_payload_groups(self):
        self.db.execute(
            "INSERT INTO prs(repo,number,title,status,priority,updated_at) VALUES (?,?,?,?,?,?)",
            ("o/r", 1, "unchanged", "pending", 0, "2026-01-01T00:00:00Z"),
        )
        result = self.db.sync_push(
            {
                "prs_updates": [
                    {
                        "repo": "o/r",
                        "number": 1,
                        "status": "approved",
                        "priority": 3,
                        "tags": ["one", "two"],
                        "client_updated_at": "2999-01-02T00:00:00Z",
                    }
                ],
                "todos_new": [{"text": "task", "repo": "o/r", "number": 1}],
                "todos_updates": [],
                "reviews_new": [
                    {
                        "repo": "o/r",
                        "number": 1,
                        "head_sha": "head",
                        "score": 9.5,
                        "dimensions": {"quality": 10},
                        "comments": [{"path": "a.py", "line": 1}],
                    }
                ],
            }
        )
        self.assertEqual(result["conflicts"], [])
        self.assertEqual(len(result["applied"]), 3)
        todo_id = result["applied"][1]["id"]
        updated = self.db.sync_push(
            {"todos_updates": [{"id": todo_id, "done": 1, "priority": 2}]}
        )
        self.assertEqual(updated["applied"], [{"id": todo_id, "fields": ["done", "priority"]}])

        pr = self.db.query("SELECT * FROM prs")["rows"][0]
        self.assertEqual(pr["title"], "unchanged")
        self.assertEqual(pr["status"], "approved")
        self.assertEqual(pr["priority"], 3)
        self.assertEqual(json.loads(pr["tags"]), ["one", "two"])
        todo = self.db.query("SELECT * FROM todos")["rows"][0]
        self.assertEqual((todo["done"], todo["priority"]), (1, 2))
        review = self.db.query("SELECT * FROM reviews")["rows"][0]
        self.assertEqual(json.loads(review["dimensions"]), {"quality": 10})
        self.assertEqual(json.loads(review["comments"]), [{"path": "a.py", "line": 1}])

    def test_sync_push_conflict_server_wins_and_transaction_rolls_back(self):
        self.db.execute(
            "INSERT INTO prs(repo,number,title,status,priority,tags,updated_at) "
            "VALUES (?,?,?,?,?,?,?)",
            (
                "o/r",
                1,
                "server title",
                "pending",
                8,
                '["server"]',
                "2026-02-01T00:00:00Z",
            ),
        )
        conflict = self.db.sync_push(
            {
                "prs_updates": [
                    {
                        "repo": "o/r",
                        "number": 1,
                        "title": "ignored",
                        "status": "approved",
                        "priority": 1,
                        "tags": ["client"],
                        "client_updated_at": "2026-01-01T00:00:00Z",
                    }
                ]
            }
        )
        self.assertEqual(conflict["applied"], [])
        self.assertEqual(
            conflict["conflicts"],
            [
                {
                    "repo": "o/r",
                    "number": 1,
                    "reason": "server_newer",
                    "server_values": {
                        "status": "pending",
                        "tags": ["server"],
                        "priority": 8,
                    },
                }
            ],
        )
        pr = self.db.query("SELECT * FROM prs")["rows"][0]
        self.assertEqual((pr["title"], pr["status"], pr["priority"]), ("server title", "pending", 8))
        self.assertEqual(json.loads(pr["tags"]), ["server"])

        with self.assertRaises(ValueError):
            self.db.sync_push(
                {
                    "prs_updates": [
                        {
                            "repo": "o/r",
                            "number": 1,
                            "priority": 2,
                            "client_updated_at": "2999-03-01T00:00:00Z",
                        }
                    ],
                    "reviews_new": [{"repo": "o/r", "number": 1, "head_sha": ""}],
                }
            )
        self.assertEqual(self.db.query("SELECT priority FROM prs")["rows"], [{"priority": 8}])
        self.assertEqual(self.db.query("SELECT COUNT(*) AS n FROM reviews")["rows"], [{"n": 0}])

    def test_sync_push_pr_conflict_uses_change_time_and_equal_server_wins(self):
        self.db.execute(
            "INSERT INTO prs(repo,number,status,priority,updated_at) "
            "VALUES ('o/r',1,'pending',4,'2999-01-01T00:00:00Z')"
        )
        changed_at = "2026-02-01T00:00:00.123456Z"
        self.db.execute(
            "UPDATE sync_changes SET changed_at=? WHERE table_name='prs'",
            (changed_at,),
        )
        conflict = self.db.sync_push(
            {
                "prs_updates": [
                    {
                        "repo": "o/r",
                        "number": 1,
                        "priority": 9,
                        "client_updated_at": changed_at,
                    }
                ]
            }
        )
        self.assertEqual(conflict["applied"], [])
        self.assertEqual(
            conflict["conflicts"],
            [
                {
                    "repo": "o/r",
                    "number": 1,
                    "reason": "server_newer",
                    "server_values": {"priority": 4},
                }
            ],
        )
        applied = self.db.sync_push(
            {
                "prs_updates": [
                    {
                        "repo": "o/r",
                        "number": 1,
                        "priority": 9,
                        "client_updated_at": "2026-02-01T00:00:00.123457Z",
                    }
                ]
            }
        )
        self.assertEqual(applied["conflicts"], [])
        self.assertEqual(self.db.query("SELECT priority FROM prs")["rows"], [{"priority": 9}])

    def test_sync_push_missing_pr_deleted_conflict_or_recreate_converges(self):
        fields = {
            "repo": "o/r",
            "number": 55,
            "status": "approved",
            "tags": ["client"],
            "priority": 7,
            "on_board": 1,
            "pinned": 1,
            "client_updated_at": "2026-01-01T00:00:00Z",
        }
        created = self.db.sync_push({"prs_updates": [fields]})
        self.assertEqual(created["conflicts"], [])
        self.assertEqual(
            created["applied"],
            [
                {
                    "repo": "o/r",
                    "number": 55,
                    "fields": ["status", "tags", "priority", "on_board", "pinned"],
                }
            ],
        )
        pr = self.db.query("SELECT * FROM prs WHERE repo='o/r' AND number=55")["rows"][0]
        self.assertIsNone(pr["title"])
        self.assertEqual(pr["status"], "approved")
        self.assertRegex(
            pr["updated_at"],
            r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{6}Z$",
        )

        self.db.execute("DELETE FROM prs WHERE repo='o/r' AND number=55")
        deleted_at = self.db.query(
            "SELECT changed_at FROM sync_changes "
            "WHERE table_name='prs' AND key2='55' ORDER BY id DESC LIMIT 1"
        )["rows"][0]["changed_at"]
        deleted_update = dict(fields, client_updated_at=deleted_at)
        conflict = self.db.sync_push({"prs_updates": [deleted_update]})
        self.assertEqual(conflict["applied"], [])
        self.assertEqual(
            conflict["conflicts"],
            [
                {
                    "repo": "o/r",
                    "number": 55,
                    "reason": "deleted",
                    "server_values": {
                        "status": "pending",
                        "tags": [],
                        "priority": 0,
                        "on_board": 0,
                        "pinned": 0,
                    },
                }
            ],
        )
        self.assertEqual(
            self.db.query("SELECT * FROM prs WHERE repo='o/r' AND number=55")["rows"],
            [],
        )

        recreated = self.db.sync_push(
            {"prs_updates": [dict(fields, client_updated_at="2999-01-01T00:00:00Z")]}
        )
        self.assertEqual(recreated["conflicts"], [])
        self.assertEqual(len(recreated["applied"]), 1)
        pr = self.db.query("SELECT * FROM prs WHERE repo='o/r' AND number=55")["rows"][0]
        self.assertEqual(
            (pr["status"], pr["priority"], pr["on_board"], pr["pinned"]),
            ("approved", 7, 1, 1),
        )
        self.assertEqual(json.loads(pr["tags"]), ["client"])


if __name__ == "__main__":
    unittest.main()
