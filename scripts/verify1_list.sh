#!/bin/bash
# 验证 1：可读列表 / Group+Sort / 显式 checked / 批量 / 键盘
source /d/Code/pr-desk-rs-egui/scripts/verify.sh "列表+Group/Sort+checked+键盘"
: > "$CMD"
echo "trayshow" > "$CMD"
sleep 1

BASE_ROWS=$(state | python -c "import json,sys; print(json.load(sys.stdin)['rows'])")
assert "PR 列表有数据" "d['view_mode']==0 and d['rows']>0"

cmd "key down"
SEL0=$(state | python -c "import json,sys; print(json.load(sys.stdin)['selected'][1])")
cmd "key down"; cmd "key down"
SEL2=$(state | python -c "import json,sys; print(json.load(sys.stdin)['selected'][1])")
[ "$SEL0" != "$SEL2" ] && echo "  PASS: ↓ 按 view_visible 导航" && PASS=$((PASS+1)) || { echo "  FAIL: ↓ 导航"; FAIL=$((FAIL+1)); }
cmd "key up"
SEL1=$(state | python -c "import json,sys; print(json.load(sys.stdin)['selected'][1])")
[ "$SEL1" != "$SEL2" ] && echo "  PASS: ↑ 回移" && PASS=$((PASS+1)) || { echo "  FAIL: ↑ 回移"; FAIL=$((FAIL+1)); }

# 显式 checkbox 不改变详情选中；Ctrl/Shift 入口仍走同一 checked 集合。
cmd "check 0"; cmd "check 2"
assert "两个显式 checked" "len(d['selection'])==2"
shot "multi-select"
cmd "check 0"
assert "取消一个 checked" "len(d['selection'])==1"
cmd "check 0"
cmd "row 0"; cmd "panelclose"; cmd "rowshift 3"
assert "Shift 合并范围为 4 行" "len(d['selection'])==4"

cmd "batch pin"
cmd "batch pin"
assert "批量 pin 可逆且行数不变" "d['rows']==$BASE_ROWS"
cmd "key 1"
assert "批量优先级作用于 checked" "len(d['selection'])==4"

cmd "panelclose"
cmd "row 1"; cmd "batch links"
CLIP=$(powershell -Command "Get-Clipboard" 2>/dev/null | head -2)
echo "$CLIP" | grep -q "github.com" && { echo "  PASS: 复制链接"; PASS=$((PASS+1)); } || { echo "  FAIL: 复制链接"; FAIL=$((FAIL+1)); }

cmd "sort num"
assert "编号默认升序" "d['sort_col']=='num' and d['sort_asc']==True"
cmd "sort num"
assert "同列再次排序反向" "d['sort_col']=='num' and d['sort_asc']==False"
cmd "sort title"
assert "标题默认升序" "d['sort_col']=='title' and d['sort_asc']==True"
cmd "sortdir"
assert "独立方向按钮保留降序" "d['sort_col']=='title' and d['sort_asc']==False"

cmd "group repo"
assert "按仓库分组" "d['group_mode']=='Repository' and d['flat']>0"
cmd "group priority"
assert "按优先级分组" "d['group_mode']=='Priority' and d['flat']>0"
cmd "group status"
assert "恢复状态分组" "d['group_mode']=='Status' and d['flat']>0"

F_HS0=$(state | python -c "import json,sys; print(json.load(sys.stdin)['flat'])")
cmd "highscore"
assert "高质量过滤减少可见项" "d['flat']<$F_HS0"
cmd "highscore"
assert "关闭过滤恢复" "d['flat']==$F_HS0"

F_COL0=$(state | python -c "import json,sys; print(json.load(sys.stdin)['flat'])")
cmd "collapse needs-review"
assert "折叠减少可见项" "d['flat']<$F_COL0"
cmd "collapse needs-review"
assert "展开恢复" "d['flat']==$F_COL0"

# 详情关闭后（或无详情覆盖时）：Esc 先清 checked，再清主选中。
cmd "panelclose"; cmd "key down"; cmd "rowctrl 1"
cmd "esc"
assert "Esc 先清 checked" "len(d['selection'])==0 and d['selected'] is not None"
cmd "esc"
assert "Esc 再清主选中" "d['selected'] is None"

echo "=== 结果: $PASS pass / $FAIL fail ==="
[ $FAIL -eq 0 ]
