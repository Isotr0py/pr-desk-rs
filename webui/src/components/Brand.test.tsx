import { render } from '@testing-library/react';
import { Brand } from './Brand';

describe('Brand', () => {
  it('uses the PR Desk icon and full wordmark', () => {
    const { container } = render(<Brand />);

    expect(container.querySelector('.brand')).not.toHaveClass('brand--compact');
    expect(container.querySelector('.brand__mark img')).toHaveAttribute('src', '/app-icon.png');
    expect(container.querySelector('.brand__wordmark')).toHaveTextContent('PR Desk');
  });

  it('hides the wordmark in compact mode', () => {
    const { container } = render(<Brand compact />);

    expect(container.querySelector('.brand')).toHaveClass('brand--compact');
    expect(container.querySelector('.brand__mark img')).toHaveAttribute('src', '/app-icon.png');
    expect(container.querySelector('.brand__wordmark')).not.toBeInTheDocument();
  });
});
