import { render, screen } from '@testing-library/react';
import type { Importance, ImportanceFactor } from '../types';
import {
  IMPORTANCE_GROUPS,
  ImportanceOverview,
  groupImportanceFactors,
  importanceSummarySegments,
} from './ImportanceOverview';

function makeFactor(overrides: Partial<ImportanceFactor> = {}): ImportanceFactor {
  return {
    group: 'how_bad',
    label: 'Severity',
    label_key: 'severity_key',
    points: 10,
    max_points: 20,
    evidence: 'Factor evidence',
    rule_evidence: 'Rule evidence',
    ...overrides,
  };
}

function makeImportance(factors: ImportanceFactor[], overrides: Partial<Importance> = {}): Importance {
  return {
    score: 7.2,
    factors,
    method: 'rules',
    version: 'v2',
    updated_at: '2026-12-01T10:00:00Z',
    ...overrides,
  };
}

describe('groupImportanceFactors', () => {
  it('aggregates points, maximums, labels, and evidence in the fixed group order', () => {
    const factors = [
      makeFactor({ group: 'release', label: '', label_key: 'release_key', points: 15, max_points: 20, evidence: 'Release evidence' }),
      makeFactor({ group: 'how_bad', label: '', label_key: 'unused_key', points: 20, max_points: 30, evidence: 'First evidence' }),
      makeFactor({ group: 'how_bad', label: 'Severity', points: 10, max_points: 10, evidence: 'Second evidence' }),
      makeFactor({ group: 'who_it_hits', label: '', label_key: 'audience_key', points: 5, max_points: 5 }),
      makeFactor({ group: 'community', label: '', label_key: '', points: 0, max_points: 0 }),
    ];

    const groups = groupImportanceFactors(factors);
    expect(groups.map((group) => group.group)).toEqual(IMPORTANCE_GROUPS);

    const howBad = groups[0];
    expect(howBad).toMatchObject({ label: 'How bad', points: 30, max_points: 40, colorGroup: 'how_bad' });
    expect(howBad.factors.map((factor) => factor.evidence)).toEqual(['First evidence', 'Second evidence']);
    expect(groups.find((group) => group.group === 'release')?.label).toBe('Release');
    expect(groups.find((group) => group.group === 'community')?.label).toBe('Community');
    expect(groups.find((group) => group.group === 'evidence')?.label).toBe('Evidence');
  });

  it('keeps unknown factors after the known groups with the penalty color fallback', () => {
    const groups = groupImportanceFactors([
      makeFactor({ group: 'mystery', label: 'Unknown signal', points: -10, max_points: 20 }),
    ]);

    const unknown = groups.find((group) => group.group === 'mystery');
    expect(unknown).toMatchObject({ colorGroup: 'penalty', points: -10, max_points: 20 });
    expect(groups.indexOf(unknown!)).toBeGreaterThan(groups.findIndex((group) => group.group === 'penalty'));
  });
});

describe('importanceSummarySegments', () => {
  it('uses a 100-point baseline, adds penalties to units, and omits zero-point groups', () => {
    const groups = groupImportanceFactors([
      makeFactor({ group: 'how_bad', points: 60 }),
      makeFactor({ group: 'who_it_hits', points: 40 }),
      makeFactor({ group: 'release', points: -20 }),
      makeFactor({ group: 'evidence', points: 0 }),
    ]).filter((group) => group.factors.length > 0);

    const segments = importanceSummarySegments(groups);
    expect(segments.map((segment) => segment.group.group)).toEqual(['how_bad', 'who_it_hits', 'release']);
    expect(segments[0].fraction).toBeCloseTo(60 / 120);
    expect(segments[1].fraction).toBeCloseTo(40 / 120);
    expect(segments[2].fraction).toBeCloseTo(20 / 120);
  });

  it('uses the larger positive total as the baseline and leaves unused track space', () => {
    const belowBaseline = groupImportanceFactors([
      makeFactor({ group: 'how_bad', points: 30 }),
      makeFactor({ group: 'who_it_hits', points: 20 }),
    ]).filter((group) => group.factors.length > 0);
    expect(importanceSummarySegments(belowBaseline).map((segment) => segment.fraction)).toEqual([0.3, 0.2]);

    const aboveBaseline = groupImportanceFactors([
      makeFactor({ group: 'how_bad', points: 80 }),
      makeFactor({ group: 'who_it_hits', points: 60 }),
      makeFactor({ group: 'penalty', points: -20 }),
    ]).filter((group) => group.factors.length > 0);
    const segments = importanceSummarySegments(aboveBaseline);
    expect(segments.map((segment) => segment.fraction)).toEqual([0.5, 0.375, 0.125]);
  });
});

