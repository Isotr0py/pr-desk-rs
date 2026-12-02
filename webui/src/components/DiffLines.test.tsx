import { render, screen } from '@testing-library/react';
import { DiffLines } from './DiffLines';

describe('DiffLines', () => {
  it('renders original signs once and leaves hunk and metadata gutters blank', () => {
    const { container } = render(<DiffLines lines={[
      { kind: 'meta', text: 'diff --git a/a.ts b/a.ts', number: 0 },
      { kind: 'hunk', text: '@@ -1 +1 @@', number: 0 },
      { kind: 'del', text: '-old', number: 1 },
      { kind: 'add', text: '+new', number: 1 },
    ]} />);

    const added = screen.getByText('+new');
    expect(added).toHaveTextContent('+new');
    expect(added.closest('.diff-line')?.textContent).toBe('1+new');
    expect(screen.getByText('-old').closest('.diff-line')?.textContent).toBe('1-old');
    expect(screen.getByText('@@ -1 +1 @@').closest('.diff-line')?.querySelector('.diff-line__number')).toBeEmptyDOMElement();
    expect(container.querySelectorAll('.diff-line__sign')).toHaveLength(0);
  });
});
