import { render, screen } from '@testing-library/react';
import type { Review } from '../types';
import { QualityDimensions, qualityDimensionLabel } from './QualityDimensions';

const labels = [
  { key: 'readability', en: 'Readability', zh: '可读性' },
  { key: 'correctness_risk', en: 'Correctness risk', zh: '正确性风险' },
  { key: 'test_coverage', en: 'Test coverage', zh: '测试覆盖' },
  { key: 'security', en: 'Security', zh: '安全' },
];

describe('qualityDimensionLabel', () => {
  it.each(['en', 'zh'])('localizes keys and both language labels to %s', (language) => {
    for (const dimension of labels) {
      for (const label of [dimension.key, dimension.en, dimension.zh]) {
        expect(qualityDimensionLabel(label, language)).toBe(dimension[language as 'en' | 'zh']);
      }
    }
  });

  it('preserves unknown labels', () => {
    expect(qualityDimensionLabel('Custom dimension', 'en')).toBe('Custom dimension');
  });
});

describe('QualityDimensions', () => {
  it('renders array dimensions with weighted English title, score tones, and score-based widths', () => {
    const dimensions: Review['dimensions'] = [
      ['readability', 9],
      ['correctness_risk', 8],
      ['test_coverage', 7],
      ['security', 6],
    ];
    const { container } = render(<QualityDimensions dimensions={dimensions} language="en" />);

    expect(screen.getByRole('heading', { name: 'Quality dimensions (Readability 20% · Correctness risk 40% · Test coverage 20% · Security 20%)' })).toBeInTheDocument();
    expect(Array.from(container.querySelectorAll('.dimension > span:first-child')).map((label) => label.textContent)).toEqual(labels.map((dimension) => dimension.en));
    expect(Array.from(container.querySelectorAll('.dimension')).map((dimension) => dimension.className)).toEqual([
      'dimension dimension--excellent',
      'dimension dimension--high',
      'dimension dimension--medium',
      'dimension dimension--low',
    ]);
    expect(container.querySelector('.dimension--excellent > div > span')).toHaveStyle({ width: '90%' });
  });

  it('renders object dimensions with a Chinese weighted title and preserves unknown labels', () => {
    const dimensions: Review['dimensions'] = [
      { label: 'Readability', score: 8 },
      { label: '正确性风险', score: 7 },
      { label: 'test_coverage', score: 6 },
      { label: 'Custom dimension', score: 5.9 },
    ];
    const { container } = render(<QualityDimensions dimensions={dimensions} language="zh" />);

    expect(screen.getByRole('heading', { name: '质量分项（可读性 20% · 正确性风险 40% · 测试覆盖 20% · 安全 20%）' })).toBeInTheDocument();
    expect(Array.from(container.querySelectorAll('.dimension > span:first-child')).map((label) => label.textContent)).toEqual(['可读性', '正确性风险', '测试覆盖', 'Custom dimension']);
    expect(container.querySelector('.dimension--poor')).toHaveTextContent('5.9');
  });

  it('clamps zero, maximum, out-of-range, and non-finite bar widths', () => {
    const values = [0, 10, -1, 11, Number.NaN, Number.POSITIVE_INFINITY, Number.NEGATIVE_INFINITY];
    const dimensions: Review['dimensions'] = values.map((value, index) => [`dimension-${index}`, value]);
    const { container } = render(<QualityDimensions dimensions={dimensions} language="en" />);

    const bars = container.querySelectorAll('.dimension > div > span');
    expect(Array.from(bars).map((bar) => (bar as HTMLElement).style.width)).toEqual(['0%', '100%', '0%', '100%', '0%', '0%', '0%']);
  });
});
