#!/bin/bash
# 验证 4：无 Deep/Findings 依赖的持久 Git 工作区与真实内嵌 Kimi CLI
source "$(dirname "$0")/verify.sh" "Kimi CLI 持久工作区"

REPO="${PD_REPO:-octocat/Hello-World}"
NUMBER="${PD_NUMBER:-1}"

pmkey() { powershell -ExecutionPolicy Bypass -File /d/Code/pr-desk-rs/scripts/pmclick.ps1 -key "$1" >/dev/null; sleep 1.2; }

wait_state() {
  for _ in $(seq 1 120); do
    local v
    v=$(state | python -c "import json,sys; d=json.load(sys.stdin); print(1 if ($1) else 0)" 2>/dev/null)
    [ "$v" = "1" ] && return 0
    sleep 0.5
  done
  return 1
}

: > "$CMD"
echo "trayshow" > "$CMD"
sleep 1
cmd "openpr $REPO $NUMBER"
wait_state "d['panel_open']==True and d.get('panel_number')==$NUMBER" || true
assert "无需 Deep 工作区即可打开 PR" "d['panel_open']==True and d.get('panel_number')==$NUMBER"

cmd "tab 5"
wait_state "d.get('kimi_terminal_active')==True and d.get('kimi_terminal_preparing')==False and d.get('kimi_terminal_dimensions') is not None" || true
assert "Kimi 页签直接启动真实 CLI" "d['panel_tab']==5 and d.get('kimi_terminal_active')==True and d.get('kimi_terminal_preparing')==False and d.get('kimi_terminal_error')==''"
assert "ConPTY 已完成终端尺寸协商" "d.get('kimi_terminal_dimensions') is not None"
wait_state "d.get('kimi_swarm_initialized')==True" || true
assert "CLI 就绪后自动发送 swarm 初始化命令" "d.get('kimi_swarm_initialized')==True"
REQUEST_ID=$(state | python -c "import json,sys; print(json.load(sys.stdin).get('kimi_request_id') or 0)")
sleep 2
assert "绘制帧不会反复重启 CLI" "$REQUEST_ID > 0 and d.get('kimi_request_id')==$REQUEST_ID and d.get('kimi_terminal_active')==True and d.get('kimi_terminal_preparing')==False"

WORKSPACE=$(state | python -c "import json,sys; print(json.load(sys.stdin).get('kimi_workspace') or '')")
WORKSPACE=$(cygpath -u "$WORKSPACE")
CONTEXT=$(dirname "$WORKSPACE")
assert "工作区路径已持久化到可配置根目录" "bool(d.get('kimi_workspace'))"
[ -n "$WORKSPACE" ] && [ -f "$WORKSPACE/.git" ] && { echo "  PASS: 轻量 gitdir 上下文"; PASS=$((PASS+1)); } || { echo "  FAIL: 轻量 gitdir 上下文: $WORKSPACE"; FAIL=$((FAIL+1)); }
grep -q '.git-mirrors' "$WORKSPACE/.git" && [ ! -d "$CONTEXT/worktree" ] && { echo "  PASS: 无持久源码 worktree，直接共享 bare mirror"; PASS=$((PASS+1)); } || { echo "  FAIL: 未使用 bare mirror 或仍有 worktree"; FAIL=$((FAIL+1)); }
[ -f "$WORKSPACE/pr.json" ] && [ -f "$WORKSPACE/pr-body.md" ] && [ -f "$WORKSPACE/pr.diff" ] && { echo "  PASS: PR 描述、元数据与完整 diff"; PASS=$((PASS+1)); } || { echo "  FAIL: PR 上下文文件"; FAIL=$((FAIL+1)); }
[ ! -e "$CONTEXT/findings.json" ] && { echo "  PASS: 不再生成 findings.json"; PASS=$((PASS+1)); } || { echo "  FAIL: 仍有 findings.json"; FAIL=$((FAIL+1)); }
BASE_SHA=$(python -c "import json; print(json.load(open('$WORKSPACE/pr.json'))['base_sha'])" 2>/dev/null)
HEAD_SHA=$(python -c "import json; print(json.load(open('$WORKSPACE/pr.json'))['head_sha'])" 2>/dev/null)
if [ -n "$WORKSPACE" ] && [ -n "$BASE_SHA" ] && [ -n "$HEAD_SHA" ] && git -C "$WORKSPACE" cat-file -e "$BASE_SHA^{commit}" 2>/dev/null && git -C "$WORKSPACE" cat-file -e "$HEAD_SHA^{commit}" 2>/dev/null && git -C "$WORKSPACE" merge-base "$BASE_SHA" "$HEAD_SHA" >/dev/null 2>&1; then
  echo "  PASS: Git 工作树包含 base/head 与 merge-base 历史"
  PASS=$((PASS+1))
else
  echo "  FAIL: Git 工作树历史不可用"
  FAIL=$((FAIL+1))
