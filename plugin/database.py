from __future__ import annotations

import base64
import json
import re
import sqlite3
import threading
from datetime import datetime, timezone
from pathlib import Path
from typing import Any


SCHEMA_VERSION = 12

_CREATE_TABLES = (
    """
    CREATE TABLE IF NOT EXISTS prs (
        repo TEXT NOT NULL, number INTEGER NOT NULL, title TEXT, author TEXT, url TEXT,
        head_sha TEXT, status TEXT NOT NULL DEFAULT 'pending', tags TEXT NOT NULL DEFAULT '[]',
        role TEXT NOT NULL DEFAULT 'reviewer', on_board INTEGER NOT NULL DEFAULT 0,
        priority INTEGER NOT NULL DEFAULT 0, pinned INTEGER NOT NULL DEFAULT 0,
        ci_status TEXT, review_decision TEXT, turn TEXT, updated_at TEXT,
        source TEXT NOT NULL DEFAULT 'github',
        recent_commits TEXT NOT NULL DEFAULT '[]', extras_detail TEXT,
        extras_updated_at TEXT, author_orgs TEXT NOT NULL DEFAULT '[]',
        additions INTEGER, deletions INTEGER, importance_score REAL,
        importance_factors TEXT NOT NULL DEFAULT '[]', importance_version TEXT,
        importance_updated_at TEXT, importance_method TEXT, importance_input_hash TEXT,
        assignees TEXT NOT NULL DEFAULT '[]', ci_head_sha TEXT,
        PRIMARY KEY (repo, number)
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS reviews (
        repo TEXT NOT NULL, number INTEGER NOT NULL, head_sha TEXT NOT NULL, score REAL,
        dimensions TEXT, summary TEXT, flagged_files TEXT, reviewed_at TEXT,
        high_value INTEGER NOT NULL DEFAULT 0, oversized INTEGER NOT NULL DEFAULT 0,
        files_changed INTEGER, additions INTEGER, deletions INTEGER, size_label TEXT,
        pushed INTEGER NOT NULL DEFAULT 0, comments TEXT,
        scoring_version TEXT NOT NULL DEFAULT 'legacy', input_hash TEXT,
        endpoint TEXT NOT NULL DEFAULT '', generation INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (repo, number, head_sha)
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS todos (
        id INTEGER PRIMARY KEY AUTOINCREMENT, text TEXT NOT NULL, repo TEXT, number INTEGER,
        done INTEGER NOT NULL DEFAULT 0, priority INTEGER NOT NULL DEFAULT 0,
        created_at TEXT, done_at TEXT, updated_at TEXT
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS sync_state (
        key TEXT PRIMARY KEY, value TEXT,
        endpoint TEXT NOT NULL DEFAULT '', generation INTEGER NOT NULL DEFAULT 0
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS outbox (
        id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, payload TEXT NOT NULL,
        created_at TEXT, endpoint TEXT NOT NULL DEFAULT '',
        generation INTEGER NOT NULL DEFAULT 0
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS diff_cache (
        repo TEXT NOT NULL, number INTEGER NOT NULL, diff TEXT NOT NULL, fetched_at TEXT,
        head_sha TEXT, PRIMARY KEY (repo, number)
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS deleted_prs (
        repo TEXT NOT NULL, number INTEGER NOT NULL, deleted_at TEXT,
        PRIMARY KEY (repo, number)
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS sync_changes (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        table_name TEXT NOT NULL,
        key1 TEXT,
        key2 TEXT,
        key3 TEXT,
        deleted INTEGER NOT NULL DEFAULT 0,
        changed_at TEXT NOT NULL
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS agent_reviews (
        repo TEXT NOT NULL, number INTEGER NOT NULL,
        session_id TEXT, workspace TEXT,
        requested_base_sha TEXT, requested_head_sha TEXT,
        reviewed_base_sha TEXT, reviewed_head_sha TEXT,
        active_run_id INTEGER, status TEXT, verdict TEXT, summary TEXT, validation TEXT,
        last_ci_status TEXT, acknowledged_at TEXT, error TEXT,
        created_at TEXT, updated_at TEXT,
        PRIMARY KEY (repo, number)
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS agent_review_runs (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        repo TEXT NOT NULL, number INTEGER NOT NULL, kind TEXT NOT NULL, status TEXT NOT NULL,
        base_sha TEXT, head_sha TEXT NOT NULL, parent_head_sha TEXT,
        session_id TEXT, workspace TEXT, scope_complete INTEGER,
        report_json TEXT, error TEXT, created_at TEXT, started_at TEXT, finished_at TEXT
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS agent_findings (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        repo TEXT NOT NULL, number INTEGER NOT NULL, fingerprint TEXT NOT NULL,
        severity TEXT, category TEXT, path TEXT, start_line INTEGER, end_line INTEGER,
        title TEXT, evidence TEXT, suggestion TEXT, status TEXT, human_status TEXT,
        first_head_sha TEXT, last_head_sha TEXT, resolution_note TEXT, updated_at TEXT,
        UNIQUE (repo, number, fingerprint)
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS agent_decisions (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        repo TEXT NOT NULL, number INTEGER NOT NULL, run_id INTEGER,
        kind TEXT, title TEXT, context TEXT, options_json TEXT,
        review_event TEXT, merge_method TEXT, status TEXT, answer TEXT, result TEXT,
        created_at TEXT, resolved_at TEXT
    )
    """,
    """
    CREATE TABLE IF NOT EXISTS kimi_acp_sessions (
        repo TEXT NOT NULL, number INTEGER NOT NULL,
        session_id TEXT NOT NULL, cwd TEXT NOT NULL, workspace_root TEXT NOT NULL,
        base_sha TEXT NOT NULL, head_sha TEXT NOT NULL,
        created_at TEXT NOT NULL, updated_at TEXT NOT NULL,
        PRIMARY KEY (repo, number)
    )
    """,
)

