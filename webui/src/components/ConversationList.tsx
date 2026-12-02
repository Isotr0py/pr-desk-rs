import { MessageSquareText } from 'lucide-react';
import type { ConversationItem, WorkbenchViewState } from '../types';
import { conversationTime } from '../lib/utils';
import { Avatar } from './Avatar';
import { AsyncSection } from './AsyncSection';
import { MarkdownContent } from './MarkdownContent';

export function ConversationList({ items, title = 'Conversation', state, onRetry }: { items: ConversationItem[]; title?: string; state?: WorkbenchViewState; onRetry?: () => void }) {
  if (state?.load === 'error' && state.content === 'empty' && !items.length) {
    return <section className="detail-section conversation"><div className="section-heading"><h3>{title}</h3><span>0 entries</span></div><AsyncSection state={state} emptyTitle="No conversation entries" emptyHint="Comments and activity will appear here." onRetry={onRetry} /></section>;
  }
  return (
    <section className="detail-section conversation">
      <div className="section-heading"><h3>{title}</h3><span>{items.length} entries</span></div>
      {items.length ? items.map((item, index) => (
        <article className="conversation-item" key={`${item.time}-${item.author}-${index}`}>
          {item.author ? <Avatar name={item.author} size="md" className="conversation-avatar" /> : <div className="conversation-avatar" aria-hidden="true">?</div>}
          <div className="conversation-item__body">
            <div><strong>{item.author || 'Unknown author'}</strong><span className="kind-badge">{item.kind || 'comment'}</span><time title={item.timestamp || item.time}>{conversationTime(item)}</time></div>
            {item.text ? <MarkdownContent>{item.text}</MarkdownContent> : <p className="muted">No text content.</p>}
          </div>
        </article>
      )) : <div className="empty-state empty-state--tab"><MessageSquareText size={28} /><h3>No conversation entries</h3><p>Comments, commits, and review discussion will appear here.</p></div>}
    </section>
  );
}