fi

cmd "kimiinput /help"
cmd "kimienter"
sleep 2
assert "真实 CLI 可接收斜杠命令且保持运行" "d.get('kimi_terminal_active')==True and d.get('kimi_terminal_closed')==False and d.get('kimi_terminal_error')==''"
shot "kimi-cli-terminal"

cmd "kimirestart"
wait_state "d.get('kimi_terminal_active')==True and d.get('kimi_terminal_preparing')==False" || true
assert "重启 CLI 并恢复最近会话" "d.get('kimi_terminal_active')==True and d.get('kimi_terminal_preparing')==False and d.get('kimi_terminal_error')==''"
shot "kimi-cli-resumed"

cmd "kimikey esc"
cmd "kimiinput /new"
cmd "kimienter"
wait_state "d.get('kimi_terminal_active')==True and d.get('kimi_terminal_preparing')==False" || true
assert "通过 CLI 原生命令新建会话" "d.get('kimi_terminal_active')==True and d.get('kimi_terminal_preparing')==False and d.get('kimi_terminal_error')==''"
shot "kimi-cli-new-session"
cmd "kimiinput /status"
cmd "kimienter"
sleep 2
shot "kimi-cli-yolo-status"
cmd "kimikey esc"

OTHER_REPO="${PD_REPO2:-octocat/Hello-World}"
OTHER_NUMBER="${PD_NUMBER2:-2}"
cmd "openpr $OTHER_REPO $OTHER_NUMBER"
wait_state "d['panel_open']==True and d.get('panel_number')==$OTHER_NUMBER" || true
assert "切到另一个 PR 后原 CLI 仍在后台" "d.get('kimi_cached_live')==1"
cmd "tab 5"
wait_state "d.get('kimi_terminal_active')==True and d.get('kimi_terminal_preparing')==False" || true
OTHER_REQUEST_ID=$(state | python -c "import json,sys; print(json.load(sys.stdin).get('kimi_request_id') or 0)")
assert "第二个 PR 使用独立 CLI" "$OTHER_REQUEST_ID > 0 and $OTHER_REQUEST_ID != $REQUEST_ID and d.get('kimi_terminal_active')==True and d.get('kimi_terminal_error')==''"

cmd "openpr $REPO $NUMBER"
wait_state "d['panel_open']==True and d.get('panel_number')==$NUMBER" || true
assert "返回时原 CLI 保留在前台、第二个 CLI 保留在后台" "d.get('kimi_cached_live')==1"
cmd "tab 5"
wait_state "d.get('kimi_terminal_active')==True and d.get('kimi_terminal_preparing')==False" || true
assert "切回立即恢复原 CLI 进程" "d.get('kimi_request_id')==$REQUEST_ID and d.get('kimi_terminal_active')==True and d.get('kimi_terminal_preparing')==False and d.get('kimi_terminal_error')==''"
assert "两个 PR 的 CLI 可同时存活" "d.get('kimi_cached_live')==1 and d.get('kimi_terminal_closed')==False"

cmd "review"
sleep 1
assert "普通预评审入口仍然可用" "d['panel_open']==True and (d.get('panel_review_status') in ('running','done','failed') or 'LLM' in d.get('status_msg','') or '未配置' in d.get('status_msg','') or '拉取' in d.get('status_msg','') or 'Fetching' in d.get('status_msg',''))"

cmd "kimiinput Reply with OK only."
cmd "kimienter"
sleep 12
cmd "kimifocus"
wait_state "d.get('kimi_terminal_focused')==True" || true
assert "终端持有 egui 键盘焦点" "d.get('kimi_terminal_focused')==True"
pmkey ESC
assert "聚焦终端时 Esc 不关闭 PR" "d['panel_open']==True and d.get('panel_number')==$NUMBER and d.get('kimi_terminal_closed')==False"
pmkey ESC
assert "双击 Esc 仍交给 CLI 撤销选择器" "d['panel_open']==True and d.get('panel_number')==$NUMBER and d.get('kimi_terminal_focused')==True"
shot "kimi-cli-escape-undo"
cmd "tab 4"
pmkey ESC
assert "终端未聚焦时 Esc 仍关闭 PR" "d['panel_open']==False and d['selected'] is None"

cmd "openpr $REPO $NUMBER"
wait_state "d['panel_open']==True and d.get('panel_number')==$NUMBER" || true
cmd "agentreview"
sleep 2
assert "后台 Kimi 深审进入持久队列" "d.get('agent_review_status') in ('queued','preparing','running','validating','waiting_decision','completed','failed','superseded')"
cmd "needsyou"
sleep 1
assert "Needs-you 视图已接入" "d['view_mode']==2 and d.get('needs_you_count') is not None"

echo "=== 结果: $PASS pass / $FAIL fail ==="
[ $FAIL -eq 0 ]