_ADDED_COLUMNS = {
    "prs": {
        "recent_commits": "TEXT NOT NULL DEFAULT '[]'",
        "extras_detail": "TEXT",
        "extras_updated_at": "TEXT",
        "source": "TEXT NOT NULL DEFAULT 'github'",
        "author_orgs": "TEXT NOT NULL DEFAULT '[]'",
        "additions": "INTEGER",
        "deletions": "INTEGER",
        "importance_score": "REAL",
        "importance_factors": "TEXT NOT NULL DEFAULT '[]'",
        "importance_version": "TEXT",
        "importance_updated_at": "TEXT",
        "importance_method": "TEXT",
        "importance_input_hash": "TEXT",
        "assignees": "TEXT NOT NULL DEFAULT '[]'",
        "ci_head_sha": "TEXT",
    },
    "reviews": {
        "pushed": "INTEGER NOT NULL DEFAULT 0",
        "comments": "TEXT",
        "scoring_version": "TEXT NOT NULL DEFAULT 'legacy'",
        "input_hash": "TEXT",
        "endpoint": "TEXT NOT NULL DEFAULT ''",
        "generation": "INTEGER NOT NULL DEFAULT 0",
    },
    "sync_state": {
        "endpoint": "TEXT NOT NULL DEFAULT ''",
        "generation": "INTEGER NOT NULL DEFAULT 0",
    },
    "outbox": {
        "endpoint": "TEXT NOT NULL DEFAULT ''",
        "generation": "INTEGER NOT NULL DEFAULT 0",
    },
    "diff_cache": {"head_sha": "TEXT"},
}

