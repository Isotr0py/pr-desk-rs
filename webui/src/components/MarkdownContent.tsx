import ReactMarkdown from 'react-markdown';
import remarkGfm from 'remark-gfm';
import { safeExternalUrl } from '../lib/utils';

export function MarkdownContent({ children, className = '' }: { children: string; className?: string }) {
  return (
    <div className={`markdown-text ${className}`}>
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
        components={{
          a: ({ href, children: linkChildren }) => {
            const safe = safeExternalUrl(href);
            return safe ? <a href={safe} target="_blank" rel="noreferrer">{linkChildren}</a> : <>{linkChildren}</>;
          },
          img: ({ src, alt }) => {
            const source = typeof src === 'string' ? src : '';
            const external = safeExternalUrl(source);
            if (external) return <a className="markdown-image-link" href={external} target="_blank" rel="noreferrer">View image{alt ? `: ${alt}` : ''}</a>;
            if (source.startsWith('data:image/')) return <img src={source} alt={alt ?? ''} loading="lazy" />;
            const sameOrigin = source && !source.startsWith('//') && !/^[a-z][a-z\d+.-]*:/i.test(source);
            if (sameOrigin) return <img src={source} alt={alt ?? ''} loading="lazy" />;
            return <span>{alt || 'Image unavailable'}</span>;
          },
        }}
      >
        {children}
      </ReactMarkdown>
    </div>
  );
}
