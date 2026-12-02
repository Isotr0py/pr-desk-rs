import { Bot, CheckCircle2, CircleDashed, RefreshCw, XCircle } from 'lucide-react';
import type { ReviewRoleResult, ReviewRunSummary } from '../types';
import { formatDateTime } from '../lib/utils';

interface ReviewActivityProps {
  run?: ReviewRunSummary | null;
  activity?: ReviewRoleResult[];
  status?: string;
  progress?: string;
  startedAt?: string | null;
  pending?: boolean;
}

const phaseLabels: Record<string, string> = {
  queued: 'Review queued',
  planning: 'Planning',
  wave_1: 'Experts reviewing',
  wave_2: 'Additional experts reviewing',
  validating: 'Summarizing and validating',
  summarizing: 'Summarizing and validating',
  discussion_route: 'Routing feedback',
  discussion: 'Discussing with experts',
  complete: 'Review complete',
  failed: 'Review failed',
  interrupted: 'Review interrupted',
};

function statusLabel(status: string): string {
  if (status === 'completed' || status === 'complete' || status === 'done') return 'Completed';
  if (status === 'partial') return 'Partial result';
  if (status === 'invalid_references') return 'Invalid references';
  if (status === 'failed') return 'Failed';
  if (status === 'skipped') return 'Skipped';
  if (status === 'queued') return 'Queued';
  if (status === 'running') return 'Running';
  return status.replaceAll('_', ' ');
}

function ActivityIcon({ status, active }: { status: string; active: boolean }) {
  if (active) return <RefreshCw className="spin" size={16} />;
  if (status === 'failed' || status === 'invalid_references') return <XCircle size={16} />;
  if (status === 'complete' || status === 'completed') return <CheckCircle2 size={16} />;
  return <CircleDashed size={16} />;
}

export function ReviewActivity({ run, activity = [], status = '', progress = '', startedAt, pending = false }: ReviewActivityProps) {
  const outerActive = status === 'queued' || status === 'running';
  const effectiveStatus = outerActive ? status : run?.status ?? (pending ? 'queued' : status);
  const active = outerActive || pending || effectiveStatus === 'queued' || effectiveStatus === 'running';
  const phase = outerActive ? status : run?.status === 'complete' && active ? 'discussion' : run?.phase ?? effectiveStatus;
  const currentAgent = run?.agent_id ?? (phase.includes('discussion') || phase === 'planning' ? 'coordinator' : 'agent team');
  const started = run?.started_at ?? startedAt;
  const description = progress || run?.error || 'Waiting for review activity';

  return (
    <section className={`review-activity review-activity--${effectiveStatus || 'idle'}`} aria-label="Agent activity" aria-live="polite">
      <div className="section-heading"><h3><Bot size={16} /> Agent activity</h3>{effectiveStatus && <span className={`review-status review-status--${effectiveStatus}`}><ActivityIcon status={effectiveStatus} active={active} />{statusLabel(effectiveStatus)}</span>}</div>
      {!run && !effectiveStatus && !progress ? <p className="muted">Agent assignments and live progress will appear here.</p> : <>
        <div className="review-activity__current">
          <ActivityIcon status={effectiveStatus} active={active} />
          <div><strong>{phaseLabels[phase] ?? statusLabel(phase || effectiveStatus)}</strong><p>{description || 'Waiting for the next agent update.'}</p><span>{currentAgent}{run ? ` · ${run.id}` : ''}{started ? ` · Started ${formatDateTime(started)}` : ''}</span></div>
        </div>
        {run?.error && progress && <p className="inline-error" role="alert">{run.error}</p>}
        {activity.length > 0 && <ol className="review-activity__list">{activity.map((item) => {
          const itemActive = item.status === 'queued' || item.status === 'running';
          return <li key={`${item.run_id}-${item.agent_id}`} className={`review-activity__item review-activity__item--${item.status}`}>
            <ActivityIcon status={item.status} active={itemActive} />
            <div><div className="review-activity__item-heading"><strong>{item.role}</strong><code>{item.agent_id}</code><span>Wave {item.wave}</span><span className={`review-status review-status--${item.status}`}>{statusLabel(item.status)}</span></div><p>{item.summary || item.focus || phaseLabels[run?.phase ?? ''] || 'Waiting for this agent’s result.'}</p><footer><span>{item.hunk_ids.length} verified hunks</span>{item.focus && item.summary && <span>{item.focus}</span>}</footer>{item.error && <p className="inline-error">{item.error}</p>}</div>
          </li>;
        })}</ol>}
      </>}
    </section>
  );
}
