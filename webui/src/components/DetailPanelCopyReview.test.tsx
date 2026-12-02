import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { DetailPanel } from './DetailPanel';
import { makeDetail } from '../test/fixtures';
import type { PrDetail, ReviewMarkdown } from '../types';

const mocks = vi.hoisted(() => ({
  reviewMarkdown: vi.fn(),
  writeText: vi.fn(),
}));

vi.mock('../lib/api', async (importOriginal) => {
  const actual = await importOriginal<typeof import('../lib/api')>();
  return { ...actual, api: { reviewMarkdown: mocks.reviewMarkdown } };
});

function response(overrides: Partial<ReviewMarkdown> = {}): ReviewMarkdown {
  return { repo: 'acme/orbit', number: 42, head_sha: 'review-head', markdown: '## Review', ...overrides };
}

function panel(detail: PrDetail) {
  return <DetailPanel
    detail={detail}
    loading={false}
    error={null}
    activeTab="review"
    kimiEnabled={false}
    language="en"
    theme="dark"
    pending={new Set()}
    reviewDraft={{ text: '', anchor: {} }}
    reviewError={null}
    status="pending"
    focused={false}
    onToggleFocus={vi.fn()}
    onTab={vi.fn()}
    onClose={vi.fn()}
    onPatch={vi.fn()}
    onRefresh={vi.fn()}
    onReview={vi.fn()}
    onReviewDraftChange={vi.fn()}
    onReviewInteraction={vi.fn().mockResolvedValue(true)}
    onRetryReviewInteraction={vi.fn().mockResolvedValue(true)}
  />;
}

function renderCopy(detail: PrDetail) {
  return render(panel(detail));
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((resolver) => {
    resolve = resolver;
  });
  return { promise, resolve };
}

beforeEach(() => {
  mocks.reviewMarkdown.mockReset();
  mocks.writeText.mockReset();
  Object.defineProperty(navigator, 'clipboard', { configurable: true, value: { writeText: mocks.writeText } });
});

describe('DetailPanel review Markdown identity', () => {
  it('copies only a response for the same PR and review head', async () => {
    const base = makeDetail();
    renderCopy(makeDetail({ review: { ...base.review, has: true, head_sha: 'review-head' } }));
    mocks.reviewMarkdown.mockResolvedValue(response());

    fireEvent.click(screen.getByRole('button', { name: 'Copy review as Markdown' }));

    await waitFor(() => expect(mocks.writeText).toHaveBeenCalledWith('## Review'));
  });

  it.each([
    ['repository', { repo: 'acme/other' }],
    ['number', { number: 7 }],
    ['review head', { head_sha: 'another-review-head' }],
  ])('rejects a mismatched %s without writing the clipboard', async (_name, mismatch) => {
    const base = makeDetail();
    renderCopy(makeDetail({ review: { ...base.review, has: true, head_sha: 'review-head' } }));
    mocks.reviewMarkdown.mockResolvedValue(response(mismatch));

    fireEvent.click(screen.getByRole('button', { name: 'Copy review as Markdown' }));

    await waitFor(() => expect(screen.getByRole('alert')).toHaveTextContent('The review changed while it was being copied'));
    expect(mocks.writeText).not.toHaveBeenCalled();
  });

  it('rejects an empty review head instead of copying an unverifiable review', async () => {
    const base = makeDetail();
    renderCopy(makeDetail({ review: { ...base.review, has: true, head_sha: '' } }));
    mocks.reviewMarkdown.mockResolvedValue(response({ head_sha: '' }));

    fireEvent.click(screen.getByRole('button', { name: 'Copy review as Markdown' }));

    await waitFor(() => expect(screen.getByRole('alert')).toBeInTheDocument());
    expect(mocks.writeText).not.toHaveBeenCalled();
  });

  it('invalidates an old copy when a newer review completes on the same PR and review head', async () => {
    const base = makeDetail();
    const original = makeDetail({ review: { ...base.review, has: true, head_sha: 'review-head', reviewed_at: '2026-01-01T00:00:00Z' } });
    const pending = deferred<ReviewMarkdown>();
    const { rerender } = renderCopy(original);
    mocks.reviewMarkdown.mockReturnValue(pending.promise);
    fireEvent.click(screen.getByRole('button', { name: 'Copy review as Markdown' }));
    expect(mocks.reviewMarkdown).toHaveBeenCalledOnce();

    const completed = makeDetail({ review: { ...base.review, has: true, head_sha: 'review-head', reviewed_at: '2026-01-02T00:00:00Z', summary: 'New result' } });
    rerender(panel(completed));
    await act(async () => pending.resolve(response()));

    expect(mocks.writeText).not.toHaveBeenCalled();
  });
});