_CREATE_OBJECTS = (
    """
    CREATE INDEX IF NOT EXISTS idx_agent_review_runs_queue
    ON agent_review_runs(status, created_at, id)
    """,
    """
    CREATE INDEX IF NOT EXISTS idx_agent_review_runs_pr
    ON agent_review_runs(repo, number, id)
    """,
    """
    CREATE UNIQUE INDEX IF NOT EXISTS idx_agent_review_runs_active
    ON agent_review_runs(repo, number)
    WHERE status IN ('queued', 'running', 'preparing', 'validating', 'waiting_decision')
    """,
    """
    CREATE INDEX IF NOT EXISTS idx_agent_findings_pr
    ON agent_findings(repo, number, status)
    """,
    """
    CREATE INDEX IF NOT EXISTS idx_agent_decisions_pr
    ON agent_decisions(repo, number, status)
    """,
    """
    CREATE INDEX IF NOT EXISTS outbox_sync_scope
    ON outbox(endpoint, generation, id)
    """,
    """
    CREATE INDEX IF NOT EXISTS idx_sync_changes_entity
    ON sync_changes(table_name, key1, key2, key3, id)
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_prs_insert
    AFTER INSERT ON prs
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'prs', NEW.repo, CAST(NEW.number AS TEXT), NULL, 0,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_prs_update
    AFTER UPDATE ON prs
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'prs', NEW.repo, CAST(NEW.number AS TEXT), NULL, 0,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_prs_delete
    AFTER DELETE ON prs
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'prs', OLD.repo, CAST(OLD.number AS TEXT), NULL, 1,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
        INSERT INTO deleted_prs(repo,number,deleted_at)
        VALUES (
            OLD.repo, OLD.number,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        )
        ON CONFLICT(repo,number) DO UPDATE SET deleted_at=excluded.deleted_at;
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_reviews_insert
    AFTER INSERT ON reviews
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'reviews', NEW.repo, CAST(NEW.number AS TEXT), NEW.head_sha, 0,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_reviews_update
    AFTER UPDATE ON reviews
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'reviews', NEW.repo, CAST(NEW.number AS TEXT), NEW.head_sha, 0,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_reviews_delete
    AFTER DELETE ON reviews
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'reviews', OLD.repo, CAST(OLD.number AS TEXT), OLD.head_sha, 1,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_todos_insert
    AFTER INSERT ON todos
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'todos', CAST(NEW.id AS TEXT), NULL, NULL, 0,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_todos_update
    AFTER UPDATE ON todos
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'todos', CAST(NEW.id AS TEXT), NULL, NULL, 0,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_todos_delete
    AFTER DELETE ON todos
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'todos', CAST(OLD.id AS TEXT), NULL, NULL, 1,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_prs_key_update
    BEFORE UPDATE OF repo,number ON prs
    WHEN NEW.repo IS NOT OLD.repo OR NEW.number IS NOT OLD.number
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'prs', OLD.repo, CAST(OLD.number AS TEXT), NULL, 1,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
        INSERT INTO deleted_prs(repo,number,deleted_at)
        VALUES (
            OLD.repo, OLD.number,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        )
        ON CONFLICT(repo,number) DO UPDATE SET deleted_at=excluded.deleted_at;
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_reviews_key_update
    BEFORE UPDATE OF repo,number,head_sha ON reviews
    WHEN NEW.repo IS NOT OLD.repo OR NEW.number IS NOT OLD.number
       OR NEW.head_sha IS NOT OLD.head_sha
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'reviews', OLD.repo, CAST(OLD.number AS TEXT), OLD.head_sha, 1,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS sync_todos_key_update
    BEFORE UPDATE OF id ON todos
    WHEN NEW.id IS NOT OLD.id
    BEGIN
        INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
        VALUES (
            'todos', CAST(OLD.id AS TEXT), NULL, NULL, 1,
            strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'
        );
    END
    """,
    """
    CREATE TRIGGER IF NOT EXISTS prs_ci_status_head
    AFTER UPDATE OF ci_status ON prs
    WHEN NEW.ci_status IS NOT OLD.ci_status
       AND NEW.ci_head_sha IS OLD.ci_head_sha
       AND NEW.head_sha IS OLD.head_sha
    BEGIN
       UPDATE prs SET ci_head_sha=NEW.head_sha WHERE rowid=NEW.rowid;
    END
    """,
)

_PR_UPDATE_FIELDS = ("status", "tags", "priority", "on_board", "pinned")
_PR_DEFAULTS = {
    "status": "pending",
    "tags": [],
    "priority": 0,
    "on_board": 0,
    "pinned": 0,
}
_QUERY_PRAGMAS = frozenset(
    {
        "application_id",
        "collation_list",
        "compile_options",
        "database_list",
        "foreign_key_check",
        "foreign_key_list",
        "freelist_count",
        "function_list",
        "index_info",
        "index_list",
        "index_xinfo",
        "integrity_check",
        "module_list",
        "page_count",
        "pragma_list",
        "quick_check",
        "schema_version",
        "table_info",
        "table_xinfo",
        "user_version",
    }
)
_QUERY_PRAGMA_ARGUMENTS = frozenset(
    {
        "foreign_key_check",
        "foreign_key_list",
        "index_info",
        "index_list",
        "index_xinfo",
        "integrity_check",
        "quick_check",
        "table_info",
        "table_xinfo",
    }
)
_TODO_UPDATE_FIELDS = ("text", "repo", "number", "done", "priority", "done_at")
_REVIEW_FIELDS = (
    "score",
    "dimensions",
    "summary",
    "flagged_files",
    "reviewed_at",
    "high_value",
    "oversized",
    "files_changed",
    "additions",
    "deletions",
    "size_label",
    "pushed",
    "comments",
    "scoring_version",
    "input_hash",
    "endpoint",
    "generation",
)
_JSON_REVIEW_FIELDS = {"dimensions", "flagged_files", "comments"}


def _utc_now() -> str:
    return datetime.now(timezone.utc).strftime("%Y-%m-%dT%H:%M:%S.%fZ")


def _json_text(value: Any) -> str:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def _blob_value(value: Any) -> Any:
    if isinstance(value, (bytes, bytearray, memoryview)):
        return {
            "__type__": "blob",
            "base64": base64.b64encode(bytes(value)).decode("ascii"),
        }
    return value


