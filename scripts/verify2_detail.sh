#!/bin/bash
# 验证 2：真实键盘 + 详情 overlay/focus + 各数据 tab（不启动 Kimi）
source /d/Code/pr-desk-rs/scripts/verify.sh "键盘+详情 overlay+tabs"
: > "$CMD"
echo "trayshow" > "$CMD"
sleep 1

pmkey() { powershell -ExecutionPolicy Bypass -File /d/Code/pr-desk-rs/scripts/pmclick.ps1 -key "$1" >/dev/null; sleep 1.2; }
wait_state() {
  for i in $(seq 1 25); do
    local v
    v=$(state | python -c "import json,sys; d=json.load(sys.stdin); print(1 if ($1) else 0)" 2>/dev/null)
    [ "$v" = "1" ] && return 0
    sleep 0.4
  done
  return 1
}

pmkey DOWN
wait_state "d['selected'] is not None" || true
assert "真键盘 ↓ 选中行" "d['selected'] is not None"
S1=$(state | python -c "import json,sys; print(json.load(sys.stdin)['selected'][1])")
pmkey DOWN
wait_state "d['selected'] is not None and d['selected'][1] != $S1" || true
S2=$(state | python -c "import json,sys; print(json.load(sys.stdin)['selected'][1])")
[ "$S1" != "$S2" ] && echo "  PASS: ↓ 导航" && PASS=$((PASS+1)) || { echo "  FAIL: ↓ 导航"; FAIL=$((FAIL+1)); }

pmkey ENTER
wait_state "d['panel_open']==True" || true
assert "Enter 打开详情" "d['detail_open']==True and d['panel_open']==True"
assert "详情身份等于选中行" "d['panel_number']==d['selected'][1]"
shot "detail-overview-tab"

cmd "focusdetail"
assert "详情展开全宽" "d['detail_focused']==True"
shot "detail-focused"
cmd "focusdetail"
assert "恢复覆盖视图" "d['detail_focused']==False"

cmd "tab 1"; sleep 1
assert "动态多 Agent 评审 tab" "d['panel_tab']==1"
assert "评审 run/activity/discussion 调试契约" "'panel_review_run_phase' in d and 'panel_review_activity' in d and 'panel_review_discussion' in d"
cmd "reviewinput 验证核心改动、finding 和测试覆盖"
assert "自然语言草稿进入当前 PR/run/head 隔离槽位" "d['panel_review_draft'][0]>0 and d['panel_review_draft'][3]>=1"
shot "detail-review-tab"
cmd "tab 2"; sleep 2
assert "会话 tab" "d['panel_tab']==2"
shot "detail-conversation-tab"
cmd "tab 3"; sleep 2
assert "Checks tab" "d['panel_tab']==3"
shot "detail-checks-tab"

cmd "tab 4"
wait_state "d['diff_loaded']==True" || true
assert "scoped diff 完成后消费 active" "d['diff_active_request_id'] is None and d['diff_finished_request_id'] is not None"
assert "Files tab 打开" "d['panel_tab']==4"
if state | python -c "import json,sys; sys.exit(0 if json.load(sys.stdin)['diff_files']>0 else 1)"; then
  cmd "file 0"
  assert "选择单文件 diff" "d['selected_file']==0"
  cmd "diffnext"
  assert "diff 翻页不越界" "d['diff_offset']>=0"
fi
shot "detail-files-tab"

cmd "copyreview"
assert "Copy review 保留且无评审时不崩" "d['panel_open']==True"
cmd "tab 1"
if state | python -c "import json,sys; d=json.load(sys.stdin); sys.exit(0 if d.get('panel_review_run_status') is None and d.get('panel_review_status') not in ['queued','running'] else 1)"; then
  cmd "reviewsend"
  wait_state "d['panel_review_status'] in ['running','failed','done','partial']" || true
  assert "无 run 时自然语言要求通过 ReviewInteraction 发起且不会卡在 queued" "d['panel_review_status'] in ['running','failed','done','partial']"
else
  cmd "review"
  wait_state "d['panel_review_status'] in ['running','failed','done','partial']" || true
  assert "RunReview 仅作辅助且未配置/重复/槽满不会卡在 queued" "d['panel_review_status'] in ['running','failed','done','partial']"
fi
SM=$(state | python -c "import json,sys; print(json.load(sys.stdin)['status_msg'])")
echo "  [status] $SM"
shot "detail-review-activity-and-discussion"

cmd "tab 4"
pmkey ESC
assert "Esc 关闭详情" "d['detail_open']==False and d['selected'] is None"

echo "=== 结果: $PASS pass / $FAIL fail ==="
[ $FAIL -eq 0 ]
