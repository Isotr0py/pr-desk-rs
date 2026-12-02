import { ArrowRight, KeyRound, LockKeyhole, ShieldCheck } from 'lucide-react';
import { useState } from 'react';
import type { FormEvent } from 'react';
import { Brand } from './Brand';

interface LoginProps {
  busy: boolean;
  error: string | null;
  onLogin: (token: string) => Promise<boolean>;
}

export function Login({ busy, error, onLogin }: LoginProps) {
  const [token, setToken] = useState('');

  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!token.trim() || busy) return;
    if (await onLogin(token.trim())) setToken('');
  }

  return (
    <main className="login-page">
      <div className="login-page__glow" aria-hidden="true" />
      <section className="login-card" aria-labelledby="login-title">
        <Brand />
        <div className="login-card__intro">
          <span className="eyebrow"><span className="status-dot status-dot--good" /> Private workspace</span>
          <h1 id="login-title">Your review queue,<br /><span>beautifully in focus.</span></h1>
          <p>Connect to your PR Desk server to triage pull requests, inspect reviews, and work through your inbox.</p>
        </div>
        <form onSubmit={submit} className="login-form">
          <label htmlFor="session-token">Server access token</label>
          <div className="input-with-icon">
            <KeyRound size={17} aria-hidden="true" />
            <input
              id="session-token"
              type="password"
              autoComplete="current-password"
              placeholder="Enter your access token"
              value={token}
              onChange={(event) => setToken(event.target.value)}
              disabled={busy}
              autoFocus
            />
          </div>
          {error && <div className="form-error" role="alert">{error}</div>}
          <button className="button button--primary button--large" type="submit" disabled={!token.trim() || busy}>
            {busy ? 'Connecting…' : 'Open workbench'}
            {!busy && <ArrowRight size={17} />}
          </button>
        </form>
        <div className="login-card__security">
          <ShieldCheck size={17} aria-hidden="true" />
          <p>The token is sent only to this server to create an HttpOnly session. It is not saved in browser storage.</p>
        </div>
        <div className="login-card__footer"><LockKeyhole size={13} /> Secure same-origin session</div>
      </section>
      <aside className="login-visual" aria-hidden="true">
        <div className="login-visual__grid" />
        <div className="login-visual__content">
          <span className="eyebrow">Built for deep review</span>
          <div className="login-stat"><strong>01</strong><span>Prioritize<br />what matters</span></div>
          <div className="login-stat"><strong>02</strong><span>Review with<br />full context</span></div>
          <div className="login-stat"><strong>03</strong><span>Clear the<br />rest quickly</span></div>
        </div>
      </aside>
    </main>
  );
}
