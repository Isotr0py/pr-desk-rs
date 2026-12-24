import asyncio
import json
from pathlib import Path

from astrbot.api.event import AstrMessageEvent, filter
from astrbot.api.star import Context, Star, StarTools

from .database import Database
from .sync_api import SyncAPI


class PrDeskPlugin(Star):
    def __init__(self, context: Context, config: dict):
        super().__init__(context)
        self.config = config
        data_dir = Path(StarTools.get_data_dir("astrbot_plugin_github_pr_review"))
        configured_path = str(config.get("database_path", "") or "").strip()
        database_path = Path(configured_path).expanduser() if configured_path else Path("pr_desk.db")
        if not database_path.is_absolute():
            database_path = data_dir / database_path
        self.database_path = str(database_path)
        self.agent_read_only = bool(config.get("agent_read_only", False))
        self.default_rows = self._config_int("default_rows", 200)
        self.max_rows = self._config_int("max_rows", 1000)
        self.default_rows = min(self.default_rows, self.max_rows)
        self.database = Database(self.database_path)
        self.sync_api = SyncAPI(self.database, str(config.get("sync_token", "") or ""))
        self.sync_api.register(context)

    def _config_int(self, key: str, default: int) -> int:
        try:
            value = int(self.config.get(key, default))
        except (TypeError, ValueError):
            value = default
        return max(1, value)

    def _row_limit(self, limit: int) -> int:
        try:
            requested = int(limit)
        except (TypeError, ValueError) as exc:
            raise ValueError("limit must be a number") from exc
        if requested <= 0:
            requested = self.default_rows
        return min(requested, self.max_rows)

    @staticmethod
    def _json(payload: dict) -> str:
        return json.dumps(payload, ensure_ascii=False)

    @classmethod
    def _success(cls, result: dict) -> str:
        return cls._json({"ok": True, "result": result})

    @classmethod
    def _failure(cls, error: Exception) -> str:
        return cls._json({"ok": False, "error": str(error)})

    @filter.llm_tool(name="pr_desk_db_schema")
    async def pr_desk_db_schema(self, event: AstrMessageEvent, table: str = "") -> str:
        """Inspect the PR Desk SQLite database schema.

        Args:
            table(string): Optional table name; inspect every table when empty.
        """
        try:
            result = await asyncio.to_thread(self.database.schema, table or None)
            return self._success(result)
        except Exception as exc:
            return self._failure(exc)

    @filter.llm_tool(name="pr_desk_db_query")
    async def pr_desk_db_query(
        self,
        event: AstrMessageEvent,
        sql: str,
        parameters: object = None,
        limit: int = 0,
    ) -> str:
        """Run a read-only SQL query against the PR Desk database.

        Args:
            sql(string): One read-only SQL SELECT or PRAGMA query.
            parameters(object): Optional named SQL parameters as a JSON object.
            limit(number): Maximum rows to return; zero uses the configured default.
        """
        try:
            row_limit = self._row_limit(limit)
            result = await asyncio.to_thread(self.database.query, sql, parameters, row_limit)
            return self._success(result)
        except Exception as exc:
            return self._failure(exc)

    @filter.llm_tool(name="pr_desk_db_execute")
    async def pr_desk_db_execute(
        self,
        event: AstrMessageEvent,
        sql: str,
        parameters: object = None,
        limit: int = 0,
    ) -> str:
        """Execute one SQL write, DDL statement, or query with full database privileges.

        Args:
            sql(string): One SQL statement to execute.
            parameters(object): Optional named SQL parameters as a JSON object.
            limit(number): Maximum returned rows; zero uses the configured default.
        """
        try:
            if self.agent_read_only:
                raise PermissionError("Agent database writes are disabled by agent_read_only")
            row_limit = self._row_limit(limit)
            result = await asyncio.to_thread(self.database.execute, sql, parameters, row_limit)
            return self._success(result)
        except Exception as exc:
            return self._failure(exc)

    @filter.llm_tool(name="pr_desk_db_batch")
    async def pr_desk_db_batch(
        self, event: AstrMessageEvent, statements: list[dict]
    ) -> str:
        """Execute SQL statements in one atomic transaction with full database privileges.

        Args:
            statements(array[object]): Statement objects, each containing sql and optional parameters.
        """
        try:
            if self.agent_read_only:
                raise PermissionError("Agent database writes are disabled by agent_read_only")
            result = await asyncio.to_thread(self.database.execute_batch, statements)
            return self._success(result)
        except Exception as exc:
            return self._failure(exc)

    async def terminate(self):
        await asyncio.to_thread(self.database.close)
