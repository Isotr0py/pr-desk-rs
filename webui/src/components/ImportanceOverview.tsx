import type { Importance, ImportanceFactor } from '../types';
import { formatMetric, scoreTone } from '../lib/utils';

export const MAX_RAW_SCORE = 100;

export const IMPORTANCE_GROUPS = [
  'how_bad',
  'who_it_hits',
  'release',
  'evidence',
  'community',
  'pr_signals',
  'penalty',
] as const;

export type ImportanceGroupKey = typeof IMPORTANCE_GROUPS[number];

export interface ImportanceGroupView {
  group: string;
  colorGroup: ImportanceGroupKey;
  label: string;
  points: number;
  max_points: number;
  factors: ImportanceFactor[];
}

export interface ImportanceSummarySegment {
  group: ImportanceGroupView;
  fraction: number;
}

const ENGLISH_GROUP_LABELS: Record<ImportanceGroupKey, string> = {
  how_bad: 'How bad',
  who_it_hits: 'Who it hits',
  release: 'Release',
  evidence: 'Evidence',
  community: 'Community',
  pr_signals: 'PR signals',
  penalty: 'Penalty',
};

export function importanceColorGroup(group: string): ImportanceGroupKey {
  return IMPORTANCE_GROUPS.includes(group as ImportanceGroupKey) ? group as ImportanceGroupKey : 'penalty';
}

export function groupImportanceFactors(factors: readonly ImportanceFactor[] = []): ImportanceGroupView[] {
  const groupNames: string[] = [...IMPORTANCE_GROUPS];
  for (const factor of factors) {
    if (!groupNames.includes(factor.group)) groupNames.push(factor.group);
  }

  return groupNames.map((group) => {
    const groupFactors = factors.filter((factor) => factor.group === group);
    const label = groupFactors.find((factor) => factor.label.trim())?.label
      || groupFactors.find((factor) => factor.label_key.trim())?.label_key
      || ENGLISH_GROUP_LABELS[group as ImportanceGroupKey]
      || group;

    return {
      group,
      colorGroup: importanceColorGroup(group),
      label,
      points: groupFactors.reduce((total, factor) => total + factor.points, 0),
      max_points: groupFactors.reduce((total, factor) => total + factor.max_points, 0),
      factors: [...groupFactors],
    };
  });
}

export function importanceSummarySegments(groups: readonly ImportanceGroupView[]): ImportanceSummarySegment[] {
  const positive = groups.reduce((total, group) => total + Math.max(group.points, 0), 0);
  const penalty = groups.reduce((total, group) => total + Math.max(-group.points, 0), 0);
  const units = Math.max(positive, MAX_RAW_SCORE) + penalty;

  return groups
    .filter((group) => group.points !== 0)
    .map((group) => ({
      group,
      fraction: Math.abs(group.points) / units,
    }));
}

function formatSignedPoints(points: number): string {
  return `${points > 0 ? '+' : ''}${(points / 10).toFixed(1)}`;
}

interface ImportanceOverviewProps {
  importance: Importance | null | undefined;
}

export function ImportanceOverview({ importance }: ImportanceOverviewProps) {
  const score = importance?.score;
  const formattedScore = formatMetric(score);
  const factors = importance?.factors ?? [];
  const groups = groupImportanceFactors(factors);
  const actualGroups = groups.filter((group) => group.factors.length > 0);
  const summarySegments = importanceSummarySegments(actualGroups);
  const headlineScore = score ?? 0;

  return (
    <>
      <section className="score-hero">
        <div
          className={`score-value score-value--${scoreTone(score ?? 0)}`}
          aria-label={`Importance score ${formattedScore} out of 10`}
        >
          <strong>{formattedScore}</strong>
          <span>/10</span>
        </div>
        <div className="score-hero__copy">
          <span className="eyebrow">Review importance</span>
          <h3>{headlineScore >= 8 ? 'Worth your attention now' : headlineScore >= 5 ? 'A solid review candidate' : 'Review when the queue slows down'}</h3>
          <p>Calculated from repository context, change size, review state, and activity. This is distinct from review quality.</p>
          <span className="method-label">{importance?.method || 'Rules-based scoring'} · {importance?.version || 'current'}</span>
        </div>
      </section>
      <section className="detail-section">
        <div className="section-heading"><h3>Why this score</h3><span>{factors.length} factors</span></div>
        <div className="importance-summary">
          <div className="importance-summary__bar" role="group" aria-label="Importance score breakdown">
            {summarySegments.map(({ group, fraction }) => {
              const accessibleLabel = `${group.label}: ${formatSignedPoints(group.points)}`;
              return (
                <span
                  key={group.group}
                  className={`importance-segment importance-segment--${group.colorGroup}`}
                  style={{ width: `${fraction * 100}%` }}
                  title={accessibleLabel}
                  role="img"
                  aria-label={accessibleLabel}
                />
              );
            })}
          </div>
          <div className="importance-summary__legend">
            {actualGroups.map((group) => (
              <span
                key={group.group}
                className={`importance-summary__legend-item importance-summary__legend-item--${group.colorGroup}`}
              >
                {group.label} {formatSignedPoints(group.points)}
              </span>
            ))}
            {score !== null && score !== undefined && <strong>= {formattedScore}</strong>}
          </div>
        </div>
        <div className="factor-list">
          {actualGroups.length ? actualGroups.map((group) => {
            const fraction = group.max_points > 0
              ? Math.min(100, Math.max(0, Math.abs(group.points) / group.max_points * 100))
              : 0;
            return (
              <div className={`factor factor--${group.colorGroup}`} key={group.group}>
                <div className="factor__top">
                  <strong>{group.label}</strong>
                  <span>{formatSignedPoints(group.points)} / {(group.max_points / 10).toFixed(1)}</span>
                </div>
                <div className="factor__bar" aria-hidden="true"><span style={{ width: `${fraction}%` }} /></div>
                {group.factors.map((factor, index) => {
                  const evidence = factor.evidence || factor.rule_evidence;
                  return evidence ? <p key={`${factor.label_key || factor.label}-${index}`}>{evidence}</p> : null;
                })}
              </div>
            );
          }) : <p className="muted">No scoring factors have been recorded for this pull request.</p>}
        </div>
      </section>
    </>
  );
}
