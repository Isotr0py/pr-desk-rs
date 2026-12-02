import { render, screen } from '@testing-library/react';
import type { Review } from '../types';
import { QualityDimensions } from './QualityDimensions';

const labels = ['Readability', 'Correctness risk', 'Test coverage', 'Security'];

describe('QualityDimensions', () => {
  it('renders array dimensions with a weighted English title and visible labels', () => {
    const dimensions: Review['dimensions'] = [
      ['readability', 9],
      ['correctness_risk', 8],
      ['test_coverage', 7],
      ['security', 6],
    ];
    const { container } = render(<QualityDimensions dimensions={dimensions} language="en" />);

    expect(screen.getByRole('heading', { name: 'Quality dimensions (Readability 20% · Correctness risk 40% · Test coverage 20% · Security 20%)' })).toBeInTheDocument();
    expect(Array.from(container.querySelectorAll('.dimension > span:first-child')).map((label) => label.textContent)).toEqual(labels);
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
    expect(screen.getByText('5.9')).toBeInTheDocument();
  });
});
