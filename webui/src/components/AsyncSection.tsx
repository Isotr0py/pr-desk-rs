import { GitPullRequest, RefreshCw, XCircle } from 'lucide-react';
import type { ReactNode } from 'react';
import type { WorkbenchViewState } from '../types';

export function StateNotices({ state, onRetry }: { state: WorkbenchViewState; onRetry?: () => void }) {
  return (
    <>
      {state.error && state.content !== 'empty' && <div className="inline-error state-notice" role="alert"><span>{state.error.message}</span>{onRetry && <button className="text-button" onClick={onRetry}><RefreshCw size={13} /> Try again</button>}</div>}
      {state.pending && state.content !== 'empty' && <div className="state-banner" role="status"><RefreshCw size={13} className="spin" /> Updating current content…</div>}
      {!state.pending && state.stale && state.content !== 'empty' && !state.error && <div className="state-banner state-banner--stale" role="status">Showing the last available data. Live updates are reconnecting.</div>}
    </>
  );
}

interface AsyncSectionProps {
  state: WorkbenchViewState;
  children?: ReactNode;
  emptyTitle: string;
  emptyHint: string;
  emptyIcon?: ReactNode;
  loading?: ReactNode;
  onRetry?: () => void;
  className?: string;
}

export function AsyncSection({ state, children, emptyTitle, emptyHint, emptyIcon, loading, onRetry, className = '' }: AsyncSectionProps) {
  if (state.content === 'empty') {
    if (state.load === 'loading') {
      return loading ?? <div className="centered-state"><RefreshCw className="spin" size={24} /><p>Loading…</p></div>;
    }
    const failed = state.load === 'error';
    return (
      <div className={`empty-state ${className}`}>
        <span className="empty-state__icon">{failed ? <XCircle size={28} /> : emptyIcon ?? <GitPullRequest size={28} />}</span>
        <h3>{failed ? 'Couldn’t load this content' : emptyTitle}</h3>
        <p>{failed ? state.error?.message : emptyHint}</p>
        {failed && onRetry && <button className="button" onClick={onRetry}><RefreshCw size={15} /> Try again</button>}
      </div>
    );
  }
  return <><StateNotices state={state} onRetry={onRetry} />{children}</>;
}
