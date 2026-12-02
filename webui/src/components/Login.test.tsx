import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Login } from './Login';

describe('Login token draft', () => {
  it('preserves the token after a failed login and clears it only after success', async () => {
    const user = userEvent.setup();
    const onLogin = vi.fn().mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    render(<Login busy={false} error={null} onLogin={onLogin} />);
    const input = screen.getByLabelText('Server access token');

    await user.type(input, 'secret-token');
    await user.click(screen.getByRole('button', { name: 'Open workbench' }));
    expect(input).toHaveValue('secret-token');

    await user.click(screen.getByRole('button', { name: 'Open workbench' }));
    expect(input).toHaveValue('');
    expect(onLogin).toHaveBeenCalledTimes(2);
  });
});
