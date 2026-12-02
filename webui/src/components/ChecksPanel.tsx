import { CheckCircle2, Clock3, ExternalLink, ListChecks, XCircle } from 'lucide-react';
import type { CheckRun, WorkbenchViewState } from '../types';
import { normalizeCheckState, safeExternalUrl } from '../lib/utils';
import { AsyncSection } from './AsyncSection';

function unknownText(value: unknown, fallback = '—'): string {
  return typeof value === 'string' || typeof value === 'number' ? String(value) : fallback;
}

export function ChecksPanel({ checks, state, onRetry }: { checks: CheckRun[]; state?: WorkbenchViewState; onRetry?: () => void }) {
  if (state?.load === 'error' && state.content === 'empty' && !checks.length) {
    return <section className="detail-section"><div className="section-heading"><h3>Checks</h3><span>0 runs</span></div><AsyncSection state={state} emptyTitle="No checks reported" emptyHint="This pull request does not have any check runs yet." onRetry={onRetry} /></section>;
  }
  return (
    <section className="detail-section">
      <div className="section-heading"><h3>Checks</h3><span>{checks.length} runs</span></div>
      {checks.length ? <div className="checks-list">{checks.map((check, index) => {
        const name = unknownText(check.name ?? check.title, `Check ${index + 1}`);
        const state = normalizeCheckState(check);
        const conclusion = state === 'success' ? 'Passed' : state === 'failure' ? 'Failed' : 'Running';
        const checkUrl = safeExternalUrl(typeof check.details_url === 'string' ? check.details_url : typeof check.url === 'string' ? check.url : undefined);
        return <article className="check-row" key={`${name}-${index}`}><span className={`check-row__icon check-row__icon--${state}`}>{state === 'success' ? <CheckCircle2 size={18} /> : state === 'failure' ? <XCircle size={18} /> : <Clock3 size={18} />}</span><div><strong>{name}</strong><span>{unknownText(check.status, 'Unknown status')} · {conclusion}</span></div>{checkUrl && <a className="icon-button" href={checkUrl} target="_blank" rel="noreferrer" aria-label={`Open ${name} on GitHub`}><ExternalLink size={15} /></a>}</article>;
      })}</div> : <div className="empty-state empty-state--tab"><ListChecks size={28} /><h3>No checks reported</h3><p>This pull request does not have any check runs yet.</p></div>}
    </section>
  );
}
