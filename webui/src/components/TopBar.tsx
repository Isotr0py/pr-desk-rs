import {
  Bell,
  ChevronDown,
  Download,
  Github,
  Inbox,
  ListFilter,
  LogOut,
  Moon,
  Plus,
  RefreshCw,
  Sun,
  UsersRound,
} from 'lucide-react';
import type { Bootstrap } from '../types';
import type { ConnectionStatus } from '../lib/events';
import { Brand } from './Brand';

interface TopBarProps {
  bootstrap: Bootstrap;
  view: 'prs' | 'inbox';
  unread: number;
  pending: Set<string>;
  connection: ConnectionStatus;
  theme: 'dark' | 'light';
  onView: (view: 'prs' | 'inbox') => void;
  onOperation: (key: 'refresh' | 'sync' | 'sync-assigned') => void;
  onImport: () => void;
  onProfile: (name: string) => void;
  onTheme: () => void;
  onLogout: () => void;
}

export function TopBar(props: TopBarProps) {
  const { bootstrap, view, unread, pending, connection, theme } = props;
  const refreshing = pending.has('refresh') || bootstrap.gh_refreshing;
  const syncing = pending.has('sync') || bootstrap.sync_inflight;
  const assignedSyncing = pending.has('sync-assigned') || bootstrap.assigned_sync_inflight;
  return (
    <header className="topbar">
      <div className="topbar__brand"><Brand /></div>
      <nav className="primary-nav" aria-label="Workspace">
        <button className={view === 'prs' ? 'is-active' : ''} onClick={() => props.onView('prs')}>
          <ListFilter size={16} /> Pull requests
          <span className="nav-count">{bootstrap.total}</span>
        </button>
        <button className={view === 'inbox' ? 'is-active' : ''} onClick={() => props.onView('inbox')}>
          <Inbox size={16} /> Inbox
          {unread > 0 && <span className="nav-count nav-count--accent">{unread > 99 ? '99+' : unread}</span>}
        </button>
      </nav>
      <div className="topbar__actions">
        <span className={`connection-pill connection-pill--${connection}`} title={`Live updates: ${connection}`} role="status">
          <span className="status-dot" /> <span className="connection-label">{connection === 'connected' ? 'Live' : connection}</span>
        </span>
        <div className="sync-actions" aria-label="Synchronization">
          <button className="icon-button" title="Refresh pull request data" aria-label="Refresh pull request data" onClick={() => props.onOperation('refresh')} disabled={refreshing}>
            <RefreshCw size={16} className={refreshing ? 'spin' : ''} />
          </button>
          <button className="button button--subtle sync-button" onClick={() => props.onOperation('sync')} disabled={!bootstrap.sync_enabled || syncing} title={bootstrap.sync_enabled ? 'Sync configured repositories' : 'Repository sync is disabled'}>
            <Download size={15} className={syncing ? 'spin' : ''} /> {syncing ? 'Syncing…' : 'Sync'}
          </button>
          <button className="icon-button assigned-sync" title="Sync assigned pull requests" aria-label="Sync assigned pull requests" onClick={() => props.onOperation('sync-assigned')} disabled={assignedSyncing}>
            <UsersRound size={16} className={assignedSyncing ? 'spin' : ''} />
          </button>
        </div>
        <button className="button button--primary import-button" aria-label="Import PR" onClick={props.onImport}><Plus size={16} /> Import PR</button>
        <div className="topbar__secondary">
          {bootstrap.rate_limit !== null && <span className="rate-limit" title="GitHub API requests remaining"><Github size={14} /> {bootstrap.rate_limit.toLocaleString()}</span>}
          <label className="profile-picker" title="Active server profile">
            <span className="sr-only">Active profile</span>
            <select value={bootstrap.active_profile} onChange={(event) => props.onProfile(event.target.value)} disabled={pending.has('profile')}>
              {bootstrap.profiles.map((profile) => <option key={profile} value={profile}>{profile === 'local' ? 'Local' : profile}</option>)}
            </select>
            <ChevronDown size={13} aria-hidden="true" />
          </label>
          <button className="icon-button" aria-label={`Use ${theme === 'dark' ? 'light' : 'dark'} theme`} title={`Use ${theme === 'dark' ? 'light' : 'dark'} theme`} onClick={props.onTheme}>
            {theme === 'dark' ? <Sun size={16} /> : <Moon size={16} />}
          </button>
          <button className="icon-button" aria-label="Log out" title="Log out" onClick={props.onLogout}><LogOut size={16} /></button>
        </div>
      </div>
      <button className="mobile-inbox icon-button" aria-label="Open inbox" onClick={() => props.onView(view === 'inbox' ? 'prs' : 'inbox')}>
        <Bell size={18} />{unread > 0 && <span className="notification-dot" />}
      </button>
    </header>
  );
}
