//! 中英文案表；key 缺省回退中文。占位符用 {0} {1}...（调用方 replace）。
//! lang 只认 "en"，其它（含 "zh"）一律走中文表。

/// 中文表（现状文案，key 的最终来源）。
const ZH: &[(&str, &str)] = &[
    // ── egui 骨架 UI（顶栏/状态栏/详情面板）──
    ("tb_refresh", "刷新"),
    ("tb_import_url", "+ URL"),
    ("import_url_tooltip", "从 GitHub PR URL 导入（Ctrl+V）"),
    ("import_url_tooltip_mac", "从 GitHub PR URL 导入（Cmd+V）"),
    ("import_url_title", "从 URL 导入 PR"),
    ("import_url_hint", "粘贴 GitHub Pull Request 地址："),
    (
        "import_url_placeholder",
        "https://github.com/owner/repo/pull/123",
    ),
    ("import_url_submit", "导入"),
    (
        "import_invalid_url",
        "无效的 GitHub PR URL（应形如 https://github.com/owner/repo/pull/123）",
    ),
    ("import_clipboard_empty", "剪贴板中没有文本"),
    ("import_clipboard_failed", "读取剪贴板失败：{0}"),
    ("tb_search_hint", "搜索（标题 / #编号 / 作者 / 仓库）"),
    ("theme_name_light", "浅色"),
    ("theme_name_dark", "深色"),
    ("theme_name_glass_light", "Glass 浅色"),
    ("theme_name_glass_dark", "Glass 深色"),
    ("theme_menu_tooltip", "选择界面主题"),
    ("settings_theme", "界面主题"),
    ("tip_sort", "点击排序"),
    ("sb_pr_count", "共 {0} 个 PR"),
    ("detail_no_review", "暂无评审结果"),
    ("detail_no_diff", "暂无 diff（点刷新拉取）"),
    ("diff_truncated", "… 仅显示前 {0} 行，共 {1} 行"),
    ("search_placeholder", "搜索 PR…"),
    ("refresh_tooltip", "刷新 GitHub"),
    ("sync_tooltip", "同步服务器"),
    ("tb_sync_assigned", "同步 Assigned"),
    (
        "sync_assigned_tooltip",
        "搜索并导入所有 open 且指派给我的 PR",
    ),
    ("assigned_syncing", "正在同步指派给我的 PR…"),
    (
        "assigned_sync_done",
        "Assigned 同步完成：找到 {0} 个，新增 {1}，已存在 {2}，跳过已删除 {3}，失败 {4}",
    ),
    ("assigned_sync_failed", "Assigned 同步失败：{0}"),
    (
        "assigned_sync_token_required",
        "同步 Assigned 需要 GitHub token，请先在设置中配置",
    ),
    (
        "assigned_sync_discarded",
        "数据源已切换，已丢弃本次 Assigned 同步结果",
    ),
    ("settings_tooltip", "设置"),
    ("tab_list", "列表"),
    ("tab_inbox", "Inbox"),
    (
        "statusbar_hints",
        "↑/↓ 移动 · PgUp/PgDn 翻页 · Enter 详情 · o 浏览器打开 · p 置顶 · 1/2/3 优先级 · Ctrl+V URL 导入 · Ctrl/Shift+点击多选 · / 搜索 · Esc 返回",
    ),
    (
        "statusbar_hints_mac",
        "↑/↓ 移动 · PgUp/PgDn 翻页 · Enter 详情 · o 浏览器打开 · p 置顶 · 1/2/3 优先级 · Cmd+V URL 导入 · Ctrl/Shift+点击多选 · / 搜索 · Esc 返回",
    ),
    (
        "statusbar_hints_inbox",
        "↑/↓ 移动 · PgUp/PgDn 翻页 · Enter 预览 / 浏览器打开 · Ctrl+V URL 导入 · Esc 返回",
    ),
    (
        "statusbar_hints_inbox_mac",
        "↑/↓ 移动 · PgUp/PgDn 翻页 · Enter 预览 / 浏览器打开 · Cmd+V URL 导入 · Esc 返回",
    ),
    ("welcome_title", "欢迎使用 PR Desk"),
    (
        "welcome_hint",
        "还没有配置仓库。\n本地模式：只需 GitHub token 和要关注的仓库。\n同步模式：另需服务器地址与 sync_token。",
    ),
    ("welcome_open_settings", "打开设置"),
    ("welcome_later", "稍后再说"),
    ("settings_title", "设置"),
    ("settings_tab_llm", "LLM 预评审"),
    ("settings_tab_source", "数据源"),
    ("settings_tab_general", "通用"),
    ("settings_tab_web", "Web UI"),
    (
        "web_hint",
        "默认停止；启动后与桌面共用数据、后台任务和 Kimi 上下文",
    ),
    ("web_running", "运行中"),
    ("web_stopped", "已停止"),
    ("web_bind", "监听 IP（仅回环或 Tailscale）"),
    ("web_port", "端口"),
    ("web_token", "访问令牌"),
    ("web_token_placeholder", "留空，启动时安全生成"),
    ("web_copy", "复制"),
    (
        "web_token_hint",
        "至少 32 字节；明文保存在 config.toml，请复制并妥善保管",
    ),
    ("web_enable_kimi", "启用 Web Kimi"),
    (
        "web_kimi_warning",
        "浏览器终端拥有本机命令执行权限（--yolo），仅在 Tailscale 内按需开启",
    ),
    ("web_start", "启动"),
    ("web_stop", "停止"),
    ("web_invalid_bind", "监听 IP 必须是回环或 Tailscale 地址"),
    ("web_invalid_port", "端口必须在 1 到 65535 之间"),
    ("web_token_short", "访问令牌至少需要 32 字节"),
    ("web_error", "Web UI 启动失败：{0}"),
    ("web_stop_failed", "Web UI 停止失败：{0}"),
    ("settings_review_prompt", "自定义评审 Prompt（可选）"),
    (
        "settings_review_prompt_hint",
        "存到 exe 旁 review_prompt.md。可用变量：{{repo}} {{number}} {{title}} {{author}} {{url}} {{size_info}} {{diff}} {{note}}；输出 JSON 的格式约定会自动附加",
    ),
    ("inbox_filter_all", "全部仓库"),
    ("settings_server_url", "服务器地址"),
    (
        "settings_server_placeholder",
        "http://127.0.0.1:6185（AstrBot 地址）",
    ),
    ("settings_sync_token", "sync_token（插件配置里的同步令牌）"),
    ("settings_sync_token_placeholder", "留空 = 同步关闭"),
    (
        "settings_astrbot_key",
        "AstrBot API Key（面板「API 密钥」页创建，新版 AstrBot 必需）",
    ),
    ("settings_astrbot_key_placeholder", "旧版 AstrBot 可留空"),
    (
        "settings_gh_token_env",
        "GitHub token（已检测到 GITHUB_TOKEN 环境变量，环境变量优先）",
    ),
    (
        "settings_gh_token_placeholder_env",
        "环境变量生效中，此处可留空",
    ),
    (
        "settings_gh_token_placeholder",
        "公开仓库可留空（限速更低）",
    ),
    ("settings_proxy", "代理（可选）"),
    (
        "settings_proxy_hint",
        "支持 http:// 或 socks5://，如 http://127.0.0.1:7890。仅作用于 GitHub / LLM 请求，同步服务器始终直连",
    ),
    ("settings_repos", "仓库列表（每行一个 owner/repo）"),
    ("settings_poll_interval", "轮询间隔（分钟）"),
    ("settings_model_name", "模型名"),
    ("settings_llm_base", "API 地址"),
    ("settings_llm_key", "API 密钥"),
    ("settings_fetch_models", "获取"),
    ("settings_model_list_pre", "选择模型（"),
    ("settings_model_list_post", " 个）"),
    ("settings_ocr_path", "OCR 路径（open-code-review CLI 路径）"),
    ("settings_review_concurrency", "评审并发数（1-16）"),
    (
        "settings_concurrency_hint",
        "每个 PR 评审会发起多次 LLM 调用，配额紧张时调低",
    ),
    ("settings_auto_review_on_insert", "PR 入库时自动预评审"),
    (
        "settings_auto_review_on_insert_hint",
        "开启后，新入库 PR 将自动执行预评审，并消耗 LLM/OCR 配额",
    ),
    (
        "settings_agent_review_concurrency",
        "Kimi 深审并发数（1-4）",
    ),
    (
        "settings_agent_concurrency_hint",
        "独立于普通预评审，避免同时启动过多 CLI",
    ),
    (
        "settings_auto_agent_rereview",
        "新 head / CI 变化时自动 Kimi 复审",
    ),
    (
        "settings_auto_agent_rereview_hint",
        "仅跟踪已建立深审的 PR；安静轮询不调用模型，触发时消耗 Kimi 额度",
    ),
    ("settings_kimi_cli_path", "Kimi CLI 路径（内嵌会话使用）"),
    (
        "settings_kimi_cli_hint",
        "需要已安装并登录 Kimi CLI；会话在完整 PR Git 工作树中运行，支持插件、斜杠命令和会话恢复",
    ),
    ("settings_kimi_workspace_root", "Kimi 工作区根目录"),
    (
        "settings_kimi_workspace_default",
        "留空使用 data/kimi-workspaces",
    ),
    (
        "settings_kimi_workspace_hint",
        "会话按 PR 和提交保存在此目录；修改后重启 CLI 生效",
    ),
    ("settings_browse", "浏览…"),
    ("settings_language", "语言 / Language"),
    ("lang_name_zh", "中文"),
    ("lang_name_en", "English"),
    ("cancel", "取消"),
    ("save", "保存"),
    ("source_local", "本地"),
    ("source_local_hint", "本地模式不使用服务器"),
    ("source_switcher_tooltip", "切换数据源"),
    ("settings_profile_label", "数据源档案"),
    ("profile_add_hint", "新档案名"),
    ("profile_add_tooltip", "添加档案"),
    ("profile_delete_tooltip", "删除档案"),
    ("profile_delete_confirm", "再点一次确认删除"),
    ("settings_profile_global", "全局设置（对所有档案生效）"),
    ("empty_no_pr", "没有 PR"),
    ("ctx_priority", "优先级"),
    ("ctx_priority_high", "P0 · 最紧急"),
    ("ctx_priority_medium", "P1"),
    ("ctx_priority_low", "P2"),
    ("ctx_priority_clear", "优先级：清除"),
    ("ctx_unpin", "取消置顶"),
    ("ctx_remove_board", "移出看板"),
    ("ctx_skip", "跳过"),
    ("ctx_restore", "恢复"),
    ("ctx_copy_links", "复制链接"),
    ("ctx_copy_to_profile", "复制到档案…"),
    ("copy_picker_title", "复制到档案"),
    (
        "copy_picker_hint",
        "选择目标档案（含评审记录；已存在的 PR 整行跳过）：",
    ),
    ("copy_picker_empty", "（没有其它档案——先在设置页新建）"),
    ("ctx_delete_prs", "删除…"),
    ("tip_delete_local_only", "仅本地（local）档案可删除"),
    ("delete_confirm_title", "确认删除"),
    (
        "delete_confirm_body",
        "将从本地档案删除以下 {0} 个 PR（含评审记录与 diff 缓存），此操作不可恢复：",
    ),
    ("delete_confirm_more", "…等 {0} 个"),
    ("delete_done", "已删除 {0} 个 PR"),
    ("delete_failed", "删除失败: {0}"),
    ("ctx_clear_tombstones", "清空删除记录（{0}）"),
    (
        "tombstones_cleared",
        "已清空 {0} 条删除记录，被删除的 PR 可在刷新后回库",
    ),
    (
        "add_blocked_tombstone",
        "{0} #{1} 已被删除（防复活标记）；如需加入请先在列表右键菜单清空删除记录",
    ),
    ("copy_done", "已复制 {0} 项到档案「{1}」（含 {2} 条评审）"),
    (
        "copy_done_skipped",
        "已复制 {0} 项到档案「{1}」（含 {2} 条评审；{3} 项已存在跳过）",
    ),
    ("copy_failed", "复制到档案失败: {0}"),
    ("ctx_clear_selection", "清除选择"),
    ("selbar_count_pre", "已选 "),
    ("selbar_count_post", " 项"),
    ("inbox_title", "通知"),
    ("inbox_mark_read", "标为已读"),
    ("inbox_mark_all_read", "全部已读"),
    ("inbox_mark_all_read_confirm", "确认全部已读？"),
    ("inbox_unread_only", "只看未读"),
    ("inbox_needs_token_title", "需要 GitHub token"),
    (
        "inbox_needs_token_hint",
        "通知接口需要鉴权。打开设置填入 GitHub token，或配置 GITHUB_TOKEN 环境变量。",
    ),
    ("inbox_empty_title", "没有通知"),
    ("inbox_empty_hint", "GitHub 通知箱为空。"),
    ("inbox_added", "已加入"),
    ("inbox_add_review", "+ 预评审"),
    ("inbox_not_selected", "未选择"),
    ("inbox_open_browser", "在浏览器打开"),
    ("inbox_convo_empty_hint", "评论活动将显示在这里"),
    ("inbox_loading", "加载中…"),
    ("inbox_load_more", "加载更多"),
    ("inbox_state_open", "开放"),
    ("inbox_state_closed", "已关闭"),
    ("inbox_state_merged", "已合并"),
    ("settings_font_size", "字号"),
    ("font_size_small", "小"),
    ("font_size_normal", "标准"),
    ("font_size_large", "大"),
    ("review_copy_tip", "复制评审报告（Markdown）"),
    ("high_score_tooltip", "只看代码质量高分（≥{0}）"),
    ("tip_pin", "置顶"),
    ("tip_reject", "不采纳"),
    ("col_title", "标题"),
    ("col_author", "作者"),
    ("col_assignees", "指派人"),
    ("col_turn", "轮次"),
    ("col_review", "评审"),
    ("col_size", "体量"),
    ("col_age", "创建"),
    ("col_updated", "更新"),
    ("col_importance", "重要"),
    ("col_quality", "质量"),
    ("turn_me", "我"),
    ("turn_them", "对方"),
    ("diff_empty_title", "暂无 Diff 内容"),
    ("diff_empty_hint", "选择包含变更的文件或提交后在此查看"),
    ("state_merged", "已合并"),
    ("state_closed", "已关闭"),
    ("state_open", "Open"),
    ("ci_success", "CI 通过"),
    ("ci_failure", "CI 失败"),
    ("ci_pending", "CI 进行中"),
    ("severity_critical", "严重"),
    ("severity_high", "高"),
    ("severity_medium", "中"),
    ("severity_low", "低"),
    ("severity_other", "其他"),
    ("tab_review", "评审"),
    ("tab_importance", "重要性"),
    ("tab_quality", "质量"),
    ("tab_conversation", "会话"),
    ("tab_checks", "Checks"),
    ("tab_files", "Files"),
    ("tab_diff", "Diff"),
    ("tab_kimi_session", "Kimi 会话"),
    ("tab_needs_you", "待你处理"),
    ("agent_review_title", "Kimi 深入评审"),
    ("agent_review_stale", "已有新提交"),
    ("agent_start", "Kimi 深审"),
    ("agent_cancel", "取消深审"),
    ("agent_rereview", "增量复审"),
    ("agent_retry", "重试"),
    ("agent_acknowledge", "确认已读"),
    ("agent_reviewed_head", "已审查 head：{0}"),
    ("agent_verdict", "结论：{0}"),
    ("agent_validation", "验证证据"),
    ("agent_decision", "需要你的决定"),
    ("agent_decision_free_text", "输入自定义答复…"),
    ("agent_decision_send", "发送"),
    (
        "agent_confirm_external",
        "这是外部写操作。请再次确认；不会根据选项名称或自由文本推断批准。",
    ),
    ("agent_confirm_execute", "确认执行"),
    ("agent_findings", "Findings"),
    ("finding_accept", "接受"),
    ("finding_dismiss", "忽略"),
    ("finding_reopen", "重开"),
    ("needs_you_title", "待你处理"),
    ("needs_you_empty", "没有待处理事项"),
    ("needs_you_open", "打开 PR"),
    ("kimi_cli_starting", "正在启动 Kimi CLI…"),
    ("kimi_cli_exited", "CLI 已退出；重新打开 PR 详情可重新启动"),
    ("err_ocr_cancelled", "OCR 已取消"),
    ("err_ocr_no_stderr", "无法读取 OCR 进度输出"),
    ("err_ocr_wait", "等待 OCR 子进程退出失败"),
    ("err_ocr_read_progress", "读取 OCR 进度失败"),
    ("detail_no_pr_selected", "未选择 PR"),
    ("detail_pin", "置顶"),
    ("detail_pinned", "已置顶"),
    ("detail_board", "看板"),
    ("detail_add_board", "加入看板"),
    ("btn_review_start", "开始预评审"),
    ("review_retry", "重试评审"),
    ("review_failed_hint", "上次评审失败，点击按钮重试"),
    ("review_score_label", "代码质量"),
    ("review_score_unscored", "未评分"),
    ("review_legacy_score", "旧版评分"),
    ("review_stale_head", "旧 head 评审"),
    ("review_size_prefix", "体量："),
    ("review_time_prefix", "评审时间 "),
    ("review_dimensions", "质量分项（{0}）"),
    ("review_dimension_weight", "{0} {1}%"),
    ("importance_title", "重要性"),
    ("importance_running", "正在校准 PR 重要性…"),
    ("importance_subtitle", "仓库影响与评审顺序，独立于代码质量"),
    ("importance_pending", "重要性待计算（刷新 GitHub 后生成）"),
    ("importance_factor_count", "{0} 个因子"),
    ("importance_method_rules", "规则评分"),
    ("importance_method_llm", "智能校准"),
    ("importance_method_failed", "智能校准暂不可用，已回退规则"),
    ("importance_score_capped", "原始 {0} · 已封顶"),
    ("importance_score_clamped", "原始 {0} · 已截断至 0"),
    ("importance_group_how_bad", "缺陷严重度"),
    ("importance_group_who_it_hits", "影响范围"),
    ("importance_group_release", "发布紧迫度"),
    ("importance_group_evidence", "问题证据"),
    ("importance_group_community", "社区关注"),
    ("importance_group_pr_signals", "PR 信号"),
    ("importance_group_penalty", "惩罚"),
    ("importance_factor_unknown", "其他"),
    ("review_summary_title", "评审总结"),
    ("review_flagged_title", "风险文件"),
    ("review_comments_title", "行级评论"),
    ("review_empty_title", "暂无评审报告"),
    (
        "review_empty_hint",
        "点击上方「开始预评审」，LLM 将对该 PR 生成结构化评审报告",
    ),
    ("convo_empty_title", "暂无会话记录"),
    ("convo_empty_hint", "提交、评审与评论活动将显示在这里"),
    ("check_success", "通过"),
    ("check_failure", "失败"),
    ("check_pending", "进行中"),
    ("checks_empty_title", "暂无 Checks"),
    ("checks_empty_hint", "这个 PR 还没有关联的 CI 检查记录"),
    ("files_empty_title", "暂无文件变更"),
    ("files_empty_hint", "Diff 文件列表将显示在这里"),
    ("inbox_col_repo", "仓库"),
    ("inbox_col_title", "标题"),
    ("inbox_col_state", "状态"),
    ("inbox_col_type", "类型"),
    ("inbox_col_reason", "原因"),
    ("inbox_col_time", "时间"),
    ("score_oversized", "超大"),
    ("tray_show", "显示"),
    ("tray_quit", "退出"),
    // ── 列表分组标题（lib.rs build_sections；数量徽章由 UI 层画，标题不再拼计数）──
    ("section_pinned", "Pinned"),
    ("section_board", "看板"),
    ("section_pending", "待评审"),
    ("section_reviewed", "已评审"),
    ("section_rejected", "不采纳"),
    ("section_closed", "已合入 / 已关闭"),
    // ── 行内次级活动行（model.rs activity_text）──
    ("reviews_count", "{0} 条评审"),
    // ── 同步状态（sync.rs last_sync_text）──
    ("sync_last", "已同步 {0} 前"),
    // ── 状态栏（main.rs update_status_bar / config_status）──
    ("cfg_unconfigured", "未配置（点右上角设置）"),
    ("cfg_repos", "GitHub 已配置 {0} 个仓库"),
    ("cfg_sync_off", "sync 未启用"),
    ("cfg_sync_on", "sync 已配置"),
    ("sb_local_mode", "本地模式 · 未配置同步服务器"),
    ("sb_wait_sync", "等待首次同步…"),
    ("sb_api_quota", "API 配额 {0}"),
    // ── 通用操作反馈 ──
    ("open_browser_failed", "打开浏览器失败: {0}"),
    ("cfg_save_failed", "配置保存失败: {0}"),
    ("proxy_invalid", "代理地址无效：{0}"),
    ("cfg_saved", "配置已保存并生效"),
    ("cfg_reloaded", "配置已重载"),
    ("field_updated", "已更新 {0}（待同步）"),
    // field_updated 的字段名映射（内部字段名不直接抛给用户）
    ("field_pinned", "置顶"),
    ("field_on_board", "看板"),
    ("field_priority", "优先级"),
    ("field_status", "状态"),
    // ── 批量操作（多选）──
    ("fields_updated", "已更新 {0} 项（待同步）"),
    ("review_queued", "已排队 {0} 个评审"),
    ("links_copied", "已复制 {0} 个链接"),
    (
        "batch_open_capped",
        "一次最多打开 {0} 个，其余 {1} 个已忽略",
    ),
    // ── Inbox 通知类型 / 原因（GitHub 原始枚举值 → 界面文案；未知值回退原串）──
    ("kind_pull_request", "拉取请求"),
    ("kind_issue", "议题"),
    ("kind_release", "发布"),
    ("kind_discussion", "讨论"),
    ("kind_check_suite", "检查套件"),
    ("kind_commit", "提交"),
    ("reason_review_requested", "审查请求"),
    ("reason_assign", "被指派"),
    ("reason_mention", "提及了你"),
    ("reason_comment", "新评论"),
    ("reason_ci_activity", "CI 动态"),
    ("reason_author", "作者更新"),
    ("reason_subscribed", "订阅更新"),
    ("reason_team_mention", "团队提及"),
    ("reason_security_alert", "安全警报"),
    ("reason_state_change", "状态变更"),
    ("reason_invitation", "仓库邀请"),
    ("reason_manual", "手动订阅"),
    // ── 详情面板评审文本 ──
    ("body_score", "综合评分：{0}/10"),
    ("body_score_failed", "评审解析失败（分数为空）"),
    ("body_dimensions", "分项：{0}"),
    ("body_size", "体量：{0}"),
    ("body_flagged", "风险文件："),
    ("flagged_item_fmt", "\n- {0}：{1}"),
    ("dim_readability", "可读性"),
    ("dim_correctness_risk", "正确性风险"),
    ("dim_test_coverage", "测试覆盖"),
    ("dim_security", "安全"),
    ("size_files", "{0} 个文件"),
    ("size_wrap_fmt", "（{0}）"),
    ("size_full_fmt", "{0}（{1}）"),
    ("list_sep", "，"),
    // ── 评审流程（main.rs run_review_task / apply_msg）──
    ("review_start", "开始评审 {0} #{1}…"),
    ("review_running", "评审进行中…"),
    ("review_done", "评审完成：{0} #{1}"),
    ("review_failed", "评审失败：{0} #{1}：{2}"),
    ("review_save_failed", "评审结果入库失败"),
    ("review_already_running", "该 PR 正在评审中"),
    ("review_slots_full", "已有 {0} 个评审进行中，稍后再试"),
    ("llm_not_configured", "请先在设置里配置 LLM API Key 和模型"),
    ("ocr_done_status", "OCR 完成：{0} 条评论（{1} 个文件）"),
    ("ocr_detail_failed", "OCR 明细获取失败：{0}"),
    ("review_copied", "评审报告已复制到剪贴板"),
    ("review_copy_failed", "复制失败：{0}"),
    // ── 后台 worker 状态消息 ──
    ("inbox_fetch_failed", "通知拉取失败: {0}"),
    ("gh_client_init_failed", "GitHub 客户端初始化失败: {0}"),
    ("gh_client_rebuild_failed", "GitHub 客户端重建失败: {0}"),
    ("repo_fetch_failed", "拉取 {0} 失败: {1}"),
    ("list_load_failed", "列表加载失败: {0}"),
    ("gh_refresh_done", "GitHub 刷新完成：{0} 个 open PR"),
    (
        "sync_done",
        "已同步服务器列表：拉取 {0} PR/{1} 评审/{2} 待办；推送 {3} 条（冲突 {4}）",
    ),
    ("sync_failed", "同步失败: {0}"),
    ("diff_fetch_failed", "diff 拉取失败: {0}"),
    ("mark_read_failed", "标记已读失败: {0}"),
    ("convo_fetch_failed", "会话拉取失败: {0}"),
    ("files_fetch_failed", "文件列表拉取失败: {0}"),
    ("all_marked_read", "通知已全部标记已读"),
    ("mark_all_read_failed", "全部已读失败: {0}"),
    ("already_in_list", "{0} #{1} 已在列表中"),
    ("added_review", "已加入预评审：{0} #{1}"),
    ("add_review_failed", "加入预评审失败：{0} #{1}"),
    ("models_fetching", "正在拉取模型列表…"),
    ("models_fetched", "拉取到 {0} 个模型"),
    ("models_fetch_failed", "模型列表拉取失败：{0}"),
    ("meta_fill_failed", "补齐 PR 元数据失败 {0} #{1}: {2}"),
    ("live_refresh_failed", "实时刷新失败 {0} #{1}: {2}"),
    ("quota_low_skip", "API 配额不足，跳过实时刷新（整点恢复）"),
    // ── 数据源档案（多数据源切换）──
    ("profile_switched", "已切换数据源：{0}"),
    ("profile_unknown", "未知数据源档案：{0}"),
    ("profile_db_failed", "切换数据源失败（{0}）：{1}"),
    (
        "profile_invalid_name",
        "档案名非法（仅允许小写字母/数字/_/-）",
    ),
    ("profile_reserved", "{0} 是保留档案名"),
    ("profile_exists", "档案 {0} 已存在"),
    (
        "profile_added",
        "已新增档案：{0}（已复制 default 档服务器配置，可在设置中修改）",
    ),
    ("profile_removed", "已删除档案：{0}"),
    ("profile_remove_denied", "只能删除非当前使用的自定义档案"),
    ("db_management", "数据库管理"),
    (
        "db_management_hint",
        "导出当前档案，或选择 SQLite 数据库导入为新档案。",
    ),
    ("db_export", "导出数据库…"),
    ("db_import_pick", "选择导入文件…"),
    ("db_import_name", "新档案名"),
    ("db_import", "导入"),
    ("db_file_filter", "SQLite 数据库"),
    ("db_busy", "数据库操作进行中…"),
    ("db_last_export", "上次导出完整路径："),
    ("db_open_parent", "打开所在目录"),
    ("db_open_dir_failed", "打开所在目录失败：{0}"),
    ("db_export_success", "数据库已导出：{0}"),
    ("db_export_failed", "数据库导出失败：{0}"),
    ("db_import_success", "数据库已导入并切换到档案：{0}"),
    ("db_import_failed", "数据库导入失败：{0}"),
    ("db_import_target_exists", "目标数据库已存在：{0}"),
    // ── reviewer.rs 评审进度回调 ──
    ("prog_fetch_pr", "拉取 PR 信息…"),
    ("prog_fetch_diff", "拉取 diff…"),
    ("prog_llm_review", "调用 LLM 评审中…"),
    ("prog_parse_review", "解析评审结果…"),
    (
        "err_parse_failed",
        "LLM 评审结果 JSON 解析失败（重试后仍失败）：{0}",
    ),
    (
        "empty_diff_summary",
        "diff 为空（可能全部为 lock/生成文件），未评审。",
    ),
    ("oversized_note", "（注：diff 超长，{0} 个文件未纳入评审）"),
    // ── ocr.rs 评审进度回调 ──
    ("prog_create_repo", "创建临时仓库…"),
    ("prog_fetch_pr_diff", "拉取 PR diff…"),
    ("prog_rebuild_base", "重建 base 版本（{0}/{1}）…"),
    ("prog_rebuild_head", "重建 head 版本（{0}/{1}）…"),
    ("prog_ocr_running", "运行 ocr 评审中（最长 {0} 分钟）…"),
    ("prog_parse_ocr", "解析 ocr 结果…"),
    ("ocr_done", "ocr 完成：{0} 条行级评论，{1} 个文件"),
    ("err_missing_sha", "PR 元信息缺少 base/head sha"),
    ("err_empty_diff", "PR diff 为空，无文件可评审"),
    ("err_ocr_timeout", "ocr 评审超时（{0} 分钟），已终止"),
    ("err_ocr_spawn", "启动 ocr 失败（检查 ocr_path 配置：{0}）"),
    ("err_ocr_no_result", "ocr 未生成 result.json"),
    ("err_ocr_exit", "ocr 退出码 {0}：{1}"),
    (
        "err_ocr_terminated",
        "ocr 异常终止（无退出码，可能被信号杀死）：{0}",
    ),
    (
        "err_ocr_failed_status",
        "ocr 评审失败（status=failed）：{0}",
    ),
];

