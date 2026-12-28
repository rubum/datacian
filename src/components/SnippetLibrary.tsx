import { useState } from 'react';
import type { SnippetCategory, SnippetLibraryProps } from '@/types';
import { SNIPPETS } from '@/data/snippets';

const CATEGORIES: { id: SnippetCategory | 'all'; label: string }[] = [
  { id: 'all', label: 'All' },
  { id: 'basics', label: 'Basics' },
  { id: 'filter', label: 'Filter' },
  { id: 'aggregate', label: 'Aggregate' },
  { id: 'joins', label: 'Joins' },
  { id: 'schema', label: 'Schema' },
  { id: 'advanced', label: 'Advanced' },
];

export function SnippetLibrary({ onPick, saved = [] }: SnippetLibraryProps) {
  const [filter, setFilter] = useState<SnippetCategory | 'all'>('all');
  const visible = SNIPPETS.filter((s) => filter === 'all' || s.category === filter);

  return (
    <div className="snippet-library">
      {saved.length > 0 && (
        <div className="snippet-saved">
          <span className="snippet-group-title">Saved ({saved.length})</span>
          <ul className="snippet-list">
            {saved.map((sql, index) => (
              <li key={`saved-${index}`}>
                <button
                  type="button"
                  className="snippet-item"
                  onClick={() => onPick(sql)}
                  title="Load this saved query into the editor"
                >
                  <span className="snippet-title">Saved query {index + 1}</span>
                  <code className="snippet-sql mono">{sql.split('\n')[0]}</code>
                </button>
              </li>
            ))}
          </ul>
        </div>
      )}
      <div className="snippet-filters tabs" role="tablist" aria-label="Snippet categories">
        {CATEGORIES.map((c) => (
          <button
            key={c.id}
            type="button"
            role="tab"
            aria-selected={filter === c.id}
            className="tab"
            onClick={() => setFilter(c.id)}
          >
            {c.label}
          </button>
        ))}
      </div>
      <ul className="snippet-list">
        {visible.map((snippet) => (
          <li key={snippet.id}>
            <button
              type="button"
              className="snippet-item"
              onClick={() => onPick(snippet.sql)}
              title="Load this snippet into the editor"
            >
              <span className="snippet-title">{snippet.title}</span>
              <span className="snippet-desc">{snippet.description}</span>
              <code className="snippet-sql mono">{snippet.sql.split('\n')[0]}</code>
            </button>
          </li>
        ))}
      </ul>
    </div>
  );
}

export default SnippetLibrary;