def _parameter_value(value: Any) -> Any:
    if isinstance(value, dict) and value.get("__type__") == "blob":
        encoded = value.get("base64")
        if not isinstance(encoded, str):
            raise ValueError("BLOB 参数缺少 base64 字符串")
        return base64.b64decode(encoded, validate=True)
    return value


def _parameters(parameters: Any) -> Any:
    if parameters is None:
        return ()
    if isinstance(parameters, dict):
        return {key: _parameter_value(value) for key, value in parameters.items()}
    if isinstance(parameters, (list, tuple)):
        return type(parameters)(_parameter_value(value) for value in parameters)
    raise TypeError("parameters 必须是位置序列、命名字典或 None")


def _validate_limit(limit: int) -> int:
    if isinstance(limit, bool) or not isinstance(limit, int) or limit < 0:
        raise ValueError("limit 必须是非负整数")
    return limit


def _parse_timestamp(value: str) -> datetime | None:
    try:
        parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError:
        return None
    if parsed.tzinfo is None:
        return parsed.replace(tzinfo=timezone.utc)
    return parsed.astimezone(timezone.utc)


def _older_or_equal(client_updated_at: str, server_updated_at: str) -> bool:
    client = _parse_timestamp(client_updated_at)
    server = _parse_timestamp(server_updated_at)
    if client is not None and server is not None:
        return client <= server
    return client_updated_at <= server_updated_at