/// 英文表；缺 key 回退中文。
const EN: &[(&str, &str)] = &[
    // egui skeleton UI (top bar / status bar / detail panel)
    ("tb_refresh", "Refresh"),
    ("tb_import_url", "+ URL"),
    (
        "import_url_tooltip",
        "Import a GitHub PR from its URL (Ctrl+V)",
    ),
    (
        "import_url_tooltip_mac",
        "Import a GitHub PR from its URL (Cmd+V)",
    ),
    ("import_url_title", "Import PR from URL"),
    ("import_url_hint", "Paste a GitHub pull request URL:"),
    (
        "import_url_placeholder",
        "https://github.com/owner/repo/pull/123",
    ),
    ("import_url_submit", "Import"),
    (
        "import_invalid_url",
        "Invalid GitHub PR URL (expected https://github.com/owner/repo/pull/123)",
    ),
    ("import_clipboard_empty", "The clipboard contains no text"),
    (
        "import_clipboard_failed",
        "Failed to read the clipboard: {0}",
    ),
    ("tb_search_hint", "Search (title / #number / author / repo)"),
    ("theme_name_light", "Light"),
    ("theme_name_dark", "Dark"),
    ("theme_name_glass_light", "Glass Light"),
    ("theme_name_glass_dark", "Glass Dark"),
    ("theme_menu_tooltip", "Choose interface theme"),
    ("settings_theme", "Interface theme"),
    ("tip_sort", "Click to sort"),
    ("sb_pr_count", "{0} PRs"),
    ("detail_no_review", "No review yet"),
    ("detail_no_diff", "No diff yet (refresh to fetch)"),
    ("diff_truncated", "… showing first {0} of {1} lines"),
    ("search_placeholder", "Search PRs…"),
    ("refresh_tooltip", "Refresh from GitHub"),
    ("sync_tooltip", "Sync server"),
    ("tb_sync_assigned", "Sync assigned"),
    (
        "sync_assigned_tooltip",
        "Find and import every open PR assigned to me",
    ),
    ("assigned_syncing", "Syncing PRs assigned to me…"),
    (
        "assigned_sync_done",
        "Assigned sync complete: {0} found, {1} added, {2} existing, {3} deleted skipped, {4} failed",
    ),
    ("assigned_sync_failed", "Assigned sync failed: {0}"),
    (
        "assigned_sync_token_required",
        "Syncing assigned PRs needs a GitHub token; configure one in Settings first",
    ),
    (
        "assigned_sync_discarded",
        "Data source changed; discarded this assigned-PR sync result",
    ),
    ("settings_tooltip", "Settings"),
    ("tab_list", "List"),
    ("tab_inbox", "Inbox"),
    (
        "statusbar_hints",
        "↑/↓ move · PgUp/PgDn page · Enter details · o open in browser · p pin · 1/2/3 priority · Ctrl+V import URL · Ctrl/Shift+click multi-select · / search · Esc back",
    ),
    (
        "statusbar_hints_mac",
        "↑/↓ move · PgUp/PgDn page · Enter details · o open in browser · p pin · 1/2/3 priority · Cmd+V import URL · Ctrl/Shift+click multi-select · / search · Esc back",
    ),
    (
        "statusbar_hints_inbox",
        "↑/↓ move · PgUp/PgDn page · Enter preview / open in browser · Ctrl+V import URL · Esc back",
    ),
    (
        "statusbar_hints_inbox_mac",
        "↑/↓ move · PgUp/PgDn page · Enter preview / open in browser · Cmd+V import URL · Esc back",
    ),
    ("welcome_title", "Welcome to PR Desk"),
    (
        "welcome_hint",
        "No repositories configured yet.\nLocal mode: only a GitHub token and the repos to watch are needed.\nSync mode: additionally needs the server URL and sync_token.",
    ),
    ("welcome_open_settings", "Open Settings"),
    ("welcome_later", "Maybe later"),
    ("settings_title", "Settings"),
    ("settings_tab_llm", "LLM Pre-review"),
    ("settings_tab_source", "Data Source"),
    ("settings_tab_general", "General"),
    ("settings_tab_web", "Web UI"),
    (
        "web_hint",
        "Off by default; shares desktop data, background jobs and Kimi context while running",
    ),
    ("web_running", "Running"),
    ("web_stopped", "Stopped"),
    ("web_bind", "Bind IP (loopback or Tailscale only)"),
    ("web_port", "Port"),
    ("web_token", "Access token"),
    (
        "web_token_placeholder",
        "Blank = generate securely on start",
    ),
    ("web_copy", "Copy"),
    (
        "web_token_hint",
        "At least 32 bytes; stored in plaintext in config.toml. Copy and keep it safe",
    ),
    ("web_enable_kimi", "Enable Web Kimi"),
    (
        "web_kimi_warning",
        "The browser terminal grants local command execution (--yolo); enable only inside your tailnet",
    ),
    ("web_start", "Start"),
    ("web_stop", "Stop"),
    (
        "web_invalid_bind",
        "Bind IP must be a loopback or Tailscale address",
    ),
    ("web_invalid_port", "Port must be between 1 and 65535"),
    (
        "web_token_short",
        "Access token must contain at least 32 bytes",
    ),
    ("web_error", "Failed to start Web UI: {0}"),
    ("web_stop_failed", "Failed to stop Web UI: {0}"),
    ("settings_review_prompt", "Custom review prompt (optional)"),
    (
        "settings_review_prompt_hint",
        "Saved as review_prompt.md next to the exe. Vars: {{repo}} {{number}} {{title}} {{author}} {{url}} {{size_info}} {{diff}} {{note}}. The JSON output contract is appended automatically.",
    ),
    ("inbox_filter_all", "All repos"),
    ("settings_server_url", "Server URL"),
    (
        "settings_server_placeholder",
        "http://127.0.0.1:6185 (AstrBot address)",
    ),
    (
        "settings_sync_token",
        "sync_token (sync token from plugin config)",
    ),
    ("settings_sync_token_placeholder", "Empty = sync disabled"),
    (
        "settings_astrbot_key",
        "AstrBot API Key (create on the dashboard \"API Keys\" page; required by newer AstrBot)",
    ),
    (
        "settings_astrbot_key_placeholder",
        "Can be empty on older AstrBot",
    ),
    (
        "settings_gh_token_env",
        "GitHub token (GITHUB_TOKEN env var detected; env takes priority)",
    ),
    (
        "settings_gh_token_placeholder_env",
        "Env var is active; can be left empty",
    ),
    (
        "settings_gh_token_placeholder",
        "Optional for public repos (lower rate limit)",
    ),
    ("settings_proxy", "Proxy (optional)"),
    (
        "settings_proxy_hint",
        "http:// or socks5://, e.g. http://127.0.0.1:7890. Applies to GitHub / LLM requests only; the sync server always connects directly",
    ),
    ("settings_repos", "Repositories (one owner/repo per line)"),
    ("settings_poll_interval", "Poll interval (minutes)"),
    ("settings_model_name", "Model name"),
    ("settings_llm_base", "API Base URL"),
    ("settings_llm_key", "API Key"),
    ("settings_fetch_models", "Fetch"),
    ("settings_model_list_pre", "Select model ("),
    ("settings_model_list_post", ")"),
    ("settings_ocr_path", "OCR path (open-code-review CLI path)"),
    ("settings_review_concurrency", "Review concurrency (1-16)"),
    (
        "settings_concurrency_hint",
        "Each PR review makes multiple LLM calls; lower this when quota is tight",
    ),
    (
        "settings_auto_review_on_insert",
        "Automatically pre-review PRs on insert",
    ),
    (
        "settings_auto_review_on_insert_hint",
        "When enabled, newly inserted PRs automatically run pre-review, consuming LLM/OCR quota",
    ),
    (
        "settings_agent_review_concurrency",
        "Kimi deep-review concurrency (1-4)",
    ),
    (
        "settings_agent_concurrency_hint",
        "Independent of standard pre-reviews to avoid launching too many CLIs",
    ),
    (
        "settings_auto_agent_rereview",
        "Automatically re-review with Kimi on new head / CI changes",
    ),
    (
        "settings_auto_agent_rereview_hint",
        "Only watches PRs with an agent review; quiet polls use no model, triggered runs consume Kimi quota",
    ),
    (
        "settings_kimi_cli_path",
        "Kimi CLI path (embedded sessions)",
    ),
    (
        "settings_kimi_cli_hint",
        "Requires an installed, signed-in Kimi CLI; sessions run in complete PR Git worktrees and support plugins, slash commands and resume",
    ),
    ("settings_kimi_workspace_root", "Kimi workspace root"),
    (
        "settings_kimi_workspace_default",
        "Leave empty for data/kimi-workspaces",
    ),
    (
        "settings_kimi_workspace_hint",
        "Sessions are saved per PR and commit; restart CLI after changing this directory",
    ),
    ("settings_browse", "Browse…"),
    ("settings_language", "语言 / Language"),
    ("lang_name_zh", "中文"),
    ("lang_name_en", "English"),
    ("cancel", "Cancel"),
    ("save", "Save"),
    ("source_local", "Local"),
    ("source_local_hint", "Local mode does not use a server"),
    ("source_switcher_tooltip", "Switch data source"),
    ("settings_profile_label", "Profile"),
    ("profile_add_hint", "New profile name"),
    ("profile_add_tooltip", "Add profile"),
    ("profile_delete_tooltip", "Remove profile"),
    ("profile_delete_confirm", "Click again to confirm removal"),
    (
        "settings_profile_global",
        "Global (applies to all profiles)",
    ),
    ("empty_no_pr", "No PRs"),
    ("ctx_priority", "Priority"),
    ("ctx_priority_high", "P0 · most urgent"),
    ("ctx_priority_medium", "P1"),
    ("ctx_priority_low", "P2"),
    ("ctx_priority_clear", "Priority: Clear"),
    ("ctx_unpin", "Unpin"),
    ("ctx_remove_board", "Remove from board"),
    ("ctx_skip", "Skip"),
    ("ctx_restore", "Restore"),
    ("ctx_copy_links", "Copy link(s)"),
    ("ctx_copy_to_profile", "Copy to profile…"),
    ("copy_picker_title", "Copy to profile"),
    (
        "copy_picker_hint",
        "Choose target profile (reviews included; existing PRs are skipped whole-row):",
    ),
    (
        "copy_picker_empty",
        "(No other profiles — create one in Settings first)",
    ),
    ("ctx_delete_prs", "Delete…"),
    (
        "tip_delete_local_only",
        "Only available in the local profile",
    ),
    ("delete_confirm_title", "Confirm delete"),
    (
        "delete_confirm_body",
        "Delete the following {0} PR(s) from the local profile (including reviews and diff cache). This cannot be undone:",
    ),
    ("delete_confirm_more", "…and {0} more"),
    ("delete_done", "Deleted {0} PR(s)"),
    ("delete_failed", "Delete failed: {0}"),
    ("ctx_clear_tombstones", "Clear deletion records ({0})"),
    (
        "tombstones_cleared",
        "Cleared {0} deletion record(s); deleted PRs can return on refresh",
    ),
    (
        "add_blocked_tombstone",
        "{0} #{1} was deleted (anti-resurrection marker); to re-add, clear deletion records from the list context menu first",
    ),
    (
        "copy_done",
        "Copied {0} PR(s) to profile \"{1}\" ({2} reviews included)",
    ),
    (
        "copy_done_skipped",
        "Copied {0} PR(s) to profile \"{1}\" ({2} reviews included; {3} already existed, skipped)",
    ),
    ("copy_failed", "Copy to profile failed: {0}"),
    ("ctx_clear_selection", "Clear selection"),
    ("selbar_count_pre", ""),
    ("selbar_count_post", " selected"),
    ("inbox_title", "Notifications"),
    ("inbox_mark_read", "Mark as read"),
    ("inbox_mark_all_read", "Mark all read"),
    ("inbox_mark_all_read_confirm", "Confirm mark all read?"),
    ("inbox_unread_only", "Unread only"),
    ("inbox_needs_token_title", "GitHub token required"),
    (
        "inbox_needs_token_hint",
        "The notifications API requires auth. Open Settings to add a GitHub token, or set the GITHUB_TOKEN environment variable.",
    ),
    ("inbox_empty_title", "No notifications"),
    ("inbox_empty_hint", "Your GitHub inbox is empty."),
    ("inbox_added", "Added"),
    ("inbox_add_review", "+ Review"),
    ("inbox_not_selected", "Nothing selected"),
    ("inbox_open_browser", "Open in browser"),
    (
        "inbox_convo_empty_hint",
        "Comment activity will appear here",
    ),
    ("inbox_loading", "Loading…"),
    ("inbox_load_more", "Load more"),
    ("inbox_state_open", "Open"),
    ("inbox_state_closed", "Closed"),
    ("inbox_state_merged", "Merged"),
    ("settings_font_size", "Font size"),
    ("font_size_small", "Small"),
    ("font_size_normal", "Standard"),
    ("font_size_large", "Large"),
    ("review_copy_tip", "Copy review as Markdown"),
    ("high_score_tooltip", "High code-quality scores only (≥{0})"),
    ("tip_pin", "Pin"),
    ("tip_reject", "Reject"),
    ("col_title", "Title"),
    ("col_author", "Author"),
    ("col_assignees", "Assignee"),
    ("col_turn", "Turn"),
    ("col_review", "Rev"),
    ("col_size", "Size"),
    ("col_age", "Age"),
    ("col_updated", "Upd"),
    ("col_importance", "Imp"),
    ("col_quality", "Quality"),
    ("turn_me", "me"),
    ("turn_them", "them"),
    ("diff_empty_title", "No diff content"),
    (
        "diff_empty_hint",
        "Select a file or commit with changes to view here",
    ),
    ("state_merged", "Merged"),
    ("state_closed", "Closed"),
    ("state_open", "Open"),
    ("ci_success", "CI passed"),
    ("ci_failure", "CI failed"),
    ("ci_pending", "CI running"),
    ("severity_critical", "Critical"),
    ("severity_high", "High"),
    ("severity_medium", "Medium"),
    ("severity_low", "Low"),
    ("severity_other", "Other"),
    ("tab_review", "Review"),
    ("tab_importance", "Importance"),
    ("tab_quality", "Quality"),
    ("tab_conversation", "Conversation"),
    ("tab_checks", "Checks"),
    ("tab_files", "Files"),
    ("tab_diff", "Diff"),
    ("tab_kimi_session", "Kimi session"),
    ("kimi_cli_starting", "Starting Kimi CLI…"),
    (
        "kimi_cli_exited",
        "CLI exited; reopen the PR details to restart",
    ),
    ("err_ocr_cancelled", "OCR cancelled"),
    ("err_ocr_no_stderr", "Unable to read OCR progress output"),
    ("err_ocr_wait", "Failed while waiting for the OCR process"),
    ("err_ocr_read_progress", "Failed to read OCR progress"),
    ("tab_needs_you", "Needs you"),
    ("agent_review_title", "Kimi deep review"),
    ("agent_review_stale", "New commits available"),
    ("agent_start", "Review with Kimi"),
    ("agent_cancel", "Cancel review"),
    ("agent_rereview", "Re-review"),
    ("agent_retry", "Retry"),
    ("agent_acknowledge", "Mark read"),
    ("agent_reviewed_head", "Reviewed head: {0}"),
    ("agent_verdict", "Verdict: {0}"),
    ("agent_validation", "Validation"),
    ("agent_decision", "Decision needed"),
    ("agent_decision_free_text", "Write a custom answer…"),
    ("agent_decision_send", "Send"),
    (
        "agent_confirm_external",
        "This is an external write. Confirm explicitly; approval is never inferred from option names or free text.",
    ),
    ("agent_confirm_execute", "Confirm execution"),
    ("agent_findings", "Findings"),
    ("finding_accept", "Accept"),
    ("finding_dismiss", "Dismiss"),
    ("finding_reopen", "Reopen"),
    ("needs_you_title", "Needs you"),
    ("needs_you_empty", "Nothing needs your attention"),
    ("needs_you_open", "Open PR"),
    ("detail_no_pr_selected", "No PR selected"),
    ("detail_pin", "Pin"),
    ("detail_pinned", "Pinned"),
    ("detail_board", "Board"),
    ("detail_add_board", "Add to board"),
    ("btn_review_start", "Start review"),
    ("review_retry", "Retry review"),
    (
        "review_failed_hint",
        "Last review failed; click the button to retry",
    ),
    ("review_score_label", "Code quality"),
    ("review_score_unscored", "Not scored"),
    ("review_legacy_score", "Legacy score"),
    ("review_stale_head", "Review of an older head"),
    ("review_size_prefix", "Size: "),
    ("review_time_prefix", "Reviewed "),
    ("review_dimensions", "Quality dimensions ({0})"),
    ("review_dimension_weight", "{0} {1}%"),
    ("importance_title", "Importance"),
    ("importance_running", "Calibrating PR importance…"),
    (
        "importance_subtitle",
        "Repository impact and review order, independent of code quality",
    ),
    (
        "importance_pending",
        "Importance pending (refresh GitHub to calculate)",
    ),
    ("importance_factor_count", "{0} factors"),
    ("importance_method_rules", "Rule-based score"),
    ("importance_method_llm", "AI-calibrated"),
    (
        "importance_method_failed",
        "AI calibration unavailable; using rule fallback",
    ),
    ("importance_score_capped", "Raw {0} · capped at 10.0"),
    ("importance_score_clamped", "Raw {0} · clamped to 0.0"),
    ("importance_group_how_bad", "How bad"),
    ("importance_group_who_it_hits", "Who it hits"),
    ("importance_group_release", "Release"),
    ("importance_group_evidence", "Evidence"),
    ("importance_group_community", "Community"),
    ("importance_group_pr_signals", "PR signals"),
    ("importance_group_penalty", "Penalty"),
    ("importance_factor_unknown", "Other"),
    ("review_summary_title", "Review summary"),
    ("review_flagged_title", "Flagged files"),
    ("review_comments_title", "Line comments"),
    ("review_empty_title", "No review report"),
    (
        "review_empty_hint",
        "Click \"Start review\" above and the LLM will generate a structured report for this PR",
    ),
    ("convo_empty_title", "No activity yet"),
    (
        "convo_empty_hint",
        "Commits, reviews and comments will appear here",
    ),
    ("check_success", "Passed"),
    ("check_failure", "Failed"),
    ("check_pending", "Running"),
    ("checks_empty_title", "No checks"),
    (
        "checks_empty_hint",
        "This PR has no associated CI check runs",
    ),
    ("files_empty_title", "No file changes"),
    ("files_empty_hint", "The diff file list will appear here"),
    ("inbox_col_repo", "Repo"),
    ("inbox_col_title", "Title"),
    ("inbox_col_state", "State"),
    ("inbox_col_type", "Type"),
    ("inbox_col_reason", "Reason"),
    ("inbox_col_time", "Time"),
    ("score_oversized", "XL"),
    ("tray_show", "Show"),
    ("tray_quit", "Quit"),
    ("section_pinned", "Pinned"),
    ("section_board", "Board"),
    ("section_pending", "To Review"),
    ("section_reviewed", "Reviewed"),
    ("section_rejected", "Rejected"),
    ("section_closed", "Merged / Closed"),
    ("reviews_count", "{0} reviews"),
    ("sync_last", "Synced {0} ago"),
    (
        "cfg_unconfigured",
        "Not configured (click Settings at top right)",
    ),
    ("cfg_repos", "GitHub: {0} repos configured"),
    ("cfg_sync_off", "sync disabled"),
    ("cfg_sync_on", "sync configured"),
    ("sb_local_mode", "Local mode · no sync server configured"),
    ("sb_wait_sync", "Waiting for first sync…"),
    ("sb_api_quota", "API quota {0}"),
    ("open_browser_failed", "Failed to open browser: {0}"),
    ("cfg_save_failed", "Failed to save config: {0}"),
    ("proxy_invalid", "Invalid proxy address: {0}"),
    ("cfg_saved", "Settings saved and applied"),
    ("cfg_reloaded", "Config reloaded"),
    ("field_updated", "Updated {0} (pending sync)"),
    ("field_pinned", "pin"),
    ("field_on_board", "board"),
    ("field_priority", "priority"),
    ("field_status", "status"),
    ("fields_updated", "Updated {0} items (pending sync)"),
    ("review_queued", "Queued {0} reviews"),
    ("links_copied", "Copied {0} links"),
    (
        "batch_open_capped",
        "At most {0} opened at once; skipped {1}",
    ),
    ("kind_pull_request", "Pull Request"),
    ("kind_issue", "Issue"),
    ("kind_release", "Release"),
    ("kind_discussion", "Discussion"),
    ("kind_check_suite", "Check Suite"),
    ("kind_commit", "Commit"),
    ("reason_review_requested", "Review requested"),
    ("reason_assign", "Assigned"),
    ("reason_mention", "Mentioned"),
    ("reason_comment", "New comment"),
    ("reason_ci_activity", "CI activity"),
    ("reason_author", "Author update"),
    ("reason_subscribed", "Subscribed"),
    ("reason_team_mention", "Team mention"),
    ("reason_security_alert", "Security alert"),
    ("reason_state_change", "State change"),
    ("reason_invitation", "Repo invitation"),
    ("reason_manual", "Manual subscription"),
    ("body_score", "Overall score: {0}/10"),
    ("body_score_failed", "Failed to parse review (no score)"),
    ("body_dimensions", "Dimensions: {0}"),
    ("body_size", "Size: {0}"),
    ("body_flagged", "Risky files:"),
    ("flagged_item_fmt", "\n- {0}: {1}"),
    ("dim_readability", "Readability"),
    ("dim_correctness_risk", "Correctness risk"),
    ("dim_test_coverage", "Test coverage"),
    ("dim_security", "Security"),
    ("size_files", "{0} files"),
    ("size_wrap_fmt", "({0})"),
    ("size_full_fmt", "{0} ({1})"),
    ("list_sep", ", "),
    ("review_start", "Starting review {0} #{1}…"),
    ("review_running", "Review in progress…"),
    ("review_done", "Review done: {0} #{1}"),
    ("review_failed", "Review failed: {0} #{1}: {2}"),
    ("review_save_failed", "Failed to save review result"),
    (
        "review_already_running",
        "This PR is already being reviewed",
    ),
    (
        "review_slots_full",
        "{0} reviews already running, try again later",
    ),
    (
        "llm_not_configured",
        "Configure LLM API key and model in Settings first",
    ),
    ("ocr_done_status", "OCR done: {0} comments ({1} files)"),
    ("ocr_detail_failed", "Failed to fetch OCR details: {0}"),
    ("review_copied", "Review copied to clipboard"),
    ("review_copy_failed", "Copy failed: {0}"),
    ("inbox_fetch_failed", "Failed to fetch notifications: {0}"),
    ("gh_client_init_failed", "Failed to init GitHub client: {0}"),
    (
        "gh_client_rebuild_failed",
        "Failed to rebuild GitHub client: {0}",
    ),
    ("repo_fetch_failed", "Failed to fetch {0}: {1}"),
    ("list_load_failed", "Failed to load the list: {0}"),
    ("gh_refresh_done", "GitHub refresh done: {0} open PRs"),
    (
        "sync_done",
        "Synced server list: pulled {0} PRs / {1} reviews / {2} todos; pushed {3} ({4} conflicts)",
    ),
    ("sync_failed", "Sync failed: {0}"),
    ("diff_fetch_failed", "Failed to fetch diff: {0}"),
    ("mark_read_failed", "Failed to mark as read: {0}"),
    ("convo_fetch_failed", "Failed to fetch conversation: {0}"),
    ("files_fetch_failed", "Failed to fetch file list: {0}"),
    ("all_marked_read", "All notifications marked as read"),
    ("mark_all_read_failed", "Failed to mark all as read: {0}"),
    ("already_in_list", "{0} #{1} is already in the list"),
    ("added_review", "Added to pre-review: {0} #{1}"),
    ("add_review_failed", "Failed to add to pre-review: {0} #{1}"),
    ("models_fetching", "Fetching model list…"),
    ("models_fetched", "Fetched {0} models"),
    ("models_fetch_failed", "Failed to fetch model list: {0}"),
    (
        "meta_fill_failed",
        "Failed to fill PR metadata {0} #{1}: {2}",
    ),
    ("live_refresh_failed", "Live refresh failed {0} #{1}: {2}"),
    (
        "quota_low_skip",
        "API quota low, skipping live refresh (resets hourly)",
    ),
    ("profile_switched", "Switched data source: {0}"),
    ("profile_unknown", "Unknown profile: {0}"),
    ("profile_db_failed", "Failed to switch profile ({0}): {1}"),
    (
        "profile_invalid_name",
        "Invalid profile name (lowercase letters/digits/_/- only)",
    ),
    ("profile_reserved", "{0} is a reserved profile name"),
    ("profile_exists", "Profile {0} already exists"),
    (
        "profile_added",
        "Profile added: {0} (server settings copied from the default profile; edit in Settings)",
    ),
    ("profile_removed", "Profile removed: {0}"),
    (
        "profile_remove_denied",
        "Only inactive custom profiles can be removed",
    ),
    ("db_management", "Database management"),
    (
        "db_management_hint",
        "Export the active profile, or choose a SQLite database to import as a new profile.",
    ),
    ("db_export", "Export database…"),
    ("db_import_pick", "Choose import file…"),
    ("db_import_name", "New profile name"),
    ("db_import", "Import"),
    ("db_file_filter", "SQLite database"),
    ("db_busy", "Database operation in progress…"),
    ("db_last_export", "Last export full path:"),
    ("db_open_parent", "Open containing folder"),
    (
        "db_open_dir_failed",
        "Failed to open containing folder: {0}",
    ),
    ("db_export_success", "Database exported: {0}"),
    ("db_export_failed", "Database export failed: {0}"),
    (
        "db_import_success",
        "Database imported and switched to profile: {0}",
    ),
    ("db_import_failed", "Database import failed: {0}"),
    (
        "db_import_target_exists",
        "Target database already exists: {0}",
    ),
    ("prog_fetch_pr", "Fetching PR info…"),
    ("prog_fetch_diff", "Fetching diff…"),
    ("prog_llm_review", "Running LLM review…"),
    ("prog_parse_review", "Parsing review result…"),
    (
        "err_parse_failed",
        "Failed to parse LLM review JSON (after retry): {0}",
    ),
    (
        "empty_diff_summary",
        "Diff is empty (possibly all lock/generated files); not reviewed.",
    ),
    (
        "oversized_note",
        "(Note: diff too long; {0} files were not reviewed)",
    ),
    ("prog_create_repo", "Creating temp repo…"),
    ("prog_fetch_pr_diff", "Fetching PR diff…"),
    ("prog_rebuild_base", "Rebuilding base version ({0}/{1})…"),
    ("prog_rebuild_head", "Rebuilding head version ({0}/{1})…"),
    ("prog_ocr_running", "Running ocr review (up to {0} min)…"),
    ("prog_parse_ocr", "Parsing ocr result…"),
    ("ocr_done", "ocr done: {0} line comments, {1} files"),
    ("err_missing_sha", "PR metadata missing base/head sha"),
    ("err_empty_diff", "PR diff is empty, nothing to review"),
    (
        "err_ocr_timeout",
        "ocr review timed out ({0} min), terminated",
    ),
    (
        "err_ocr_spawn",
        "Failed to start ocr (check ocr_path config: {0})",
    ),
    ("err_ocr_no_result", "ocr did not produce result.json"),
    ("err_ocr_exit", "ocr exit code {0}: {1}"),
    (
        "err_ocr_terminated",
        "ocr terminated abnormally (no exit code, possibly killed by signal): {0}",
    ),
    (
        "err_ocr_failed_status",
        "ocr review failed (status=failed): {0}",
    ),
];

