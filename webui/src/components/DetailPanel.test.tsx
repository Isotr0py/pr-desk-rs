import type { ComponentProps } from 'react';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { makeDetail } from '../test/fixtures';
import type { DetailTab, PrDetail } from '../types';
import { buildReviewMarkdown, DetailPanel } from './DetailPanel';
import detailCss from './detail.css?raw';

vi.mock('../lib/api', () => ({
  api: {
    diff: vi.fn().mockResolvedValue({
      path: 'src/example.rs',
      offset: 0,
      limit: 500,
      total: 1,
      head_sha: 'head-1',
      lines: [{ kind: 'add', text: '+new_line', number: 2 }],
    }),
  },
}));

type DetailPanelProps = ComponentProps<typeof DetailPanel>;

function detailPanel(
  detail: PrDetail,
  activeTab: DetailTab = 'overview',
  language = 'en',
  overrides: Partial<DetailPanelProps> = {},
) {
  return <DetailPanel
    detail={detail}
    loading={false}
    error={null}
    activeTab={activeTab}
    kimiEnabled={false}
    language={language}
    theme="dark"
    pending={new Set()}
    status="pending"
    focused={false}
    onToggleFocus={vi.fn()}
    onTab={vi.fn()}
    onClose={vi.fn()}
    onPatch={vi.fn()}
    onRefresh={vi.fn()}
    onReview={vi.fn()}
    {...overrides}
  />;
}

function renderDetail(
  detail: PrDetail,
  activeTab: DetailTab = 'overview',
  overrides: Partial<DetailPanelProps> = {},
) {
  return render(detailPanel(detail, activeTab, 'en', overrides));
}

describe('DetailPanel overlay sizing', () => {
  it('caps viewports up to 1200px at 860px and uses an uncapped proportional width above 1200px', () => {
    const defaultRule = detailCss.match(/\.detail-overlay__dialog\s*\{(?<body>[^}]*)\}/)?.groups?.body;
    const smallViewportRule = detailCss.match(/@media \(max-width: 1200px\)\s*\{\s*\.detail-overlay__dialog\s*\{(?<body>[^}]*)\}/)?.groups?.body;

    expect(defaultRule).toContain('width: 80vw;');
    expect(defaultRule).not.toContain('max-width');
    expect(smallViewportRule).toContain('width: min(calc(100vw - 16px), 860px);');
    expect(smallViewportRule).not.toContain('max-width');
  });

  it('fills the full viewport height without vertical overlay padding', () => {
    const overlayRule = detailCss.match(/\.detail-overlay\s*\{(?<body>[^}]*)\}/)?.groups?.body;

    expect(overlayRule).toContain('inset: 0;');
    expect(overlayRule).not.toMatch(/padding(?:-top|-bottom)?:/);
  });
});

describe('DetailPanel compact Desktop alignment', () => {
  it('shows Desktop tabs, pull request state, CI, and the GitHub link', () => {
    renderDetail(makeDetail());

    for (const label of ['Importance', 'Quality', 'Conversation', 'Checks', 'Files', 'Kimi session']) {
      expect(screen.getByRole('button', { name: label })).toBeInTheDocument();
    }
    expect(screen.getByText('open')).toHaveClass('detail-state--open');
    expect(screen.getByText('CI passed')).toHaveClass('detail-ci--success');
    expect(screen.getByRole('link', { name: 'GitHub' })).toHaveAttribute('href', 'https://github.com/acme/orbit/pull/42');
  });

  it('keeps pin, board, priority, workflow status, and pre-review actions on the existing callbacks', () => {
    const onPatch = vi.fn();
    const onReview = vi.fn();
    renderDetail(makeDetail(), 'overview', { onPatch, onReview });

    fireEvent.click(screen.getByRole('button', { name: 'Pin' }));
    expect(onPatch).toHaveBeenLastCalledWith({ pinned: true });
    fireEvent.click(screen.getByRole('button', { name: 'Add to board' }));
    expect(onPatch).toHaveBeenLastCalledWith({ on_board: true });
    fireEvent.change(screen.getByLabelText('Priority'), { target: { value: '1' } });
    expect(onPatch).toHaveBeenLastCalledWith({ priority: 1 });
    fireEvent.change(screen.getByLabelText('Status'), { target: { value: 'reviewed' } });
    expect(onPatch).toHaveBeenLastCalledWith({ status: 'reviewed' });
    fireEvent.click(screen.getByRole('button', { name: 'Start pre-review' }));
    expect(onReview).toHaveBeenCalledOnce();
  });

  it('copies the existing pre-review report as Markdown', async () => {
    const base = makeDetail();
    const detail = makeDetail({
      review: {
        ...base.review,
        has: true,
        score: 8,
        size_line: 'M (+10/-2, 1 file)',
        dimensions: [['readability', 8]],
        summary: 'Looks good',
        flagged: ['src/lib.rs — Needs validation'],
        comments: [{ severity: 'high', category: 'bug', location: 'src/lib.rs:10-12', content: 'Guard empty input' }],
      },
    });
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText } });
    renderDetail(detail);

    fireEvent.click(screen.getByRole('button', { name: 'Copy review as Markdown' }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(buildReviewMarkdown(detail)));
    const markdown = writeText.mock.calls[0][0] as string;
    expect(markdown).toContain('## Review: acme/orbit#42');
    expect(markdown).toContain('**Score: 8.0/10** · M (+10/-2, 1 file)');
    expect(markdown).toContain('- readability: 8');
    expect(markdown).toContain('### Summary\n\nLooks good');
    expect(markdown).toContain('- `src/lib.rs` — Needs validation');
    expect(markdown).toContain('- **[high]** `src/lib.rs:10-12`: Guard empty input');
    expect(screen.getByRole('status')).toHaveTextContent('Copied');
  });
});

