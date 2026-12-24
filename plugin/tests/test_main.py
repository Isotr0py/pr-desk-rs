import json
import sys
import tempfile
import types
import unittest
from pathlib import Path
from unittest.mock import Mock


class _Filter:
    def __init__(self):
        self.tools = []

    def llm_tool(self, name=None):
        def decorator(function):
            function.__llm_tool_name__ = name
            function.__llm_tool_docstring__ = function.__doc__
            self.tools.append((name, function))
            return function

        return decorator


class _AstrMessageEvent:
    pass


class _Context:
    pass


class _Star:
    def __init__(self, context):
        self.context = context


class _StarTools:
    data_dir = None

    @classmethod
    def get_data_dir(cls, plugin_name):
        return cls.data_dir


_filter = _Filter()
_astrbot = types.ModuleType("astrbot")
_api = types.ModuleType("astrbot.api")
_event = types.ModuleType("astrbot.api.event")
_star = types.ModuleType("astrbot.api.star")
_event.AstrMessageEvent = _AstrMessageEvent
_event.filter = _filter
_star.Context = _Context
_star.Star = _Star
_star.StarTools = _StarTools
_astrbot.api = _api
_api.event = _event
_api.star = _star
sys.modules["astrbot"] = _astrbot
sys.modules["astrbot.api"] = _api
sys.modules["astrbot.api.event"] = _event
sys.modules["astrbot.api.star"] = _star


class _SyncAPI:
    instances = []

    def __init__(self, database, token):
        self.database = database
        self.token = token
        self.context = None
        self.__class__.instances.append(self)

    def register(self, context):
        self.context = context


_sync_api_module = types.ModuleType("plugin.sync_api")
_sync_api_module.SyncAPI = _SyncAPI
sys.modules["plugin.sync_api"] = _sync_api_module

from plugin.main import PrDeskPlugin


class PrDeskPluginTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.temp_dir = tempfile.TemporaryDirectory()
        self.root = Path(self.temp_dir.name)
        _StarTools.data_dir = self.root / "plugin-data"
        _SyncAPI.instances.clear()
        self.plugins = []

    async def asyncTearDown(self):
        for plugin in self.plugins:
            if not getattr(plugin, "_test_terminated", False):
                await plugin.terminate()
        self.temp_dir.cleanup()

    def make_plugin(self, **overrides):
        config = {
            "database_path": "",
            "agent_read_only": False,
            "default_rows": 200,
            "max_rows": 1000,
            "sync_token": "",
        }
        config.update(overrides)
        plugin = PrDeskPlugin(_Context(), config)
        self.plugins.append(plugin)
        return plugin

    def test_import_and_tool_registration(self):
        expected = {
            "pr_desk_db_schema",
            "pr_desk_db_query",
            "pr_desk_db_execute",
            "pr_desk_db_batch",
        }
        self.assertEqual({name for name, _ in _filter.tools}, expected)
        for name in expected:
            self.assertEqual(getattr(PrDeskPlugin, name).__llm_tool_name__, name)

    def test_batch_tool_declares_object_statements(self):
        docstring = PrDeskPlugin.pr_desk_db_batch.__llm_tool_docstring__
        self.assertIn("statements(array[object]):", docstring)

    def test_database_paths_and_sync_registration(self):
        default_plugin = self.make_plugin(sync_token="secret")
        relative_plugin = self.make_plugin(database_path="nested/custom.db")
        absolute_path = self.root / "absolute" / "custom.db"
        absolute_plugin = self.make_plugin(database_path=str(absolute_path))

        self.assertEqual(
            Path(default_plugin.database_path),
            _StarTools.data_dir / "pr_desk.db",
        )
        self.assertEqual(
            Path(relative_plugin.database_path),
            _StarTools.data_dir / "nested" / "custom.db",
        )
        self.assertEqual(Path(absolute_plugin.database_path), absolute_path)
        for plugin in (default_plugin, relative_plugin, absolute_plugin):
            self.assertTrue(Path(plugin.database_path).parent.exists())
        self.assertIs(_SyncAPI.instances[0].database, default_plugin.database)
        self.assertEqual(_SyncAPI.instances[0].token, "secret")
        self.assertIs(_SyncAPI.instances[0].context, default_plugin.context)

    async def test_all_tools_use_the_real_database(self):
        plugin = self.make_plugin(default_rows=2, max_rows=3)
        created = json.loads(
            await plugin.pr_desk_db_execute(
                None,
                "CREATE TABLE agent_items "
                "(id INTEGER PRIMARY KEY, name TEXT NOT NULL, value REAL NOT NULL)",
            )
        )
        self.assertTrue(created["ok"], created)

        schema = json.loads(await plugin.pr_desk_db_schema(None, "agent_items"))
        self.assertTrue(schema["ok"], schema)
        self.assertIsInstance(schema["result"], dict)

        inserted = json.loads(
            await plugin.pr_desk_db_execute(
                None,
                "INSERT INTO agent_items(id, name, value) VALUES "
                "(:id, :name, :value)",
                {"id": 1, "name": "阿尔法", "value": 1.0},
            )
        )
        self.assertTrue(inserted["ok"], inserted)

        batch = json.loads(
            await plugin.pr_desk_db_batch(
                None,
                [
                    {
                        "sql": "INSERT INTO agent_items(id, name, value) VALUES (?, ?, ?)",
                        "parameters": [2, "beta", 2.0],
                    },
                    {
                        "sql": "INSERT INTO agent_items(id, name, value) VALUES (?, ?, ?)",
                        "parameters": [3, "gamma", 3.0],
                    },
                    {
                        "sql": "UPDATE agent_items SET value = ? WHERE id = ?",
                        "parameters": [2.5, 1],
                    },
                ],
            )
        )
        self.assertTrue(batch["ok"], batch)
        self.assertEqual(batch["result"]["statement_count"], 3)
        self.assertEqual(len(batch["result"]["results"]), 3)

        default_query = json.loads(
            await plugin.pr_desk_db_query(
                None,
                "SELECT id, name, value FROM agent_items "
                "WHERE value >= :minimum ORDER BY id",
                {"minimum": 0},
            )
        )
        self.assertTrue(default_query["ok"], default_query)
        self.assertEqual(len(default_query["result"]["rows"]), 2)

        query = json.loads(
            await plugin.pr_desk_db_query(
                None,
                "SELECT id, name, value FROM agent_items "
                "WHERE value >= :minimum ORDER BY id",
                {"minimum": 0},
                99,
            )
        )
        self.assertTrue(query["ok"], query)
        self.assertEqual(
            [row["name"] for row in query["result"]["rows"]],
            ["阿尔法", "beta", "gamma"],
        )
        self.assertEqual(
            [row["value"] for row in query["result"]["rows"]],
            [2.5, 2.0, 3.0],
        )

    async def test_read_only_blocks_only_agent_writes(self):
        plugin = self.make_plugin(agent_read_only=True)
        plugin.database.execute("CREATE TABLE existing (id INTEGER PRIMARY KEY)")

        execute = json.loads(
            await plugin.pr_desk_db_execute(None, "CREATE TABLE forbidden (id INTEGER)")
        )
        batch = json.loads(
            await plugin.pr_desk_db_batch(
                None, [{"sql": "INSERT INTO existing(id) VALUES (1)"}]
            )
        )
        self.assertFalse(execute["ok"])
        self.assertFalse(batch["ok"])
        self.assertIn("agent_read_only", execute["error"])
        self.assertIn("agent_read_only", batch["error"])

        query = json.loads(
            await plugin.pr_desk_db_query(
                None, "SELECT name FROM sqlite_master WHERE name = 'forbidden'"
            )
        )
        self.assertTrue(query["ok"], query)
        self.assertEqual(query["result"]["rows"], [])

    async def test_sql_errors_return_unicode_json(self):
        plugin = self.make_plugin()
        raw = await plugin.pr_desk_db_query(None, "SELECT * FROM 不存在的表")
        payload = json.loads(raw)
        self.assertFalse(payload["ok"])
        self.assertTrue(payload["error"])
        self.assertIn("不存在的表", raw)
        self.assertNotIn("\\u", raw)

    async def test_terminate_closes_database(self):
        plugin = self.make_plugin()
        close = Mock(wraps=plugin.database.close)
        plugin.database.close = close
        await plugin.terminate()
        plugin._test_terminated = True
        close.assert_called_once_with()


if __name__ == "__main__":
    unittest.main()