fn lookup(table: &'static [(&'static str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

fn platform_key(key: &str, macos: bool) -> &str {
    if !macos {
        return key;
    }
    match key {
        "import_url_tooltip" => "import_url_tooltip_mac",
        "statusbar_hints" => "statusbar_hints_mac",
        "statusbar_hints_inbox" => "statusbar_hints_inbox_mac",
        other => other,
    }
}

/// 取文案：lang=="en" 走英文表（缺 key 回退中文），其它一律中文。
/// macOS 的粘贴快捷键自动使用 Cmd，其它平台使用 Ctrl。
/// key 在两张表都不存在时返回 key 本身并 warn 一次（可见、可 grep；
/// 返回空串会让界面出现无字按钮且无法排查）。
pub fn tr<'a>(lang: &str, key: &'a str) -> &'a str {
    let key = platform_key(key, cfg!(target_os = "macos"));
    let s = if lang == "en" {
        lookup(EN, key).or_else(|| lookup(ZH, key))
    } else {
        lookup(ZH, key)
    };
    match s {
        Some(v) => v,
        None => {
            // 同一 key 只 warn 一次，避免刷屏
            static WARNED: std::sync::OnceLock<
                std::sync::Mutex<std::collections::HashSet<String>>,
            > = std::sync::OnceLock::new();
            let set =
                WARNED.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
            if set.lock().unwrap().insert(key.to_string()) {
                tracing::warn!("i18n 未知 key: {key}");
            }
            key
        }
    }
}