describe('DetailPanel checks and files', () => {
  it('shows normalized check states', () => {
    renderDetail(makeDetail({
      checks: [
        { name: 'unit', status: 'completed', conclusion: 'success' },
        { name: 'integration', status: 'completed', conclusion: 'failure' },
        { name: 'long-running-check', status: 'in_progress', conclusion: undefined },
      ],
    }), 'checks');

    expect(screen.getByText('Passed')).toBeInTheDocument();
    expect(screen.getByText('Failed')).toBeInTheDocument();
    expect(screen.getByText('Running')).toBeInTheDocument();
    expect(screen.getByText('long-running-check')).toBeInTheDocument();
  });

  it('expands a diff inside its file entry using the existing diff API', async () => {
    const { container } = renderDetail(makeDetail({
      has_diff: true,
      files: [{ path: 'src/example.rs', adds: 1, dels: 0 }],
    }), 'files');

    fireEvent.click(screen.getByRole('button', { name: /src\/example\.rs/ }));
    expect(await screen.findByText('+new_line')).toBeInTheDocument();
    expect(container.querySelector('.file-entry .diff-viewer')).toHaveAttribute('id', 'diff-file-0');
    expect(screen.getByRole('button', { name: /src\/example\.rs/ })).toHaveAttribute('aria-expanded', 'true');
  });
});

describe('DetailPanel conversation avatars', () => {
  it('keeps a fallback for missing authors', () => {
    const { container } = renderDetail(makeDetail({
      convo: [{ kind: 'comment', author: '', time: '2026-12-01T12:00:00Z', text: 'Anonymous comment' }],
    }), 'conversation');

    expect(screen.getByText('Unknown author')).toBeInTheDocument();
    expect(container.querySelector('.conversation-item .avatar')).not.toBeInTheDocument();
    expect(container.querySelector('.conversation-avatar')).toHaveTextContent('??');
  });
});

describe('DetailPanel importance overview', () => {
  it('passes importance scoring without duplicating the quality report', () => {
    const base = makeDetail();
    const { container } = renderDetail(makeDetail({
      importance: {
        score: 8.25,
        method: 'rules',
        version: 'v3',
        updated_at: '2026-12-01T10:00:00Z',
        factors: [],
      },
      review: { ...base.review, has: true, summary: 'Latest review summary' },
    }));

    expect(container.querySelector('.score-value')).toHaveTextContent('8.3/10 · Importance');
    expect(screen.queryByText('Latest review summary')).not.toBeInTheDocument();
  });
});

describe('DetailPanel review quality', () => {
  it('preserves the pre-review score, dimensions, summary, flags, and line comments', () => {
    const base = makeDetail();
    render(detailPanel(makeDetail({
      review: {
        ...base.review,
        has: true,
        score: 9,
        dimensions: [{ label: 'Readability', score: 9 }],
        summary: 'Pre-review summary',
        flagged: ['src/lib.rs — Check this path'],
        comments: [{ severity: 'medium', category: 'test', location: 'src/lib.rs:4', content: 'Add a regression test' }],
      },
    }), 'review', 'zh'));

    expect(screen.getByText('9.0')).toBeInTheDocument();
    expect(screen.getByRole('heading', { name: '质量分项（可读性 20% · 正确性风险 40% · 测试覆盖 20% · 安全 20%）' })).toBeInTheDocument();
    expect(screen.getByText('Pre-review summary')).toBeInTheDocument();
    expect(screen.getByText('src/lib.rs — Check this path')).toBeInTheDocument();
    expect(screen.getByText('src/lib.rs:4')).toBeInTheDocument();
    expect(screen.getByText('Add a regression test')).toBeInTheDocument();
  });

  it('shows every streamed review line in a live log', () => {
    renderDetail(makeDetail({
      review_status: 'running',
      review_progress: 'OCR second',
      review_log: ['OCR first', 'OCR second'],
    }), 'review');

    const log = screen.getByRole('log', { name: 'Review live output' });
    expect(log).toHaveTextContent('OCR first');
    expect(log).toHaveTextContent('OCR second');
  });
});
