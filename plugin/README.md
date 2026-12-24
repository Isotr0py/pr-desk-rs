# AstrBot PR Desk SQLite 同步插件

这是面向 AstrBot Agent 的 PR Desk SQLite 数据库操作与同步插件。Agent 可以查询、修改数据库结构及数据，PR Desk 客户端也可以通过同步接口交换数据。

本插件**不包含** GitHub 抓取、LLM 评审或 Web 管理 UI；这些功能仍由 PR Desk 或其他组件负责。

> **安全警告：默认开放完整数据库读写和 DDL。** Agent 可以执行 `UPDATE`、`DELETE`、`DROP TABLE` 等语句，甚至删除全部数据，插件不会逐次请求确认。使用前请先备份 SQLite 数据库，只向可信 Agent 和可信会话开放。不需要写入时，请在插件配置中设置 `agent_read_only: true`，将 Agent 工具限制为只读查询。

## 安装

运行环境要求 **AstrBot >=4.30,<5**。

1. 将本仓库 `plugin/` 目录中的全部内容复制到 AstrBot 的 `data/plugins/astrbot_plugin_github_pr_review/`。
2. 在 AstrBot 中重载插件。
3. 按需修改插件配置；数据库父目录会自动创建，数据库会在打开时自动初始化或迁移。

## 配置

| 配置项 | 说明 |
| --- | --- |
| `database_path` | PR Desk SQLite 数据库路径。默认是 `data/plugin_data/astrbot_plugin_github_pr_review/pr_desk.db`。 |
| `agent_read_only` | Agent 只读开关。默认 `false`，允许完整读写和 DDL；设为 `true` 后，Agent 只能执行只读查询。 |
| `default_rows` | 未显式指定行数限制时，查询默认返回的最大行数，默认 `200`。 |
| `max_rows` | 查询允许返回的最大行数，用于限制 Agent 请求的结果大小。 |
| `sync_token` | PR Desk 同步接口的共享令牌，用于请求签名；请设置足够长的随机值并妥善保管。 |

## Agent 工具

插件提供四个工具：

- `pr_desk_db_schema`：查看完整数据库结构，或指定表的结构。
- `pr_desk_db_query`：执行只读 SQL 查询；`PRAGMA` 只允许只读形式，不允许修改数据库配置或数据。
- `pr_desk_db_execute`：对当前配置的数据库执行完整单条 SQL，支持读写、DDL 和 `RETURNING`。
- `pr_desk_db_batch`：在一个原子事务中批量执行多条语句；任一语句失败则整批回滚。每项包含 `sql` 和可选的 `parameters`。

`pr_desk_db_execute` 和 `pr_desk_db_batch` 面向当前配置的数据库开放完整 DML/DDL，但会拒绝 `ATTACH`/`DETACH` 和显式事务控制语句。事务必须使用 `pr_desk_db_batch`，不能通过 `BEGIN`、`COMMIT`、`ROLLBACK` 等语句自行控制。

`pr_desk_db_query` 和 `pr_desk_db_execute` 的 `parameters` 使用 JSON 对象进行命名参数绑定，例如 `{"name": "example"}` 对应 SQL 中的 `:name`。`pr_desk_db_batch` 的每项也支持 JSON 数组，按位置绑定 `?` 参数。不要使用字符串拼接把不可信输入直接放进 SQL。

查询结果受默认行数和最大行数限制，超出部分会被截断；修改统计或分析查询时，应主动使用聚合、筛选和 `LIMIT`，避免把截断结果误认为完整结果。BLOB 值会表示为 `{"__type__": "blob", "base64": "..."}`，写入 BLOB 参数时也使用这一格式。

### 自然语言使用示例

- “先看看 PR Desk 数据库里有哪些表，再列出最近更新的 20 个 PR。”
- “把编号为 123 的 PR 标记为已读，并返回修改后的记录。”
- “在同一个事务里更新这条评审记录并写入一条同步日志；任何一步失败都不要保留部分修改。”
- “新增一个保存本地备注的表，然后查询它的表结构。”

后三个示例会修改数据库；仅进行查询和结构检查时，建议开启 `agent_read_only`。

## PR Desk 同步

同步接口的 URL 前缀为：

```text
/api/v1/plugins/extensions/astrbot_plugin_github_pr_review
```

客户端会自动拼接该前缀并完成 HMAC 签名，无需手动构造签名请求。PR Desk 中的配置对应关系如下：

| PR Desk 配置 | 填写内容 |
| --- | --- |
| `server_url` | AstrBot 服务根地址，例如 `http://127.0.0.1:6185`；不要追加 `/api` 或上述前缀。 |
| `sync_token` | 与本插件的 `sync_token` 相同的共享令牌。 |
| `astrbot_api_key` | 用于访问 AstrBot API 的密钥，与 AstrBot 侧配置一致；若使用受限 scope，必须包含 `plugin`。 |

请勿在日志、截图或公开配置中泄露同步令牌和 API 密钥。

### 增量游标与删除

插件以持久化、单调递增的 change id 管理同步进度。`sync_pull` 响应仍包含 `server_time`、`prs`、`reviews` 和 `todos`，并新增 `deletions` 数组；`server_time` 是 change id 的十进制字符串，不是 Unix 时间戳。

普通 Agent SQL 增删改也会记录到变更队列，进入后续增量同步；删除通过 `deletions` 传播。删除项按类型严格使用以下字段形状，数组中可以混合出现：

```json
[
  {"table": "prs", "repo": "o/r", "number": 1},
  {"table": "reviews", "repo": "o/r", "number": 1, "head_sha": "h"},
  {"table": "todos", "id": 1}
]
```

旧版非数字时间戳游标仍然兼容：首次拉取会退化为幂等全量拉取，可能重放已有数据，随后切换到数字 change id 游标。

> **同步结构也需要备份。** 完整 DDL 同样可以修改或删除插件自身的同步触发器、变更表等结构，导致同步失效；请定期备份数据库。