class Database:
    """线程安全的 PR Desk SQLite 接口。BLOB 以 {"__type__": "blob", "base64": ...} 编解码。"""

    def __init__(self, path: str | Path):
        database_path = Path(path).expanduser()
        database_path.parent.mkdir(parents=True, exist_ok=True)
        self.path = str(database_path)
        self._lock = threading.RLock()
        self._conn = sqlite3.connect(
            self.path,
            check_same_thread=False,
            isolation_level=None,
        )
        try:
            version = self._conn.execute("PRAGMA user_version").fetchone()[0]
            if version > SCHEMA_VERSION:
                raise ValueError(
                    f"数据库版本 {version} 高于当前支持的版本 {SCHEMA_VERSION}"
                )
            self._conn.execute("PRAGMA foreign_keys=ON")
            self._conn.execute("PRAGMA busy_timeout=3000")
            self._conn.execute("PRAGMA journal_mode=WAL")
            self._migrate()
        except BaseException:
            self._conn.close()
            raise

    def _migrate(self) -> None:
        with self._lock:
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                for statement in _CREATE_TABLES:
                    self._conn.execute(statement)
                for table, columns in _ADDED_COLUMNS.items():
                    existing = {
                        row[1]
                        for row in self._conn.execute(f'PRAGMA table_info("{table}")')
                    }
                    for name, declaration in columns.items():
                        if name not in existing:
                            self._conn.execute(
                                f'ALTER TABLE "{table}" ADD COLUMN "{name}" {declaration}'
                            )
                for statement in _CREATE_OBJECTS:
                    self._conn.execute(statement)
                self._backfill_sync_changes()
                self._conn.execute(f"PRAGMA user_version={SCHEMA_VERSION}")
                self._conn.execute("COMMIT")
            except BaseException:
                self._conn.execute("ROLLBACK")
                raise

    def _backfill_sync_changes(self) -> None:
        now = "strftime('%Y-%m-%dT%H:%M:%f','now') || '000Z'"
        self._conn.execute(
            f"""
            INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
            SELECT 'prs', p.repo, CAST(p.number AS TEXT), NULL, 0,
                   COALESCE(p.updated_at, {now})
            FROM prs p
            WHERE NOT EXISTS (
                SELECT 1 FROM sync_changes c
                WHERE c.table_name='prs' AND c.key1=p.repo
                  AND c.key2=CAST(p.number AS TEXT) AND c.key3 IS NULL
            )
            """
        )
        self._conn.execute(
            f"""
            INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
            SELECT 'reviews', r.repo, CAST(r.number AS TEXT), r.head_sha, 0,
                   COALESCE(r.reviewed_at, {now})
            FROM reviews r
            WHERE NOT EXISTS (
                SELECT 1 FROM sync_changes c
                WHERE c.table_name='reviews' AND c.key1=r.repo
                  AND c.key2=CAST(r.number AS TEXT) AND c.key3=r.head_sha
            )
            """
        )
        self._conn.execute(
            f"""
            INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
            SELECT 'todos', CAST(t.id AS TEXT), NULL, NULL, 0,
                   COALESCE(t.updated_at, {now})
            FROM todos t
            WHERE NOT EXISTS (
                SELECT 1 FROM sync_changes c
                WHERE c.table_name='todos' AND c.key1=CAST(t.id AS TEXT)
                  AND c.key2 IS NULL AND c.key3 IS NULL
            )
            """
        )
        self._conn.execute(
            f"""
            INSERT INTO sync_changes(table_name,key1,key2,key3,deleted,changed_at)
            SELECT 'prs', d.repo, CAST(d.number AS TEXT), NULL, 1,
                   COALESCE(d.deleted_at, {now})
            FROM deleted_prs d
            WHERE NOT EXISTS (
                SELECT 1 FROM prs p
                WHERE p.repo=d.repo AND p.number=d.number
            ) AND NOT EXISTS (
                SELECT 1 FROM sync_changes c
                WHERE c.table_name='prs' AND c.key1=d.repo
                  AND c.key2=CAST(d.number AS TEXT) AND c.key3 IS NULL
                  AND c.deleted=1
            )
            """
        )

    @staticmethod
    def _result(
        cursor: sqlite3.Cursor,
        raw_rows: list[tuple[Any, ...]],
        limit: int,
    ) -> dict[str, Any]:
        columns = [item[0] for item in cursor.description or ()]
        truncated = len(raw_rows) > limit
        rows = [
            {column: _blob_value(row[index]) for index, column in enumerate(columns)}
            for row in raw_rows[:limit]
        ]
        affected = cursor.rowcount if cursor.rowcount >= 0 else 0
        return {
            "columns": columns,
            "rows": rows,
            "row_count": len(rows),
            "truncated": truncated,
            "affected_rows": affected,
            "last_insert_id": cursor.lastrowid,
        }

    def _execute(
        self,
        sql: str,
        parameters: Any,
        limit: int,
    ) -> dict[str, Any]:
        cursor = self._conn.execute(sql, _parameters(parameters))
        try:
            if cursor.description is None:
                return self._result(cursor, [], limit)
            raw_rows = cursor.fetchmany(limit + 1)
            if len(raw_rows) > limit:
                while cursor.fetchmany(1000):
                    pass
            return self._result(cursor, raw_rows, limit)
        finally:
            cursor.close()

    @staticmethod
    def _make_authorizer(sql: str, read_only: bool = False):
        vacuum = re.match(r"^\s*VACUUM\b", sql, re.IGNORECASE) is not None

        def authorize(action, arg1, arg2, database_name, trigger_name):
            if action in (
                sqlite3.SQLITE_TRANSACTION,
                sqlite3.SQLITE_SAVEPOINT,
                sqlite3.SQLITE_ATTACH,
                sqlite3.SQLITE_DETACH,
            ):
                vacuum_internal = vacuum and action in (
                    sqlite3.SQLITE_TRANSACTION,
                    sqlite3.SQLITE_ATTACH,
                    sqlite3.SQLITE_DETACH,
                )
                if not vacuum_internal:
                    return sqlite3.SQLITE_DENY
            if read_only and action == sqlite3.SQLITE_PRAGMA:
                name = (arg1 or "").lower()
                if name not in _QUERY_PRAGMAS:
                    return sqlite3.SQLITE_DENY
                if arg2 is not None and name not in _QUERY_PRAGMA_ARGUMENTS:
                    return sqlite3.SQLITE_DENY
            return sqlite3.SQLITE_OK

        return authorize

    def query(
        self,
        sql: str,
        parameters: Any = None,
        limit: int = 200,
    ) -> dict[str, Any]:
        limit = _validate_limit(limit)
        with self._lock:
            self._conn.execute("PRAGMA query_only=ON")
            self._conn.set_authorizer(self._make_authorizer(sql, read_only=True))
            try:
                cursor = self._conn.execute(sql, _parameters(parameters))
                try:
                    raw_rows = cursor.fetchmany(limit + 1)
                    return self._result(cursor, raw_rows, limit)
                finally:
                    cursor.close()
            finally:
                self._conn.set_authorizer(None)
                self._conn.execute("PRAGMA query_only=OFF")

    def execute(
        self,
        sql: str,
        parameters: Any = None,
        limit: int = 200,
    ) -> dict[str, Any]:
        limit = _validate_limit(limit)
        with self._lock:
            self._conn.set_authorizer(self._make_authorizer(sql))
            try:
                return self._execute(sql, parameters, limit)
            finally:
                self._conn.set_authorizer(None)

    def execute_batch(self, statements: list[dict[str, Any]]) -> dict[str, Any]:
        if not isinstance(statements, list):
            raise TypeError("statements 必须是列表")
        with self._lock:
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                results = []
                for statement in statements:
                    if not isinstance(statement, dict) or not isinstance(
                        statement.get("sql"), str
                    ):
                        raise ValueError("每个批量项都必须包含 sql 字符串")
                    sql = statement["sql"]
                    self._conn.set_authorizer(self._make_authorizer(sql))
                    try:
                        results.append(
                            self._execute(
                                sql,
                                statement.get("parameters"),
                                _validate_limit(statement.get("limit", 200)),
                            )
                        )
                    finally:
                        self._conn.set_authorizer(None)
                self._conn.execute("COMMIT")
            except BaseException:
                self._conn.execute("ROLLBACK")
                raise
            return {"statement_count": len(results), "results": results}

    def _columns(self, table: str) -> list[dict[str, Any]]:
        quoted = table.replace('"', '""')
        return [
            {
                "cid": row[0],
                "name": row[1],
                "type": row[2],
                "notnull": row[3],
                "dflt_value": row[4],
                "pk": row[5],
            }
            for row in self._conn.execute(f'PRAGMA table_info("{quoted}")')
        ]

    def schema(self, table: str | None = None) -> dict[str, Any]:
        with self._lock:
            if table is None:
                objects = self._conn.execute(
                    "SELECT type, name, tbl_name, sql FROM sqlite_master "
                    "WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name"
                ).fetchall()
                tables = [
                    row[0]
                    for row in self._conn.execute(
                        "SELECT name FROM sqlite_master WHERE type='table' "
                        "AND name NOT LIKE 'sqlite_%' ORDER BY name"
                    )
                ]
            else:
                objects = self._conn.execute(
                    "SELECT type, name, tbl_name, sql FROM sqlite_master "
                    "WHERE (tbl_name=? OR name=?) AND name NOT LIKE 'sqlite_%' "
                    "ORDER BY type, name",
                    (table, table),
                ).fetchall()
                tables = [table] if self._columns(table) else []
            result = {
                "user_version": self._conn.execute("PRAGMA user_version").fetchone()[0],
                "objects": [
                    {"type": row[0], "name": row[1], "table": row[2], "sql": row[3]}
                    for row in objects
                ],
                "tables": {name: self._columns(name) for name in tables},
            }
            if table is not None:
                result["table"] = table
                result["columns"] = result["tables"].get(table, [])
            return result

    def _select_rows(self, sql: str, parameters: tuple[Any, ...] = ()) -> list[dict[str, Any]]:
        cursor = self._conn.execute(sql, parameters)
        columns = [item[0] for item in cursor.description or ()]
        return [
            {column: _blob_value(row[index]) for index, column in enumerate(columns)}
            for row in cursor.fetchall()
        ]

    def _latest_sync_events(self, since_id: int) -> list[dict[str, Any]]:
        return self._select_rows(
            """
            SELECT c.id,c.table_name,c.key1,c.key2,c.key3,c.deleted
            FROM sync_changes c
            WHERE c.id>? AND c.id=(
                SELECT MAX(latest.id) FROM sync_changes latest
                WHERE latest.table_name=c.table_name
                  AND latest.key1 IS c.key1
                  AND latest.key2 IS c.key2
                  AND latest.key3 IS c.key3
            )
            ORDER BY c.id
            """,
            (since_id,),
        )

    def _sync_live_rows(
        self, table: str, events: list[dict[str, Any]]
    ) -> list[dict[str, Any]]:
        ids = [event["id"] for event in events if not event["deleted"]]
        if not ids:
            return []
        placeholders = ",".join("?" for _ in ids)
        if table == "prs":
            source = (
                "prs p JOIN sync_changes c ON c.table_name='prs' "
                "AND c.key1=p.repo AND c.key2=CAST(p.number AS TEXT) "
                "AND c.key3 IS NULL"
            )
        elif table == "reviews":
            source = (
                "reviews p JOIN sync_changes c ON c.table_name='reviews' "
                "AND c.key1=p.repo AND c.key2=CAST(p.number AS TEXT) "
                "AND c.key3=p.head_sha"
            )
        else:
            source = (
                "todos p JOIN sync_changes c ON c.table_name='todos' "
                "AND c.key1=CAST(p.id AS TEXT) "
                "AND c.key2 IS NULL AND c.key3 IS NULL"
            )
        return self._select_rows(
            f"SELECT p.* FROM {source} WHERE c.id IN ({placeholders}) ORDER BY c.id",
            tuple(ids),
        )

    @staticmethod
    def _sync_deletion(event: dict[str, Any]) -> dict[str, Any]:
        table = event["table_name"]
        if table == "prs":
            return {
                "table": "prs",
                "repo": event["key1"],
                "number": int(event["key2"]),
            }
        if table == "reviews":
            return {
                "table": "reviews",
                "repo": event["key1"],
                "number": int(event["key2"]),
                "head_sha": event["key3"],
            }
        return {"table": "todos", "id": int(event["key1"])}

    def sync_pull(self, since: str | None = None) -> dict[str, Any]:
        with self._lock:
            self._conn.execute("BEGIN")
            try:
                server_time = str(
                    self._conn.execute(
                        "SELECT COALESCE(MAX(id),0) FROM sync_changes"
                    ).fetchone()[0]
                )
                if since is not None and re.fullmatch(r"[0-9]+", since):
                    requested_id = int(since)
                    since_id = requested_id if requested_id <= int(server_time) else 0
                else:
                    since_id = 0
                events = self._latest_sync_events(since_id)
                grouped = {"prs": [], "reviews": [], "todos": []}
                deletions = []
                for event in events:
                    grouped[event["table_name"]].append(event)
                    if event["deleted"]:
                        deletions.append(self._sync_deletion(event))
                prs = self._sync_live_rows("prs", grouped["prs"])
                reviews = self._sync_live_rows("reviews", grouped["reviews"])
                todos = self._sync_live_rows("todos", grouped["todos"])
                self._conn.execute("COMMIT")
            except BaseException:
                self._conn.execute("ROLLBACK")
                raise
        return {
            "server_time": server_time,
            "prs": prs,
            "reviews": reviews,
            "todos": todos,
            "deletions": deletions,
        }

    @staticmethod
    def _pr_key(update: dict[str, Any]) -> tuple[str, int]:
        repo = update.get("repo")
        number = update.get("number")
        if not isinstance(repo, str) or not repo:
            raise ValueError("PR 更新缺少有效 repo")
        if isinstance(number, bool) or not isinstance(number, int):
            raise ValueError("PR 更新缺少有效 number")
        return repo, number

    @staticmethod
    def _server_value(field: str, value: Any) -> Any:
        if field == "tags" and isinstance(value, str):
            try:
                return json.loads(value)
            except json.JSONDecodeError:
                return value
        return value

    def _push_pr(
        self, update: dict[str, Any]
    ) -> tuple[dict[str, Any] | None, dict[str, Any] | None]:
        repo, number = self._pr_key(update)
        fields = [field for field in _PR_UPDATE_FIELDS if field in update]
        client_updated_at = update.get("client_updated_at")
        if client_updated_at is not None and not isinstance(client_updated_at, str):
            raise ValueError("client_updated_at 必须是字符串")
        change = self._conn.execute(
            """
            SELECT deleted,changed_at FROM sync_changes
            WHERE table_name='prs' AND key1=? AND key2=? AND key3 IS NULL
            ORDER BY id DESC LIMIT 1
            """,
            (repo, str(number)),
        ).fetchone()
        row = self._conn.execute(
            "SELECT * FROM prs WHERE repo=? AND number=?", (repo, number)
        ).fetchone()
        if row is None:
            if (
                change is not None
                and change[0]
                and isinstance(client_updated_at, str)
                and _older_or_equal(client_updated_at, change[1])
            ):
                return None, {
                    "repo": repo,
                    "number": number,
                    "reason": "deleted",
                    "server_values": {
                        field: self._server_value(field, _PR_DEFAULTS[field])
                        for field in fields
                    },
                }
            columns = ["repo", "number"]
            values: list[Any] = [repo, number]
            for field in fields:
                value = update[field]
                if field == "tags" and not isinstance(value, str):
                    value = _json_text(value)
                columns.append(field)
                values.append(value)
            columns.append("updated_at")
            values.append(_utc_now())
            placeholders = ",".join("?" for _ in columns)
            self._conn.execute(
                f"INSERT INTO prs ({','.join(columns)}) VALUES ({placeholders})",
                values,
            )
            return {"repo": repo, "number": number, "fields": fields}, None
        columns = [item[1] for item in self._conn.execute("PRAGMA table_info(prs)")]
        server_row = dict(zip(columns, row))
        server_updated_at = (
            change[1] if change is not None else server_row.get("updated_at")
        )
        if (
            isinstance(client_updated_at, str)
            and isinstance(server_updated_at, str)
            and _older_or_equal(client_updated_at, server_updated_at)
        ):
            return None, {
                "repo": repo,
                "number": number,
                "reason": "server_newer",
                "server_values": {
                    field: self._server_value(field, server_row.get(field))
                    for field in fields
                },
            }
        if fields:
            assignments = []
            values = []
            for field in fields:
                value = update[field]
                if field == "tags" and not isinstance(value, str):
                    value = _json_text(value)
                assignments.append(f"{field}=?")
                values.append(value)
            assignments.append("updated_at=?")
            values.extend((_utc_now(), repo, number))
            self._conn.execute(
                f"UPDATE prs SET {', '.join(assignments)} WHERE repo=? AND number=?",
                values,
            )
        return {"repo": repo, "number": number, "fields": fields}, None

    def _push_todo_update(self, update: dict[str, Any]) -> dict[str, Any]:
        todo_id = update.get("id")
        if isinstance(todo_id, bool) or not isinstance(todo_id, int):
            raise ValueError("待办更新缺少有效 id")
        fields = [field for field in _TODO_UPDATE_FIELDS if field in update]
        if fields:
            assignments = [f"{field}=?" for field in fields]
            values = [update[field] for field in fields]
            assignments.append("updated_at=?")
            values.extend((_utc_now(), todo_id))
            self._conn.execute(
                f"UPDATE todos SET {', '.join(assignments)} WHERE id=?", values
            )
        return {"id": todo_id, "fields": fields}

    def _push_todo_new(self, todo: dict[str, Any]) -> dict[str, Any]:
        now = _utc_now()
        columns = ["text", "repo", "number", "done", "priority", "created_at", "done_at", "updated_at"]
        values = [
            todo.get("text", ""),
            todo.get("repo"),
            todo.get("number"),
            todo.get("done", 0),
            todo.get("priority", 0),
            todo.get("created_at", now),
            todo.get("done_at"),
            todo.get("updated_at", now),
        ]
        if todo.get("id") is not None:
            columns.insert(0, "id")
            values.insert(0, todo["id"])
        placeholders = ",".join("?" for _ in columns)
        cursor = self._conn.execute(
            f"INSERT INTO todos ({','.join(columns)}) VALUES ({placeholders})", values
        )
        return {"id": cursor.lastrowid}

    def _push_review_new(self, review: dict[str, Any]) -> dict[str, Any]:
        repo, number = self._pr_key(review)
        head_sha = review.get("head_sha")
        if not isinstance(head_sha, str) or not head_sha:
            raise ValueError("评审缺少有效 head_sha")
        columns = ["repo", "number", "head_sha"]
        values: list[Any] = [repo, number, head_sha]
        for field in _REVIEW_FIELDS:
            if field not in review:
                continue
            value = review[field]
            if field in _JSON_REVIEW_FIELDS and not isinstance(value, (str, type(None))):
                value = _json_text(value)
            columns.append(field)
            values.append(value)
        placeholders = ",".join("?" for _ in columns)
        updates = ",".join(f"{field}=excluded.{field}" for field in columns[3:])
        sql = (
            f"INSERT INTO reviews ({','.join(columns)}) VALUES ({placeholders})"
        )
        if updates:
            sql += (
                " ON CONFLICT(repo,number,head_sha) DO UPDATE SET " + updates
            )
        else:
            sql += " ON CONFLICT(repo,number,head_sha) DO NOTHING"
        self._conn.execute(sql, values)
        return {"repo": repo, "number": number, "head_sha": head_sha}

    def sync_push(self, payload: dict[str, Any]) -> dict[str, Any]:
        if not isinstance(payload, dict):
            raise TypeError("payload 必须是字典")
        groups = {}
        for name in ("prs_updates", "todos_updates", "todos_new", "reviews_new"):
            value = payload.get(name, [])
            if not isinstance(value, list):
                raise TypeError(f"{name} 必须是列表")
            if not all(isinstance(item, dict) for item in value):
                raise TypeError(f"{name} 的每一项都必须是字典")
            groups[name] = value
        applied: list[dict[str, Any]] = []
        conflicts: list[dict[str, Any]] = []
        with self._lock:
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                for update in groups["prs_updates"]:
                    done, conflict = self._push_pr(update)
                    if done is not None:
                        applied.append(done)
                    if conflict is not None:
                        conflicts.append(conflict)
                for update in groups["todos_updates"]:
                    applied.append(self._push_todo_update(update))
                for todo in groups["todos_new"]:
                    applied.append(self._push_todo_new(todo))
                for review in groups["reviews_new"]:
                    applied.append(self._push_review_new(review))
                self._conn.execute("COMMIT")
            except BaseException:
                self._conn.execute("ROLLBACK")
                raise
        return {"applied": applied, "conflicts": conflicts}

    def close(self) -> None:
        with self._lock:
            self._conn.close()
