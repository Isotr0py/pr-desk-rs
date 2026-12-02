import { render, screen } from '@testing-library/react';
import { MarkdownContent } from './MarkdownContent';

describe('MarkdownContent', () => {
  it('renders GFM without injecting raw HTML or unsafe links', () => {
    const { container } = render(<MarkdownContent>{'# Review\n\n- [x] tested\n\n**Safe**\n\n<script>alert(1)</script>\n\n[bad](javascript:alert(1)) [good](https://github.com/acme/orbit)'}</MarkdownContent>);

    expect(screen.getByRole('heading', { name: 'Review' })).toBeInTheDocument();
    expect(screen.getByRole('checkbox')).toBeChecked();
    expect(screen.getByText('Safe')).toBeInTheDocument();
    expect(container.querySelector('script')).not.toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'good' })).toHaveAttribute('href', 'https://github.com/acme/orbit');
    expect(screen.getByText('bad')).not.toHaveAttribute('href');
  });

  it('does not load third-party images without an explicit user action', () => {
    render(<MarkdownContent>{'![tracker](https://example.com/pixel.png)\n\n![local](/api/v1/avatars/user/octocat)'}</MarkdownContent>);

    expect(screen.queryByRole('img', { name: 'tracker' })).not.toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'View image: tracker' })).toHaveAttribute('href', 'https://example.com/pixel.png');
    expect(screen.getByRole('img', { name: 'local' })).toHaveAttribute('src', '/api/v1/avatars/user/octocat');
  });
});
