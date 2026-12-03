import {
  ChevronDown,
  Download,
  Github,
  Inbox,
  List,
  LogOut,
  Moon,
  Plus,
  RefreshCw,
  Search,
  Settings,
  Sun,
  UsersRound,
  X,
} from 'lucide-react';
import { useState } from 'react';
import type { RefObject } from 'react';
import type { Bootstrap } from '../types';
import type { ConnectionStatus } from '../lib/events';

interface TopBarProps {
  bootstrap: Bootstrap;
  view: 'prs' | 'inbox';
  unread: number;
  pending: Set<string>;
  connection: ConnectionStatus;
  theme: 'dark' | 'light';
  search: string;
  highScoreOnly: boolean;
  searchRef: RefObject<HTMLInputElement | null>;
  onView: (view: 'prs' | 'inbox') => void;
  onOperation: (key: 'refresh' | 'sync' | 'sync-assigned') => void;
  onImport: () => void;
  onProfile: (name: string) => void;
  onTheme: () => void;
  onLogout: () => void;
  onSearch: (value: string) => void;
  onHighScoreOnly: () => void;
}

export function TopBar(props: TopBarProps) {
  const { bootstrap, view, unread, pending, connection, theme } = props;
  const refreshing = pending.has('refresh') || bootstrap.gh_refreshing;
  const syncing = pending.has('sync') || bootstrap.sync_inflight;
  const assignedSyncing = pending.has('sync-assigned') || bootstrap.assigned_sync_inflight;
  const [settingsOpen, setSettingsOpen] = useState(false);

  return (
    <header className="topbar">
      <div className="topbar__actions">
        <div className="sync-actions" aria-label="Synchronization">
          <button className="button button--subtle" title="Refresh from GitHub" aria-label="Refresh pull request data" onClick={() => props.onOperation('refresh')} disabled={refreshing}>
            <RefreshCw size={13} className={refreshing ? 'spin' : ''} /><span>Refresh</span>
          </button>
          <button className="button button--subtle assigned-sync" title="Sync assigned pull requests" aria-label="Sync assigned pull requests" onClick={() => props.onOperation('sync-assigned')} disabled={assignedSyncing}>
            <UsersRound size={13} className={assignedSyncing ? 'spin' : ''} /><span>Assigned</span>
          </button>
          <button className="button button--subtle sync-button" onClick={() => props.onOperation('sync')} disabled={!bootstrap.sync_enabled || syncing} title={bootstrap.sync_enabled ? 'Sync server' : 'Repository sync is disabled'} aria-label="Sync server">
            <Download size={13} className={syncing ? 'spin' : ''} /><span>Sync</span>
          </button>
        </div>
        <button className="button button--subtle import-button" onClick={props.onImport} title="Import a GitHub pull request URL"><Plus size={13} /> URL</button>
        <span className="toolbar-separator" aria-hidden="true" />
        <div className="search-field">
          <Search size={13} aria-hidden="true" />
          <input ref={props.searchRef} type="search" placeholder="Search PRs…" aria-label="Search pull requests" value={props.search} onChange={(event) => props.onSearch(event.target.value)} />
          {props.search ? <button className="icon-button" aria-label="Clear search" onClick={() => props.onSearch('')}><X size={12} /></button> : <kbd>/</kbd>}
        </div>
        <span className="toolbar-separator" aria-hidden="true" />
        <nav className="primary-nav" aria-label="Workspace">
          <button className={view === 'prs' ? 'is-active' : ''} aria-pressed={view === 'prs'} onClick={() => props.onView('prs')}>
            <List size={13} /> List <span className="nav-count">{bootstrap.total}</span>
          </button>
          <button className={view === 'inbox' ? 'is-active' : ''} aria-pressed={view === 'inbox'} onClick={() => props.onView('inbox')}>
            <Inbox size={13} /> Inbox{unread > 0 && <span className="nav-count">{unread > 99 ? '99+' : unread}</span>}
          </button>
        </nav>
        <span className="toolbar-separator" aria-hidden="true" />
        <label className="profile-picker" title="Active server profile">
          <span className="sr-only">Active profile</span>
          <select value={bootstrap.active_profile} onChange={(event) => props.onProfile(event.target.value)} disabled={pending.has('profile')}>
            {bootstrap.profiles.map((profile) => <option key={profile} value={profile}>{profile === 'local' ? 'Local' : profile}</option>)}
          </select>
          <ChevronDown size={11} aria-hidden="true" />
        </label>
        <span className="toolbar-separator" aria-hidden="true" />
        <button className={`button button--subtle quality-filter ${props.highScoreOnly ? 'is-active' : ''}`} onClick={props.onHighScoreOnly} aria-pressed={props.highScoreOnly} title="Show only quality scores of 8.0 or higher">★≥8</button>
        <span className="toolbar-separator" aria-hidden="true" />
        <button className="icon-button theme-button" aria-label={`Use ${theme === 'dark' ? 'light' : 'dark'} theme`} title={`Use ${theme === 'dark' ? 'light' : 'dark'} theme`} onClick={props.onTheme}>
          {theme === 'dark' ? <Sun size={13} /> : <Moon size={13} />}
        </button>
        <div className="settings-menu">
          <button className="icon-button" aria-label="Settings" title="Settings" aria-expanded={settingsOpen} aria-controls="workspace-settings" onClick={() => setSettingsOpen((current) => !current)}><Settings size={13} /></button>
          {settingsOpen && <div className="settings-menu__content" id="workspace-settings">
            <span className={`connection-pill connection-pill--${connection}`}><span className={`status-dot status-dot--${connection === 'connected' ? 'good' : 'warn'}`} />Live updates: {connection}</span>
            {bootstrap.rate_limit !== null && <span className="rate-limit" title="GitHub API requests remaining"><Github size={12} /> API {bootstrap.rate_limit.toLocaleString()}</span>}
            <button className="button button--subtle" onClick={props.onLogout}><LogOut size={13} /> Log out</button>
          </div>}
        </div>
      </div>
    </header>
  );
}
