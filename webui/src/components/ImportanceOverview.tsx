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

const GROUP_LABELS: Record<ImportanceGroupKey, { en: string; zh: string; key: string }> = {
  how_bad: { en: 'How bad', zh: '缺陷严重度', key: 'importance_group_how_bad' },
  release: { en: 'Release', zh: '发布节奏', key: 'importance_group_release' },
  who_it_hits: { en: 'Who it hits', zh: '影响对象', key: 'importance_group_who_it_hits' },
  evidence: { en: 'Evidence', zh: '证据充分度', key: 'importance_group_evidence' },
  community: { en: 'Community', zh: '社区关注', key: 'importance_group_community' },
  pr_signals: { en: 'PR signals', zh: 'PR 信号', key: 'importance_group_pr_signals' },
  penalty: { en: 'Penalty', zh: '惩罚', key: 'importance_group_penalty' },
};

export function importanceColorGroup(group: string): ImportanceGroupKey {
  return IMPORTANCE_GROUPS.includes(group as ImportanceGroupKey) ? group as ImportanceGroupKey : 'penalty';
}

function groupLabel(group: string, factors: ImportanceFactor[], language: string): string {
  const definition = GROUP_LABELS[group as ImportanceGroupKey];
  if (definition) return language === 'zh' ? definition.zh : definition.en;
  const factor = factors.find((item) => item.label_key.trim()) ?? factors.find((item) => item.label.trim());
  return factor?.label || factor?.label_key || group;
}

export function groupImportanceFactors(factors: readonly ImportanceFactor[] = [], language = 'en'): ImportanceGroupView[] {
  const groupNames: string[] = [...IMPORTANCE_GROUPS];
  for (const factor of factors) {
    if (!groupNames.includes(factor.group)) groupNames.push(factor.group);
  }

  return groupNames.map((group) => {
    const groupFactors = factors.filter((factor) => factor.group === group);
    return {
      group,
      colorGroup: importanceColorGroup(group),
      label: groupLabel(group, groupFactors, language),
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
  if (units <= 0) return [];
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

function methodLabel(method: string): string {
  if (method.startsWith('llm_failed')) return 'LLM unavailable · rules fallback';
  if (method.startsWith('llm:')) return 'LLM calibrated';
  return 'Rules-based scoring';
}

export function ImportanceOverview({ importance, language = 'en' }: { importance: Importance | null | undefined; language?: string }) {
  const score = importance?.score ?? null;
  const formattedScore = formatMetric(score);
  const factors = importance?.factors ?? [];
  const groups = groupImportanceFactors(factors, language);
  const actualGroups = groups.filter((group) => group.factors.length > 0);
  const summarySegments = importanceSummarySegments(actualGroups);
  const rawPoints = actualGroups.reduce((total, group) => total + group.points, 0);
  const note = rawPoints > MAX_RAW_SCORE ? `Raw ${formatSignedPoints(rawPoints)} · capped at 10.0` : rawPoints < 0 ? `Raw ${formatSignedPoints(rawPoints)} · clamped to 0.0` : null;

  return (
    <>
      <section className="score-hero">
        <div className={`score-value ${score === null ? 'score-value--missing' : `score-value--${scoreTone(score)}`}`} aria-label={score === null ? 'Importance score pending' : `Importance score ${formattedScore} out of 10`}>
          <strong>{formattedScore}</strong><span>/10</span>
        </div>
        <div className="score-hero__copy">
          <span className="eyebrow">Importance</span>
          <h3>{score === null ? 'Importance scoring is pending' : 'Review priority'}</h3>
          <p>Calculated from repository context, change size, review state, and activity. This is distinct from review quality.</p>
          <span className="method-label">{methodLabel(importance?.method ?? '')} · {importance?.version || 'current'}</span>
        </div>
      </section>
      <section className="detail-section">
        <div className="section-heading"><h3>Why this score</h3><span>{factors.length} factors</span></div>
        <div className="importance-summary">
          <div className="importance-summary__bar" role="group" aria-label="Importance score breakdown">
            {summarySegments.map(({ group, fraction }) => {
              const accessibleLabel = `${group.label}: ${formatSignedPoints(group.points)}`;
              return <span key={group.group} className={`importance-segment importance-segment--${group.colorGroup}`} style={{ width: `${fraction * 100}%` }} title={group.factors.map((factor) => factor.rule_evidence).filter(Boolean).join('\n') || accessibleLabel} role="img" aria-label={accessibleLabel} />;
            })}
          </div>
          <div className="importance-summary__legend">
            {actualGroups.map((group) => <span key={group.group} className={`importance-summary__legend-item importance-summary__legend-item--${group.colorGroup}`}>{group.label} {formatSignedPoints(group.points)}</span>)}
            {score !== null && <strong>= {formattedScore}</strong>}
            {note && <span className="score-note">{note}</span>}
          </div>
        </div>
        <div className="factor-list">
          {actualGroups.length ? actualGroups.map((group) => {
            const fraction = group.max_points > 0 ? Math.min(100, Math.max(0, Math.abs(group.points) / group.max_points * 100)) : 0;
            return <div className={`factor factor--${group.colorGroup}`} key={group.group}><div className="factor__top"><strong>{group.label}</strong><span>{formatSignedPoints(group.points)} / {(group.max_points / 10).toFixed(1)}</span></div><div className="factor__bar" aria-hidden="true"><span style={{ width: `${fraction}%` }} /></div>{group.factors.map((factor, index) => {
              const evidence = factor.evidence || factor.rule_evidence;
              return evidence ? <p key={`${factor.label_key || factor.label}-${index}`} title={factor.rule_evidence || undefined}>{evidence}</p> : null;
            })}</div>;
          }) : <p className="muted">{score === null ? 'Factors will appear when importance scoring completes.' : 'No scoring factors have been recorded for this pull request.'}</p>}
        </div>
      </section>
    </>
  );
}
