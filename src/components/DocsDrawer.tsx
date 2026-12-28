import { useEffect, useMemo, useState } from 'react';
import type { DocsDrawerProps } from '@/types';
import { DOC_SECTIONS } from '@/data/snippets';
import { Icon } from './ui/Icons';

export function DocsDrawer({ open, onClose, functions }: DocsDrawerProps) {
  const [query, setQuery] = useState('');

  useEffect(() => {
    if (!open) return undefined;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === 'Escape') onClose();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [open, onClose]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return functions;
    return functions.filter(
      (f) =>
        f.name.toLowerCase().includes(q) ||
        f.description.toLowerCase().includes(q) ||
        f.signature.toLowerCase().includes(q),
    );
  }, [functions, query]);

  if (!open) return null;

  return (
    <div className="docs-overlay" role="dialog" aria-modal="true" aria-label="Datacql reference">
      <div className="docs-backdrop" onClick={onClose} />
      <div className="docs-drawer panel">
        <header className="panel-head">
          <h2 className="panel-title">
            <Icon name="book" size={14} /> Datacql reference
          </h2>
          <div className="panel-actions">
            <button type="button" className="icon-btn icon-btn-sm" onClick={onClose} aria-label="Close docs">
              <Icon name="x" size={14} />
            </button>
          </div>
        </header>

        <div className="panel-body scroll-y docs-body">
          {DOC_SECTIONS.map((section) => (
            <section key={section.title} className="docs-section">
              <h3 className="docs-section-title">{section.title}</h3>
              {section.body.map((paragraph, index) => (
                <p className="docs-section-text" key={`${section.title}-${index}`}>
                  {paragraph}
                </p>
              ))}
              {section.example && <pre className="docs-code mono">{section.example}</pre>}
            </section>
          ))}

          <section className="docs-section">
            <h3 className="docs-section-title">Functions ({functions.length})</h3>
            <input
              className="input input-sm input-block docs-search"
              placeholder="Filter functions…"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              aria-label="Filter functions"
            />
            <ul className="docs-fn-list">
              {filtered.map((fn) => (
                <li key={fn.name} className="docs-fn">
                  <div className="docs-fn-head">
                    <code className="mono docs-fn-name">{fn.signature}</code>
                    <span className={`pill ${fn.kind === 'aggregate' ? 'pill-indigo' : 'pill-teal'}`}>
                      {fn.kind}
                    </span>
                  </div>
                  <div className="docs-fn-desc">{fn.description}</div>
                </li>
              ))}
              {filtered.length === 0 && <li className="empty-state">No functions match “{query}”.</li>}
            </ul>
          </section>
        </div>
      </div>
    </div>
  );
}

export default DocsDrawer;
