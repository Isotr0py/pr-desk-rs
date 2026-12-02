import {
  ArrowDown,
  ArrowUp,
  ArrowUpDown,
  ChevronDown,
  ListFilter,
  LoaderCircle,
  RefreshCw,
  Search,
  Sparkles,
  X,
  XCircle,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { Brand } from './components/Brand';
import { DetailPanel } from './components/DetailPanel';
import { ImportDialog } from './components/ImportDialog';
import { InboxPanel } from './components/InboxPanel';
import { InboxPreview } from './components/InboxPreview';
import { Login } from './components/Login';
import { PrTable } from './components/PrTable';
import type { RowSelectionModifiers } from './components/PrTable';
import { SelectionBar } from './components/SelectionBar';
import { CopyProfileDialog, DeletePrsDialog } from './components/SelectionDialogs';
import { ToastStack } from './components/ToastStack';
import { TopBar } from './components/TopBar';
import { defaultSortDirection, filterPrs, groupPrs, HIGH_QUALITY_THRESHOLD, isFlagSet, prId, qualityScore, safeExternalUrl, samePr } from './lib/utils';
import type { GroupMode, SortDirection, SortMode } from './lib/utils';
import { useWorkbench } from './state/useWorkbench';
import type { DetailTab, PrChanges, PrKey, PrRow } from './types';

const SORT_OPTIONS: Array<{ value: SortMode; label: string }> = [
  { value: 'updated', label: 'Recently updated' },
  { value: 'priority', label: 'Priority' },
  { value: 'number', label: 'PR number' },
  { value: 'title', label: 'Title' },
  { value: 'author', label: 'Author' },
  { value: 'assignees', label: 'Assignees' },
  { value: 'turn', label: 'Turn' },
  { value: 'review', label: 'GitHub review' },
  { value: 'ci', label: 'CI status' },
  { value: 'size', label: 'Size' },
  { value: 'changes', label: 'Changed lines' },
  { value: 'importance', label: 'Importance score' },
  { value: 'score', label: 'Quality score' },
];

function typingTarget(target: EventTarget | null): boolean {
  return target instanceof Element && Boolean(target.closest('input, textarea, select, [contenteditable="true"]'));
}

function terminalTarget(target: EventTarget | null): boolean {
  return target instanceof Element && Boolean(target.closest('.kimi-panel'));
}

export default function App() {
  const workbench = useWorkbench();
  const [view, setView] = useState<'prs' | 'inbox'>('prs');
  const [search, setSearch] = useState('');
  const [highScoreOnly, setHighScoreOnly] = useState(false);
  const [groupMode, setGroupMode] = useState<GroupMode>('status');
  const [sortMode, setSortMode] = useState<SortMode>('updated');
  const [sortDirection, setSortDirection] = useState<SortDirection>('desc');
  const [collapsed, setCollapsed] = useState<Set<string>>(new Set());
  const [checked, setChecked] = useState<Set<string>>(new Set());
  const [focusedRow, setFocusedRow] = useState<PrKey | null>(null);
  const [selectionAnchor, setSelectionAnchor] = useState<PrKey | null>(null);
  const [activeTab, setActiveTab] = useState<DetailTab>('overview');
  const [detailFocused, setDetailFocused] = useState(false);
  const [theme, setTheme] = useState<'dark' | 'light'>(() => localStorage.getItem('prdesk-theme') === 'light' ? 'light' : 'dark');
  const [importOpen, setImportOpen] = useState(false);
  const [copyKeys, setCopyKeys] = useState<PrKey[] | null>(null);
  const [deleteRows, setDeleteRows] = useState<PrRow[] | null>(null);
  const searchRef = useRef<HTMLInputElement>(null);

  const filteredRows = useMemo(() => filterPrs(workbench.rows, { search, highScoreOnly }), [highScoreOnly, search, workbench.rows]);
  const groups = useMemo(() => groupPrs(filteredRows, groupMode, sortMode, sortDirection), [filteredRows, groupMode, sortDirection, sortMode]);
  const visibleRows = useMemo(() => groups.filter((group) => !collapsed.has(group.key)).flatMap((group) => group.rows), [collapsed, groups]);
  const selectedRow = workbench.rows.find((row) => samePr(row, workbench.selected));
  const unread = workbench.inbox?.rows.filter((row) => row.unread).length ?? 0;
  const detailStale = Boolean(selectedRow?.head_sha && workbench.detail?.head_sha && selectedRow.head_sha !== workbench.detail.head_sha);
  const selected = workbench.selected;

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    document.documentElement.style.colorScheme = theme;
    localStorage.setItem('prdesk-theme', theme);
  }, [theme]);

  useEffect(() => {
    setChecked(new Set());
    setFocusedRow(null);
    setSelectionAnchor(null);
    setCollapsed(new Set());
    setImportOpen(false);
    setCopyKeys(null);
    setDeleteRows(null);
  }, [workbench.bootstrap?.active_profile, workbench.profileRevision]);

  useEffect(() => {
    setDetailFocused(false);
    if (!workbench.selected) return;
    requestAnimationFrame(() => document.querySelector<HTMLElement>('.detail-panel')?.focus());
  }, [workbench.selected]);

  useEffect(() => {
    const existing = new Set(workbench.rows.map(prId));
    setChecked((current) => {
      const next = new Set([...current].filter((id) => existing.has(id)));
      return next.size === current.size && [...next].every((id) => current.has(id)) ? current : next;
    });
    if (focusedRow && !existing.has(prId(focusedRow))) setFocusedRow(null);
    if (selectionAnchor && !existing.has(prId(selectionAnchor))) setSelectionAnchor(null);
  }, [focusedRow, selectionAnchor, workbench.rows]);

  useEffect(() => {
    if (focusedRow && !filteredRows.some((row) => samePr(row, focusedRow))) setFocusedRow(null);
  }, [filteredRows, focusedRow]);

  function focusPrRow(key: PrKey) {
    setFocusedRow(key);
    requestAnimationFrame(() => {
      const element = Array.from(document.querySelectorAll<HTMLElement>('[data-pr-id]')).find((item) => item.dataset.prId === prId(key));
      element?.focus();
      element?.scrollIntoView?.({ block: 'center' });
    });
  }

  function rowsForKeys(keys: PrKey[]): PrRow[] {
    return keys.map((key) => workbench.rows.find((row) => samePr(row, key))).filter((row): row is PrRow => Boolean(row));
  }

  function effectiveKeys(): PrKey[] {
    if (checked.size) return workbench.rows.filter((row) => checked.has(prId(row))).map(({ repo, number }) => ({ repo, number }));
    const key = focusedRow ?? selected;
    return key ? [key] : [];
  }

  function openKeys(keys: PrKey[]) {
    for (const row of rowsForKeys(keys)) {
      const url = safeExternalUrl(row.url);
      if (url) window.open(url, '_blank', 'noopener,noreferrer');
    }
  }

  async function copyLinks(keys: PrKey[]) {
    const text = rowsForKeys(keys).map((row) => row.url).filter(Boolean).join('\n');
    if (!text) return;
    try {
      await navigator.clipboard.writeText(text);
      workbench.notify('success', `Copied ${keys.length} pull request link${keys.length === 1 ? '' : 's'}`);
    } catch {
      workbench.notify('error', 'Couldn’t copy links', 'Allow clipboard access and try again.');
    }
  }

  async function applyBatch(keys: PrKey[], changes: PrChanges, clear = true) {
    if (await workbench.batchUpdate(keys, changes) && clear) setChecked(new Set());
  }

  function toggleRow(row: PrRow, value: boolean) {
    setFocusedRow(row);
    setSelectionAnchor(row);
    setChecked((current) => {
      const next = new Set(current);
      if (value) next.add(prId(row));
      else next.delete(prId(row));
      return next;
    });
  }

  function toggleGroup(rows: PrRow[], value: boolean) {
    setChecked((current) => {
      const next = new Set(current);
      for (const row of rows) {
        if (value) next.add(prId(row));
        else next.delete(prId(row));
      }
      return next;
    });
  }

  function selectRow(row: PrRow, modifiers: RowSelectionModifiers) {
    if (selected) return;
    setFocusedRow(row);
    if (modifiers.shift) {
      const anchor = selectionAnchor ?? selected ?? row;
      const anchorIndex = visibleRows.findIndex((item) => samePr(item, anchor));
      const rowIndex = visibleRows.findIndex((item) => samePr(item, row));
      const start = Math.min(anchorIndex, rowIndex);
      const end = Math.max(anchorIndex, rowIndex);
      setChecked((current) => {
        if (anchorIndex < 0 || rowIndex < 0) return new Set([prId(row)]);
        const next = new Set(current);
        for (const item of visibleRows.slice(start, end + 1)) next.add(prId(item));
        return next;
      });
      if (!selectionAnchor) setSelectionAnchor(row);
      return;
    }
    if (modifiers.ctrl) {
      setChecked((current) => {
        const next = new Set(current);
        if (!next.size && selected && !samePr(selected, row)) next.add(prId(selected));
        if (next.has(prId(row))) next.delete(prId(row));
        else next.add(prId(row));
        return next;
      });
      setSelectionAnchor(row);
      return;
    }
    setChecked(new Set());
    setSelectionAnchor(row);
    setDetailFocused(false);
    workbench.selectPr(row);
  }

  function closeDetail() {
    const key = selected ?? focusedRow;
    setDetailFocused(false);
    workbench.closeDetail();
    if (key) focusPrRow(key);
  }

  function openPreview(row: Parameters<typeof workbench.selectInboxPreview>[0]) {
    if (workbench.preview) return;
    workbench.selectInboxPreview(row);
    if (row.unread) void workbench.markInboxRead(row);
  }

  function toggleCollapsed(key: string) {
    setCollapsed((current) => {
      const next = new Set(current);
      if (next.has(key)) next.delete(key);
      else next.add(key);
      return next;
    });
  }

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || terminalTarget(event.target)) return;
      if (event.key === 'Escape') {
        if (importOpen || copyKeys || deleteRows) return;
        if (view === 'inbox' && workbench.preview) workbench.closeInboxPreview();
        else if (selected) closeDetail();
        else if (workbench.preview) workbench.closeInboxPreview();
        else if (checked.size) setChecked(new Set());
        else setFocusedRow(null);
        event.preventDefault();
        return;
      }
      if (typingTarget(event.target)) return;
      if (event.key === '/') {
        event.preventDefault();
        if (selected) {
          setDetailFocused(false);
          workbench.closeDetail();
        }
        if (workbench.preview) workbench.closeInboxPreview();
        setView('prs');
        requestAnimationFrame(() => searchRef.current?.focus());
        return;
      }
      if (importOpen || copyKeys || deleteRows) return;
      if ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === 'v') {
        event.preventDefault();
        if (!navigator.clipboard?.readText) {
          workbench.notify('error', 'Couldn’t read the clipboard', 'Allow clipboard access or use Import PR.');
          return;
        }
        void navigator.clipboard.readText().then((text) => {
          if (!text.trim()) workbench.notify('info', 'Clipboard is empty');
          else void workbench.importPr(text.trim());
        }).catch(() => workbench.notify('error', 'Couldn’t read the clipboard', 'Allow clipboard access or use Import PR.'));
        return;
      }
      if (view === 'inbox') {
        if (workbench.preview && event.key.toLowerCase() !== 'o') return;
        if (['ArrowDown', 'ArrowUp', 'PageDown', 'PageUp'].includes(event.key)) {
          const rows = Array.from(document.querySelectorAll<HTMLElement>('.inbox-row'));
          if (!rows.length) return;
          const active = document.activeElement instanceof HTMLElement ? document.activeElement.closest('.inbox-row') : null;
          let index = rows.indexOf(active as HTMLElement);
          if (index < 0 && workbench.preview) index = rows.findIndex((row) => row.getAttribute('aria-selected') === 'true');
          const direction = event.key === 'ArrowDown' || event.key === 'PageDown' ? 1 : -1;
          const delta = event.key.startsWith('Page') ? direction * 10 : direction;
          const next = index < 0 ? delta > 0 ? 0 : rows.length - 1 : Math.max(0, Math.min(rows.length - 1, index + delta));
          event.preventDefault();
          rows[next]?.focus();
          const nextId = rows[next]?.dataset.notificationId;
          if (nextId && workbench.preview && nextId !== String(workbench.preview.row.id)) workbench.closeInboxPreview();
        } else if (event.key.toLowerCase() === 'o' && workbench.preview) {
          const url = safeExternalUrl(workbench.preview.row.url);
          if (url) window.open(url, '_blank', 'noopener,noreferrer');
          event.preventDefault();
        }
        return;
      }
      if (selected) return;
      if (['ArrowDown', 'ArrowUp', 'PageDown', 'PageUp'].includes(event.key)) {
        if (!visibleRows.length) return;
        const current = focusedRow ?? selected;
        const index = visibleRows.findIndex((row) => samePr(row, current));
        const direction = event.key === 'ArrowDown' || event.key === 'PageDown' ? 1 : -1;
        const pageSize = Math.max(1, Math.floor(window.innerHeight / 76) - 2);
        const delta = event.key.startsWith('Page') ? direction * pageSize : direction;
        const next = index < 0 ? delta > 0 ? 0 : visibleRows.length - 1 : Math.max(0, Math.min(visibleRows.length - 1, index + delta));
        event.preventDefault();
        focusPrRow(visibleRows[next]!);
        return;
      }
      const key = event.key.toLowerCase();
      if (key === 'enter' && focusedRow && !(event.target instanceof Element && event.target.closest('button, a'))) {
        event.preventDefault();
        setDetailFocused(false);
        workbench.selectPr(focusedRow);
      } else if (key === 'o') {
        event.preventDefault();
        openKeys(effectiveKeys());
      } else if (key === 'p') {
        const keys = effectiveKeys();
        const targets = rowsForKeys(keys);
        if (!targets.length) return;
        event.preventDefault();
        const pinned = targets.every((row) => isFlagSet(row.pinned));
        if (targets.length === 1) void workbench.updatePr(targets[0]!, { pinned: !pinned });
        else void applyBatch(keys, { pinned: !pinned }, false);
      } else if (['1', '2', '3'].includes(key)) {
        const keys = effectiveKeys();
        if (!keys.length) return;
        event.preventDefault();
        void applyBatch(keys, { priority: Number(key) }, false);
      }
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  });

  if (workbench.session === 'loading') {
    return <main className="loading-screen"><Brand /><LoaderCircle className="spin" size={24} /><p>Opening your review workspace…</p></main>;
  }

  if (workbench.session === 'error') {
    return <main className="loading-screen"><Brand /><XCircle size={28} /><h1>Couldn’t open your workspace</h1><p>{workbench.loginError}</p><button className="button button--primary" onClick={workbench.retrySession}><RefreshCw size={15} /> Try again</button></main>;
  }

  if (workbench.session === 'unauthenticated' || !workbench.bootstrap) {
    return <Login busy={workbench.pending.has('login')} error={workbench.loginError} onLogin={workbench.login} />;
  }

  return (
    <div className={`app-shell ${selected ? 'has-detail' : ''} ${detailFocused ? 'detail-focused' : ''}`}>
      <TopBar
        bootstrap={workbench.bootstrap}
        view={view}
        unread={unread}
        pending={workbench.pending}
        connection={workbench.connection}
        theme={theme}
        onView={setView}
        onOperation={(key) => {
          if (key === 'refresh') void workbench.refresh();
          if (key === 'sync') void workbench.sync();
          if (key === 'sync-assigned') void workbench.syncAssigned();
        }}
        onImport={() => setImportOpen(true)}
        onProfile={(name) => void workbench.setProfile(name)}
        onTheme={() => setTheme((current) => current === 'dark' ? 'light' : 'dark')}
        onLogout={() => void workbench.logout()}
      />
      {view === 'inbox' ? <div className={`inbox-layout ${workbench.preview ? 'has-preview' : ''}`}>
        <div className="inbox-list-shell" inert={workbench.preview ? true : undefined} aria-hidden={workbench.preview ? true : undefined}><InboxPanel inbox={workbench.inbox} loading={workbench.inboxLoading} view={workbench.inboxView} pending={workbench.pending} selectedId={workbench.preview?.row.id} onPreview={openPreview} onOpen={(row) => { const url = safeExternalUrl(row.url); if (url) window.open(url, '_blank', 'noopener,noreferrer'); }} onRefresh={(options) => void workbench.refreshInbox(options)} onRead={(row) => void workbench.markInboxRead(row)} onReadAll={() => void workbench.markAllInboxRead()} onAddReview={(row) => void workbench.addInboxReview(row)} onRetry={() => void workbench.loadInbox()} /></div>
        {workbench.preview && <InboxPreview row={workbench.preview.row} preview={workbench.previewDetail} loading={workbench.previewLoading} error={workbench.previewError} pending={workbench.pending} onClose={workbench.closeInboxPreview} onRefresh={workbench.refreshInboxPreview} onAddReview={(row) => void workbench.addInboxReview(row)} />}
      </div> : (
        <main className="workbench">
          <section className="list-pane" aria-label="Pull request queue" inert={selected ? true : undefined} aria-hidden={selected ? true : undefined}>
            <div className="list-heading"><div><span className="eyebrow">Review queue</span><h1>Pull requests <span>{filteredRows.length}</span></h1></div><div className="list-heading__summary"><Sparkles size={14} /><span>{workbench.rows.filter((row) => (qualityScore(row) ?? 0) >= HIGH_QUALITY_THRESHOLD).length} high quality</span></div></div>
            <div className="filter-toolbar">
              <div className="search-field"><Search size={16} /><input ref={searchRef} type="search" placeholder="Search title, repository, author, assignee…" aria-label="Search pull requests" value={search} onChange={(event) => setSearch(event.target.value)} />{search ? <button className="icon-button" aria-label="Clear search" onClick={() => setSearch('')}><X size={14} /></button> : <kbd>/</kbd>}</div>
              <button className={`filter-button ${highScoreOnly ? 'is-active' : ''}`} onClick={() => setHighScoreOnly((current) => !current)} aria-pressed={highScoreOnly}><Sparkles size={14} /> Quality ≥ {HIGH_QUALITY_THRESHOLD}</button>
            </div>
            <div className="table-controls">
              <div><ListFilter size={14} /><label>Group by<select value={groupMode} onChange={(event) => setGroupMode(event.target.value as GroupMode)}><option value="status">Status</option><option value="repo">Repository</option><option value="priority">Priority</option></select><ChevronDown size={12} /></label></div>
              <div><ArrowUpDown size={14} /><label>Sort<select aria-label="Sort pull requests" value={sortMode} onChange={(event) => { const mode = event.target.value as SortMode; setSortMode(mode); setSortDirection(defaultSortDirection(mode)); }}>{SORT_OPTIONS.map((option) => <option key={option.value} value={option.value}>{option.label}</option>)}</select><ChevronDown size={12} /></label><button className="icon-button sort-direction" aria-label={`Sort ${sortDirection === 'asc' ? 'descending' : 'ascending'}`} title={`Switch to ${sortDirection === 'asc' ? 'descending' : 'ascending'} sort`} onClick={() => setSortDirection((current) => current === 'asc' ? 'desc' : 'asc')}>{sortDirection === 'asc' ? <ArrowUp size={14} /> : <ArrowDown size={14} />}</button></div>
              <span className="table-controls__count">{checked.size ? `${checked.size} selected` : `${workbench.rows.length} total`}</span>
            </div>
            <SelectionBar rows={workbench.rows} checked={checked} selected={selected} activeProfile={workbench.bootstrap.active_profile} pending={workbench.pending} onBatch={(keys, changes) => void applyBatch(keys, changes)} onReview={(keys) => { for (const key of keys) void workbench.reviewPr(key); }} onCopyLinks={(keys) => void copyLinks(keys)} onCopyProfile={setCopyKeys} onDelete={(keys) => setDeleteRows(rowsForKeys(keys))} onOpen={openKeys} onClear={() => setChecked(new Set())} />
            <PrTable groups={groups} selected={selected} focused={focusedRow} checked={checked} loading={workbench.rowsLoading} view={workbench.rowsView} collapsed={collapsed} onToggleCollapsed={toggleCollapsed} onSelect={selectRow} onFocusRow={setFocusedRow} onCheck={toggleRow} onCheckGroup={toggleGroup} onPin={(row) => void workbench.updatePr(row, { pinned: !isFlagSet(row.pinned) })} onBoard={(row) => void workbench.updatePr(row, { on_board: !isFlagSet(row.on_board) })} onReject={(row) => void workbench.updatePr(row, { status: row.status === 'rejected' ? 'pending' : 'rejected' })} onRetry={() => void workbench.loadRows()} />
            <footer className="list-footer"><span><span className={`status-dot status-dot--${workbench.connection === 'connected' ? 'good' : 'warn'}`} />{workbench.connection === 'connected' ? 'Live updates on' : 'Live updates reconnecting'}</span><span>{workbench.bootstrap.sync_enabled ? `v${workbench.bootstrap.version} · ${workbench.bootstrap.repos_count} repositories` : 'Local mode · repository sync disabled'}{workbench.bootstrap.rate_limit !== null ? ` · API ${workbench.bootstrap.rate_limit}` : ''}</span></footer>
          </section>
          {selected && <DetailPanel
            detail={workbench.detail}
            loading={workbench.detailLoading}
            error={workbench.detailError}
            activeTab={activeTab}
            kimiEnabled={workbench.bootstrap.kimi_enabled}
            language={workbench.bootstrap.language}
            theme={theme}
            pending={workbench.pending}
            reviewDraft={workbench.reviewDraft(selected, workbench.detail?.review.run?.id, workbench.detail?.head_sha)}
            reviewError={workbench.reviewError}
            stale={detailStale}
            status={workbench.detail?.status ?? selectedRow?.status ?? 'pending'}
            focused={detailFocused}
            onToggleFocus={() => setDetailFocused((current) => !current)}
            onTab={(tab) => {
              setActiveTab(tab);
              if (tab === 'files' && workbench.detail && !workbench.detail.has_diff) void workbench.refreshPr(selected);
            }}
            onClose={closeDetail}
            onPatch={(changes) => void workbench.updatePr(selected, changes)}
            onRefresh={() => {
              if (workbench.detailError && !workbench.detail) void workbench.loadDetail(selected);
              else void workbench.refreshPr(selected);
            }}
            onReview={() => void workbench.reviewPr(selected)}
            onReviewDraftChange={(draft) => workbench.updateReviewDraft(selected, workbench.detail?.review.run?.id, draft, workbench.detail?.head_sha)}
            onReviewInteraction={(draft) => workbench.sendReviewInteraction(selected, workbench.detail?.review.run?.id, draft, false, workbench.detail?.head_sha)}
            onRetryReviewInteraction={(message) => workbench.retryReviewInteraction(selected, message, workbench.detail?.head_sha)}
          />}
        </main>
      )}
      {importOpen && <ImportDialog busy={workbench.pending.has('import')} onClose={() => setImportOpen(false)} onImport={workbench.importPr} />}
      {copyKeys && <CopyProfileDialog profiles={workbench.bootstrap.profiles} activeProfile={workbench.bootstrap.active_profile} count={copyKeys.length} busy={workbench.pending.has('copy-profile')} onClose={() => setCopyKeys(null)} onCopy={(target) => { const keys = copyKeys; void workbench.copyToProfile(keys, target).then((changed) => { if (changed) { setCopyKeys(null); setChecked(new Set()); } }); }} />}
      {deleteRows && <DeletePrsDialog rows={deleteRows} busy={workbench.pending.has('delete-prs')} onClose={() => setDeleteRows(null)} onDelete={() => { const keys = deleteRows.map(({ repo, number }) => ({ repo, number })); void workbench.deletePrs(keys).then((deleted) => { if (deleted) { setDeleteRows(null); setChecked(new Set()); } }); }} />}
      <ToastStack toasts={workbench.toasts} onDismiss={workbench.dismissToast} />
      <div className="mobile-detail-backdrop" onClick={closeDetail} aria-hidden="true" />
    </div>
  );
}
