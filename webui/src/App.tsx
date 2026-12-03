import {
  ArrowUpDown,
  CheckSquare2,
  ChevronDown,
  ListFilter,
  LoaderCircle,
  Search,
  Sparkles,
  X,
} from 'lucide-react';
import { useEffect, useMemo, useRef, useState } from 'react';
import { Brand } from './components/Brand';
import { DetailPanel } from './components/DetailPanel';
import { ImportDialog } from './components/ImportDialog';
import { InboxPanel } from './components/InboxPanel';
import { Login } from './components/Login';
import { PrTable } from './components/PrTable';
import { ToastStack } from './components/ToastStack';
import { TopBar } from './components/TopBar';
import { filterPrs, groupPrs, isFlagSet, PRIORITIES, prId, qualityScore, samePr } from './lib/utils';
import type { GroupMode, SortMode } from './lib/utils';
import { useWorkbench } from './state/useWorkbench';
import type { DetailTab, PrChanges, PrRow } from './types';

export default function App() {
  const workbench = useWorkbench();
  const [view, setView] = useState<'prs' | 'inbox'>('prs');
  const [search, setSearch] = useState('');
  const [highScoreOnly, setHighScoreOnly] = useState(false);
  const [groupMode, setGroupMode] = useState<GroupMode>('status');
  const [sortMode, setSortMode] = useState<SortMode>('updated');
  const [checked, setChecked] = useState<Set<string>>(new Set());
  const [activeTab, setActiveTab] = useState<DetailTab>('overview');
  const [detailFocused, setDetailFocused] = useState(false);
  const [theme, setTheme] = useState<'dark' | 'light'>('dark');
  const [importOpen, setImportOpen] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    document.documentElement.dataset.theme = theme;
    document.documentElement.style.colorScheme = theme;
  }, [theme]);

  useEffect(() => {
    setChecked(new Set());
  }, [workbench.bootstrap?.active_profile, workbench.profileRevision]);

  useEffect(() => {
    setDetailFocused(false);
  }, [workbench.selected]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === '/' && !(event.target instanceof HTMLInputElement) && !(event.target instanceof HTMLTextAreaElement) && !(event.target instanceof HTMLSelectElement)) {
        event.preventDefault();
        setView('prs');
        searchRef.current?.focus();
      }
      if (event.key === 'Escape' && workbench.selected && !importOpen) closeDetail();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, [importOpen, workbench]);

  const filteredRows = useMemo(() => filterPrs(workbench.rows, { search, highScoreOnly }), [highScoreOnly, search, workbench.rows]);
  const groups = useMemo(() => groupPrs(filteredRows, groupMode, sortMode), [filteredRows, groupMode, sortMode]);
  const selectedRow = workbench.rows.find((row) => samePr(row, workbench.selected));
  const unread = workbench.inbox?.rows.filter((row) => row.unread).length ?? 0;
  const detailStale = Boolean(selectedRow?.head_sha && workbench.detail?.head_sha && selectedRow.head_sha !== workbench.detail.head_sha);

  function toggleRow(row: PrRow, value: boolean) {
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

  async function applyBatch(changes: PrChanges) {
    const keys = workbench.rows.filter((row) => checked.has(prId(row))).map((row) => ({ repo: row.repo, number: row.number }));
    if (await workbench.batchUpdate(keys, changes)) setChecked(new Set());
  }

  function closeDetail() {
    setDetailFocused(false);
    workbench.closeDetail();
  }

  if (workbench.session === 'loading') {
    return <main className="loading-screen"><Brand /><LoaderCircle className="spin" size={24} /><p>Opening your review workspace…</p></main>;
  }

  if (workbench.session === 'unauthenticated' || !workbench.bootstrap) {
    return <Login busy={workbench.pending.has('login')} error={workbench.loginError} onLogin={workbench.login} />;
  }

  const selected = workbench.selected;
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
      {view === 'inbox' ? <InboxPanel inbox={workbench.inbox} loading={workbench.inboxLoading} pending={workbench.pending} onRefresh={(options) => void workbench.refreshInbox(options)} onRead={(row) => void workbench.markInboxRead(row)} onReadAll={() => void workbench.markAllInboxRead()} onAddReview={(row) => void workbench.addInboxReview(row)} /> : (
        <main className="workbench">
          <section className="list-pane" aria-label="Pull request queue">
            <div className="list-heading"><div><span className="eyebrow">Review queue</span><h1>Pull requests <span>{filteredRows.length}</span></h1></div><div className="list-heading__summary"><Sparkles size={14} /><span>{workbench.rows.filter((row) => (qualityScore(row) ?? 0) >= 8).length} high quality</span></div></div>
            <div className="filter-toolbar">
              <div className="search-field"><Search size={16} /><input ref={searchRef} type="search" placeholder="Search title, repository, author…" aria-label="Search pull requests" value={search} onChange={(event) => setSearch(event.target.value)} />{search ? <button className="icon-button" aria-label="Clear search" onClick={() => setSearch('')}><X size={14} /></button> : <kbd>/</kbd>}</div>
              <button className={`filter-button ${highScoreOnly ? 'is-active' : ''}`} onClick={() => setHighScoreOnly((current) => !current)} aria-pressed={highScoreOnly}><Sparkles size={14} /> Quality ≥ 8</button>
            </div>
            <div className="table-controls">
              <div><ListFilter size={14} /><label>Group by<select value={groupMode} onChange={(event) => setGroupMode(event.target.value as GroupMode)}><option value="status">Status</option><option value="repo">Repository</option><option value="priority">Priority</option></select><ChevronDown size={12} /></label></div>
              <div><ArrowUpDown size={14} /><label>Sort<select value={sortMode} onChange={(event) => setSortMode(event.target.value as SortMode)}><option value="updated">Recently updated</option><option value="score">Quality score</option><option value="priority">Priority</option><option value="number">PR number</option></select><ChevronDown size={12} /></label></div>
              <span className="table-controls__count">{checked.size ? `${checked.size} selected` : `${workbench.rows.length} total`}</span>
            </div>
            {checked.size > 0 && <div className="batch-bar"><span><CheckSquare2 size={15} /><strong>{checked.size}</strong> selected</span><button className="button button--small" onClick={() => void applyBatch({ on_board: true })} disabled={workbench.pending.has('batch')}>Add to board</button><label><span className="sr-only">Set selected status</span><select value="" onChange={(event) => event.target.value && void applyBatch({ status: event.target.value as PrChanges['status'] })} disabled={workbench.pending.has('batch')}><option value="" disabled>Set status</option><option value="pending">Pending</option><option value="reviewed">Reviewed</option><option value="rejected">Rejected</option></select><ChevronDown size={12} /></label><label><span className="sr-only">Set selected priority</span><select value="" onChange={(event) => event.target.value && void applyBatch({ priority: Number(event.target.value) })} disabled={workbench.pending.has('batch')}><option value="" disabled>Priority</option>{PRIORITIES.map((priority) => <option key={priority} value={priority}>P{priority}</option>)}</select><ChevronDown size={12} /></label><button className="icon-button" aria-label="Clear selected pull requests" onClick={() => setChecked(new Set())}><X size={16} /></button></div>}
            <PrTable groups={groups} selected={selected} checked={checked} loading={workbench.rowsLoading} onSelect={(key) => { setDetailFocused(false); workbench.selectPr(key); }} onCheck={toggleRow} onCheckGroup={toggleGroup} onPin={(row) => void workbench.updatePr(row, { pinned: !isFlagSet(row.pinned) })} />
            <footer className="list-footer"><span><span className={`status-dot status-dot--${workbench.connection === 'connected' ? 'good' : 'warn'}`} />{workbench.connection === 'connected' ? 'Live updates on' : 'Live updates reconnecting'}</span><span>v{workbench.bootstrap.version} · {workbench.bootstrap.repos_count} repositories</span></footer>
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
            stale={detailStale}
            status={selectedRow?.status ?? 'pending'}
            focused={detailFocused}
            onToggleFocus={() => setDetailFocused((current) => !current)}
            onTab={setActiveTab}
            onClose={closeDetail}
            onPatch={(changes) => selected && void workbench.updatePr(selected, changes)}
            onRefresh={() => {
              if (!selected) return;
              if (workbench.detailError && !workbench.detail) void workbench.loadDetail(selected);
              else void workbench.refreshPr(selected);
            }}
            onReview={() => selected && void workbench.reviewPr(selected)}
          />}
        </main>
      )}
      {importOpen && <ImportDialog busy={workbench.pending.has('import')} onClose={() => setImportOpen(false)} onImport={workbench.importPr} />}
      <ToastStack toasts={workbench.toasts} onDismiss={workbench.dismissToast} />
      <div className="mobile-detail-backdrop" onClick={closeDetail} aria-hidden="true" />
    </div>
  );
}
