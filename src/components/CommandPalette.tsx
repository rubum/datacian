import { useEffect, useMemo, useRef, useState } from 'react';
import type { CommandPaletteProps } from '@/types';
import { Icon } from './ui/Icons';

export function CommandPalette({ open, onClose, commands }: CommandPaletteProps) {
  const [query, setQuery] = useState('');
  const [active, setActive] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (open) {
      setQuery('');
      setActive(0);
      const id = window.setTimeout(() => inputRef.current?.focus(), 0);
      return () => window.clearTimeout(id);
    }
    return undefined;
  }, [open]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return commands;
    return commands.filter(
      (c) => c.label.toLowerCase().includes(q) || (c.hint ?? '').toLowerCase().includes(q),
    );
  }, [commands, query]);

  if (!open) return null;

  const run = (index: number) => {
    const cmd = filtered[index];
    if (!cmd) return;
    onClose();
    cmd.run();
  };

  return (
    <div className="palette-overlay" role="dialog" aria-modal="true" aria-label="Command palette">
      <div className="palette-backdrop" onClick={onClose} />
      <div className="palette panel">
        <div className="palette-input-row">
          <Icon name="search" size={15} />
          <input
            ref={inputRef}
            className="palette-input"
            placeholder="Type a command…"
            value={query}
            aria-label="Command"
            onChange={(e) => {
              setQuery(e.target.value);
              setActive(0);
            }}
            onKeyDown={(e) => {
              if (e.key === 'ArrowDown') {
                e.preventDefault();
                setActive((i) => Math.min(filtered.length - 1, i + 1));
              } else if (e.key === 'ArrowUp') {
                e.preventDefault();
                setActive((i) => Math.max(0, i - 1));
              } else if (e.key === 'Enter') {
                e.preventDefault();
                run(active);
              } else if (e.key === 'Escape') {
                e.preventDefault();
                onClose();
              }
            }}
          />
        </div>

        <ul className="palette-list scroll-y">
          {filtered.map((cmd, i) => (
            <li key={cmd.id}>
              <button
                type="button"
                className={`palette-item${i === active ? ' is-active' : ''}`}
                onMouseEnter={() => setActive(i)}
                onClick={() => run(i)}
              >
                <span className="palette-label">{cmd.label}</span>
                {cmd.group && <span className="palette-group">{cmd.group}</span>}
                {cmd.hint && <span className="palette-hint mono">{cmd.hint}</span>}
              </button>
            </li>
          ))}
          {filtered.length === 0 && <li className="empty-state">No matching command.</li>}
        </ul>
      </div>
    </div>
  );
}

export default CommandPalette;
