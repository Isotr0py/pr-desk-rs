import { AlertCircle, CheckCircle2, Info, X } from 'lucide-react';
import type { ToastMessage } from '../types';

export function ToastStack({ toasts, onDismiss }: { toasts: ToastMessage[]; onDismiss: (id: number) => void }) {
  return (
    <div className="toast-stack" aria-live="polite" aria-atomic="false">
      {toasts.map((toast) => (
        <div className={`toast toast--${toast.tone}`} key={toast.id} role={toast.tone === 'error' ? 'alert' : 'status'}>
          <span className="toast__icon">
            {toast.tone === 'success' ? <CheckCircle2 size={18} /> : toast.tone === 'error' ? <AlertCircle size={18} /> : <Info size={18} />}
          </span>
          <div><strong>{toast.title}</strong>{toast.message && <p>{toast.message}</p>}</div>
          <button className="icon-button" aria-label="Dismiss notification" onClick={() => onDismiss(toast.id)}><X size={15} /></button>
        </div>
      ))}
    </div>
  );
}
