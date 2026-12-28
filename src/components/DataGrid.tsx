import { useMemo, useState } from 'react';
import type { CellValue } from '@/types';
import { formatCell } from '@/utils/format';

export interface DataGridProps {
  columns: string[];
  columnTypes: string[];
  rows: CellValue[][];
  maxRows?: number;
}

function cellClass(v: CellValue): string {
  if (v === null) return 'cell cell-null';
  if (typeof v === 'number') return 'cell cell-number';
  if (typeof v === 'boolean') return 'cell cell-boolean';
  return 'cell cell-text';
}

export function DataGrid({ columns, columnTypes, rows, maxRows }: DataGridProps) {
  const [selected, setSelected] = useState<{ r: number; c: number } | null>(null);
  const limit = maxRows ?? 500;
  const visible = useMemo(() => rows.slice(0, limit), [rows, limit]);

  if (!columns.length) {
    return <div className="empty-state">This statement returned no columns.</div>;
  }

  return (
    <div className="grid-wrap scroll-y">
      <table className="data-grid">
        <thead>
          <tr>
            <th className="grid-gutter" scope="col">#</th>
            {columns.map((col, i) => (
              <th key={`${col}-${i}`} scope="col" title={`${col} :: ${columnTypes[i] ?? 'ANY'}`}>
                <span className="grid-col-name">{col}</span>
                <span className="grid-col-type">{columnTypes[i] ?? 'ANY'}</span>
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {visible.map((row, r) => (
            <tr key={r} className={selected?.r === r ? 'is-selected-row' : undefined}>
              <td className="grid-gutter">{r + 1}</td>
              {columns.map((_, c) => {
                const v = row[c] ?? null;
                const isSel = selected?.r === r && selected?.c === c;
                return (
                  <td
                    key={c}
                    className={`${cellClass(v)}${isSel ? ' is-selected-cell' : ''}`}
                    onClick={() => setSelected({ r, c })}
                    title={v === null ? 'NULL' : String(v)}
                  >
                    {formatCell(v)}
                  </td>
                );
              })}
            </tr>
          ))}
          {visible.length === 0 && (
            <tr>
              <td className="grid-empty" colSpan={columns.length + 1}>
                Query succeeded with zero rows.
              </td>
            </tr>
          )}
        </tbody>
      </table>
      {rows.length > limit && (
        <div className="grid-truncated mono">
          Showing first {limit} of {rows.length} rows
        </div>
      )}
      {selected && (
        <div className="cell-inspector mono">
          <span className="cell-inspector-label">
            {columns[selected.c]} · row {selected.r + 1}
          </span>
          <span className="cell-inspector-value">
            {rows[selected.r]?.[selected.c] === null
              ? 'NULL'
              : String(rows[selected.r]?.[selected.c])}
          </span>
        </div>
      )}
    </div>
  );
}

export default DataGrid;
