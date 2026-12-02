import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { makeDetail, makeRichReview } from '../test/fixtures';
import type { Review, ReviewComposerDraft } from '../types';
import { ReviewDiscussion } from './ReviewDiscussion';

function discussion(review: Review, draft: ReviewComposerDraft, overrides: Partial<Parameters<typeof ReviewDiscussion>[0]> = {}) {
  return <ReviewDiscussion
    review={review}
    draft={draft}
    pending={false}
    running={false}
    error={null}
    onDraftChange={vi.fn()}
    onSubmit={vi.fn().mockResolvedValue(true)}
    onRetry={vi.fn().mockResolvedValue(true)}
    onRun={vi.fn()}
    {...overrides}
  />;
}

describe('ReviewDiscussion', () => {
  it('starts a review from natural-language requirements with Ctrl/Cmd+Enter', async () => {
    const onSubmit = vi.fn().mockResolvedValue(true);
    const draft = { text: 'Focus on authorization and regression coverage', anchor: {} };
    render(discussion(makeDetail().review, draft, { onSubmit }));
    const input = screen.getByRole('textbox', { name: 'Review requirements' });

    fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
    await waitFor(() => expect(onSubmit).toHaveBeenCalledWith(draft));
    expect(screen.getByRole('button', { name: 'Start with requirements' })).toBeEnabled();
  });

  it('continues the same run and attaches findings and hunks to the isolated draft', async () => {
    const onSubmit = vi.fn().mockResolvedValue(true);
    const onDraftChange = vi.fn();
    const review = makeRichReview({ stale: false, read_only: false, run: { ...makeRichReview().run!, status: 'complete' } });
    const draft = { text: 'Challenge this finding', anchor: { finding_id: 'finding-cache-invalidation', hunk_id: 'h0001' }, clientId: 'web-1' };
    render(discussion(review, draft, { onSubmit, onDraftChange }));

    fireEvent.keyDown(screen.getByRole('textbox', { name: 'Continuous feedback' }), { key: 'Enter', metaKey: true });
    await waitFor(() => expect(onSubmit).toHaveBeenCalledWith(draft));
    fireEvent.click(screen.getByRole('button', { name: 'Remove discussion anchor' }));
    expect(onDraftChange).toHaveBeenLastCalledWith({ ...draft, anchor: {}, clientId: undefined });
    expect(screen.getByText('The refresh can overwrite a newer invalidation. Add a regression test around completion ordering.')).toBeInTheDocument();
  });

  it('shows pending and failed messages and retries the original interaction', () => {
    const onRetry = vi.fn().mockResolvedValue(true);
    const review = makeRichReview({ stale: false, read_only: false });
    const user = { ...review.discussion![0]!, status: 'failed', error: 'Upstream timed out' };
    const pending = { ...review.discussion![0]!, id: 3, client_id: 'pending-request', content: 'Pending follow-up', status: 'queued', error: null };
    const { rerender } = render(discussion({ ...review, discussion: [user, pending] }, { text: '', anchor: {} }, { onRetry }));

    expect(screen.getByText('Queued')).toBeInTheDocument();
    expect(screen.getByText('Failed')).toBeInTheDocument();
    expect(screen.getByText('Upstream timed out')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Retry' })).toBeDisabled();
    expect(onRetry).not.toHaveBeenCalled();
    rerender(discussion({ ...review, discussion: [user] }, { text: '', anchor: {} }, { onRetry }));
    fireEvent.click(screen.getByRole('button', { name: 'Retry' }));
    expect(onRetry).toHaveBeenCalledWith(user);
  });

  it('clears an anchor with a non-submit button', () => {
    const onSubmit = vi.fn().mockResolvedValue(true);
    const onDraftChange = vi.fn();
    const review = makeRichReview({ stale: false, read_only: false, run: { ...makeRichReview().run!, status: 'complete' } });
    const draft = { text: 'Question', anchor: { finding_id: 'finding-cache-invalidation', hunk_id: 'h0001' } };
    render(discussion(review, draft, { onSubmit, onDraftChange }));
    const clear = screen.getByRole('button', { name: 'Remove discussion anchor' });

    expect(clear).toHaveAttribute('type', 'button');
    fireEvent.click(clear);
    expect(onDraftChange).toHaveBeenCalledWith({ ...draft, anchor: {}, clientId: undefined });
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it('blocks discussion and response hunk anchors for a previous report from the same snapshot', () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const run = { ...previous.run!, id: 'review-run-new', status: 'complete', phase: 'complete' };
    const onSubmit = vi.fn().mockResolvedValue(true);
    render(discussion({ ...previous, run }, { text: 'Must not send', anchor: {} }, { onSubmit }));

    expect(screen.queryByRole('button', { name: /Discuss hunk/ })).not.toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Send feedback' })).toBeDisabled();
    fireEvent.keyDown(screen.getByRole('textbox', { name: 'Continuous feedback' }), { key: 'Enter', ctrlKey: true });
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it('reads partial discussion status from the response payload', () => {
    const review = makeRichReview({ stale: false, read_only: false });
    const assistant = { ...review.discussion![1]!, status: 'complete', response: { ...review.discussion![1]!.response!, status: 'partial' } };
    render(discussion({ ...review, discussion: [assistant] }, { text: '', anchor: {} }));

    expect(screen.getByText('Partial response')).toBeInTheDocument();
  });

  it('prioritizes outer running state over a completed run when submitting feedback', () => {
    const previous = makeRichReview({ stale: false, read_only: false });
    const review = { ...previous, run: { ...previous.run!, status: 'complete', phase: 'complete' } };
    const onSubmit = vi.fn().mockResolvedValue(true);
    render(discussion(review, { text: 'Do not duplicate', anchor: {} }, { running: true, onSubmit }));
    const input = screen.getByRole('textbox', { name: 'Continuous feedback' });

    expect(screen.getByRole('button', { name: 'Agents are working…' })).toBeDisabled();
    fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
    expect(onSubmit).not.toHaveBeenCalled();
  });

  it('keeps drafts editable but disables duplicate submission while agents work', () => {
    const onSubmit = vi.fn().mockResolvedValue(true);
    render(discussion(makeDetail({ review_status: 'running' }).review, { text: 'Keep this draft', anchor: {} }, { running: true, onSubmit }));
    const input = screen.getByRole('textbox', { name: 'Review requirements' });

    expect(input).toBeEnabled();
    expect(input).toHaveValue('Keep this draft');
    expect(screen.getByRole('button', { name: 'Agents are working…' })).toBeDisabled();
    fireEvent.keyDown(input, { key: 'Enter', ctrlKey: true });
    expect(onSubmit).not.toHaveBeenCalled();
  });
});