describe('ImportanceOverview', () => {
  it('renders aggregated scores, one-decimal values, summary widths, and every group evidence', () => {
    const { container } = render(<ImportanceOverview importance={makeImportance([
      makeFactor({ points: 25, max_points: 40, evidence: 'First group evidence' }),
      makeFactor({ points: -5, max_points: 10, evidence: '', rule_evidence: 'Second group evidence' }),
    ], { score: 7.25 })} />);

    const scoreValue = container.querySelector('.score-value');
    expect(scoreValue).toHaveClass('score-value--medium');
    expect(scoreValue).toHaveTextContent('7.3/10');
    expect(container.querySelector('.score-ring')).not.toBeInTheDocument();
    expect(screen.getByText('Importance')).toBeInTheDocument();
    expect(screen.getByText('2 factors')).toBeInTheDocument();
    expect(screen.getByText('Rules-based scoring · v2')).toBeInTheDocument();

    expect(container.querySelectorAll('.factor')).toHaveLength(1);
    expect(container.querySelector('.factor__top span')).toHaveTextContent('+2.0 / 5.0');
    expect(container.querySelector('.factor__bar span')).toHaveStyle({ width: '40%' });
    expect(screen.getByText('First group evidence')).toBeInTheDocument();
    expect(screen.getByText('Second group evidence')).toBeInTheDocument();

    const segment = screen.getByRole('img', { name: 'How bad: +2.0' });
    expect(segment).toHaveClass('importance-segment', 'importance-segment--how_bad');
    expect(segment).toHaveAttribute('title', 'Rule evidence\nSecond group evidence');
    expect(segment).toHaveStyle({ width: '20%' });
    expect(container.querySelector('.importance-summary__legend')).toHaveTextContent('How bad +2.0');
    expect(container.querySelector('.importance-summary__legend')).toHaveTextContent('= 7.3');
  });

  it('renders negative scores with absolute bar widths and a zero-width empty maximum', () => {
    const { container } = render(<ImportanceOverview importance={makeImportance([
      makeFactor({ group: 'penalty', label: 'Penalty', points: -30, max_points: 40 }),
      makeFactor({ group: 'evidence', label: 'Evidence', points: 15, max_points: 0 }),
    ])} />);

    const penalty = container.querySelector('.factor--penalty');
    const evidence = container.querySelector('.factor--evidence');
    expect(penalty?.querySelector('.factor__top span')).toHaveTextContent('-3.0 / 4.0');
    expect(penalty?.querySelector('.factor__bar span')).toHaveStyle({ width: '75%' });
    expect(evidence?.querySelector('.factor__top span')).toHaveTextContent('+1.5 / 0.0');
    expect(evidence?.querySelector('.factor__bar span')).toHaveStyle({ width: '0%' });
    expect(container.querySelector('.importance-segment--penalty')).toHaveStyle({ width: `${30 / 130 * 100}%` });
    expect(container.querySelector('.importance-segment--evidence')).toHaveStyle({ width: `${15 / 130 * 100}%` });
  });

  it('gives every known group its own color class and falls back to penalty for unknown groups', () => {
    const factors = IMPORTANCE_GROUPS.map((group) => makeFactor({
      group,
      label: group,
      points: 10,
      max_points: 10,
    }));
    const { container, rerender } = render(<ImportanceOverview importance={makeImportance(factors)} />);

    for (const group of IMPORTANCE_GROUPS) {
      expect(container.querySelector(`.factor--${group}`)).toBeInTheDocument();
      expect(container.querySelector(`.importance-segment--${group}`)).toBeInTheDocument();
    }

    rerender(<ImportanceOverview importance={makeImportance([
      makeFactor({ group: 'mystery', label: 'Mystery', points: -10 }),
    ])} />);
    expect(container.querySelector('.factor--penalty')).toBeInTheDocument();
    expect(container.querySelector('.factor--mystery')).not.toBeInTheDocument();
    expect(container.querySelector('.importance-segment--penalty')).toBeInTheDocument();
  });

  it('handles empty and missing importance data without factors or segments', () => {
    const { container, rerender } = render(<ImportanceOverview importance={makeImportance([])} />);

    expect(container.querySelectorAll('.factor')).toHaveLength(0);
    expect(container.querySelectorAll('.importance-segment')).toHaveLength(0);
    expect(screen.getByText('No scoring factors have been recorded for this pull request.')).toBeInTheDocument();
    expect(screen.getByText('0 factors')).toBeInTheDocument();
    expect(container.querySelector('.importance-summary__legend')).toHaveTextContent('= 7.2');

    rerender(<ImportanceOverview importance={undefined} />);
    expect(container.querySelector('.score-value')).toHaveTextContent('—/10');
    expect(container.querySelector('.score-value')).toHaveClass('score-value--missing');
    expect(screen.getByText('Importance scoring is pending')).toBeInTheDocument();
    expect(screen.getByText('Factors will appear when importance scoring completes.')).toBeInTheDocument();
    expect(container.querySelector('.importance-summary__legend')).toBeEmptyDOMElement();
  });
});
