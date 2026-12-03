import type { Importance, ImportanceFactor } from '../types';
import { formatMetric, scoreTone } from '../lib/utils';

const MAX_RAW_SCORE = 100;

const IMPORTANCE_GROUPS = [
  'how_bad',
  'release',
  'who_it_hits',
  'evidence',
  'community',
  'pr_signals',
  'penalty',
] as const;

type ImportanceGroupKey = typeof IMPORTANCE_GROUPS[number];

interface ImportanceGroupView {
  group: string;
  colorGroup: ImportanceGroupKey;
  label: string;
  points: number;
  max_points: number;
  factors: ImportanceFactor[];
}

interface ImportanceSummarySegment {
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

function importanceColorGroup(group: string): ImportanceGroupKey {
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

function methodLabel(method: string | undefined): string {
  if (method?.startsWith('llm:')) return 'AI-calibrated';
  if (method?.startsWith('llm_failed')) return 'AI calibration unavailable; using rule fallback';
  return 'Rule-based score';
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
  const rawPoints = actualGroups.reduce((total, group) => total + group.points, 0);
  const scoreNote = rawPoints > MAX_RAW_SCORE
    ? `Raw ${(rawPoints / 10).toFixed(1)} · capped at 10.0`
    : rawPoints < 0 ? `Raw ${(rawPoints / 10).toFixed(1)} · clamped to 0.0` : null;

  return (
    <section className="importance-overview" aria-label="Importance">
      <div className="score-hero">
        <div className={`score-value score-value--${scoreTone(score ?? 0)}`} aria-label={`Importance score ${formattedScore} out of 10`}>
          <strong>{formattedScore}</strong><span>/10 · Importance</span>
        </div>
        <p>{`Repository impact and review order, independent of code quality · ${factors.length} factors`}</p>
      </div>
      {score === null || score === undefined ? (
        <p className="muted importance-pending">Importance pending (refresh GitHub to calculate)</p>
      ) : (
        <section className="detail-section">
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
                <span key={group.group} className={`importance-summary__legend-item importance-summary__legend-item--${group.colorGroup}`}>
                  ● {group.label} {formatSignedPoints(group.points)}
                </span>
              ))}
              <strong>= {formattedScore}</strong>
              {scoreNote && <span className="importance-score-note">{scoreNote}</span>}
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
                    <span>{formatSignedPoints(group.points)}/{(group.max_points / 10).toFixed(1)}</span>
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
      )}
      <span className="method-label">{`${methodLabel(importance?.method)} · scoring ${importance?.version || 'current'}`}</span>
    </section>
  );
}
