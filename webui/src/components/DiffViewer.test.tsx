import { render, screen } from '@testing-library/react';
import { DiffViewer } from './DiffViewer';

vi.mock('../lib/api', () => ({
  api: {
    diff: vi.fn().mockResolvedValue({
      path: 'src/example.rs',
      offset: 0,
      limit: 500,
      total: 2,
      head_sha: 'head-1',
      lines: [
        { kind: 'meta', text: 'diff --git a/src/example.rs b/src/example.rs', number: 0 },
        { kind: 'add', text: '+new_line', number: 2 },
      ],
    }),
  },
}));

describe('DiffViewer', () => {
  it('leaves the gutter blank for metadata and shows source line numbers', async () => {
    render(<DiffViewer pr={{ repo: 'acme/orbit', number: 42 }} headSha="head-1" file={{ path: 'src/example.rs', adds: 1, dels: 0 }} fileIndex={0} />);
    const metadata = await screen.findByText('diff --git a/src/example.rs b/src/example.rs');
    expect(metadata.closest('.diff-line')?.querySelector('.diff-line__number')).toHaveTextContent('');
    const addedLine = screen.getByText('+new_line').closest('.diff-line');
    expect(addedLine?.querySelector('.diff-line__number')).toHaveTextContent('2');
    expect(addedLine?.querySelector('.diff-line__sign')).not.toBeInTheDocument();
  });
});