/// tr + 占位替换：依次把 {0} {1}… 换成 args。
pub fn trf(lang: &str, key: &str, args: &[&str]) -> String {
    let mut s = tr(lang, key).to_string();
    for (i, a) in args.iter().enumerate() {
        s = s.replace(&format!("{{{i}}}"), a);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_have_same_keys() {
        let zh: std::collections::BTreeSet<_> = ZH.iter().map(|(k, _)| *k).collect();
        let en: std::collections::BTreeSet<_> = EN.iter().map(|(k, _)| *k).collect();
        assert_eq!(zh, en, "中英文案表 key 集合不一致");
    }

    #[test]
    fn tr_zh_and_en() {
        assert_eq!(tr("zh", "section_pending"), "待评审");
        assert_eq!(tr("en", "section_pending"), "To Review");
        // 未知 lang 回退中文
        assert_eq!(tr("fr", "section_pending"), "待评审");
        assert_eq!(tr("", "section_pending"), "待评审");
        // 未知 key 返回 key 本身（可 grep 排查）
        assert_eq!(tr("zh", "no_such_key"), "no_such_key");
    }

    #[test]
    fn shortcuts_follow_platform_and_inbox_does_not_advertise_search() {
        for (base, mac) in [
            ("import_url_tooltip", "import_url_tooltip_mac"),
            ("statusbar_hints", "statusbar_hints_mac"),
            ("statusbar_hints_inbox", "statusbar_hints_inbox_mac"),
        ] {
            assert_eq!(platform_key(base, false), base);
            assert_eq!(platform_key(base, true), mac);
        }
        for table in [ZH, EN] {
            for key in [
                "import_url_tooltip",
                "statusbar_hints",
                "statusbar_hints_inbox",
            ] {
                let ctrl = lookup(table, platform_key(key, false)).unwrap();
                let cmd = lookup(table, platform_key(key, true)).unwrap();
                assert!(ctrl.contains("Ctrl+V"), "{ctrl}");
                assert!(!ctrl.contains("Cmd+V"), "{ctrl}");
                assert!(cmd.contains("Cmd+V"), "{cmd}");
                assert!(!cmd.contains("Ctrl+V"), "{cmd}");
            }
            for macos in [false, true] {
                let hints = lookup(table, platform_key("statusbar_hints_inbox", macos)).unwrap();
                assert!(!hints.contains("/ 搜索"), "{hints}");
                assert!(!hints.contains("/ search"), "{hints}");
            }
        }
        let shortcut = if cfg!(target_os = "macos") {
            "Cmd+V"
        } else {
            "Ctrl+V"
        };
        assert!(tr("en", "import_url_tooltip").contains(shortcut));
        assert!(tr("en", "statusbar_hints_inbox").contains(shortcut));
    }

    #[test]
    fn single_and_bulk_mark_read_have_distinct_labels() {
        for lang in ["zh", "en"] {
            assert_ne!(tr(lang, "inbox_mark_read"), tr(lang, "inbox_mark_all_read"));
        }
        assert_eq!(tr("zh", "inbox_mark_read"), "标为已读");
        assert_eq!(tr("en", "inbox_mark_read"), "Mark as read");
    }

    #[test]
    fn trf_replaces_placeholders() {
        assert_eq!(
            trf("zh", "added_review", &["o/r", "42"]),
            "已加入预评审：o/r #42"
        );
        assert_eq!(
            trf("en", "added_review", &["o/r", "42"]),
            "Added to pre-review: o/r #42"
        );
        // 多占位 + 顺序无关
        assert_eq!(
            trf("en", "review_start", &["o/r", "42"]),
            "Starting review o/r #42…"
        );
        // 未知 key：trf 拿到的模板是 key 本身，占位符原样保留
        assert_eq!(trf("zh", "missing_key", &["x"]), "missing_key");
    }

    #[test]
    fn ocr_timeout_messages_format_runtime_minutes() {
        for lang in ["zh", "en"] {
            for key in ["prog_ocr_running", "err_ocr_timeout"] {
                assert!(tr(lang, key).contains("{0}"));
                assert!(!tr(lang, key).contains("30"));
                let message = trf(lang, key, &["45"]);
                assert!(message.contains("45"), "{message}");
                assert!(!message.contains("{0}"), "{message}");
            }
        }
        assert_eq!(
            trf("zh", "err_ocr_timeout", &["45"]),
            "ocr 评审超时（45 分钟），已终止"
        );
        assert_eq!(
            trf("en", "err_ocr_timeout", &["45"]),
            "ocr review timed out (45 min), terminated"
        );
    }
}
