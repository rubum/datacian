import { useMemo, useState } from 'react';
import type { ChartPanelProps, QueryResult } from '@/types';
import { formatCell } from '@/utils/format';

interface Series {
  label: string;
  value: number;
}

interface Detected {
  labels: string[];
  numericCols: { name: string; values: number[] }[];
}

function detect(result: QueryResult): Detected | null {
  const { columns, rows, column_types: types } = result;
  if (!columns.length || !rows.length) return null;

  const numericIdx: number[] = [];
  let labelIdx = -1;

  columns.forEach((_, i) => {
    const t = (types[i] ?? '').toUpperCase();
    const isNumeric = t.includes('INT') || t.includes('REAL') || t.includes('FLOAT') || t.includes('NUM');
    if (isNumeric) numericIdx.push(i);
  });

  for (let i = 0; i < columns.length; i += 1) {
    if (!numericIdx.includes(i)) {
      labelIdx = i;
      break;
    }
  }
  if (numericIdx.length === 0) return null;
  if (labelIdx === -1) labelIdx = 0;

  const labels = rows.map((r, i) => {
    const v = r[labelIdx];
    return v === null || v === undefined ? String(i + 1) : formatCell(v);
  });

  const numericCols = numericIdx
    .filter((i) => i !== labelIdx || numericIdx.length === 1)
    .slice(0, 3)
    .map((i) => ({
      name: columns[i],
      values: rows.map((r) => {
        const v = r[i];
        return typeof v === 'number' && Number.isFinite(v) ? v : 0;
      }),
    }));

  if (!numericCols.length) return null;
  return { labels, numericCols };
}

const PALETTE = ['#ff6b4a', '#2fd0bb', '#f5b642'];
const W = 640;
const H = 240;
const PAD = { l: 44, r: 12, t: 16, b: 36 };

export function ChartPanel({ result }: ChartPanelProps) {
  const [mode, setMode] = useState<'bar' | 'line'>('bar');
  const detected = useMemo(() => (result && result.kind === 'select' ? detect(result) : null), [result]);

  if (!result || !detected) {
    return (
      <div className="empty-state">
        Run a query that returns at least one numeric column to chart it.
      </div>
    );
  }

  const { labels, numericCols } = detected;
  const allValues = numericCols.flatMap((s) => s.values);
  const max = Math.max(1, ...allValues);
  const min = Math.min(0, ...allValues);
  const span = max - min || 1;
  const plotW = W - PAD.l - PAD.r;
  const plotH = H - PAD.t - PAD.b;
  const n = labels.length || 1;
  const slot = plotW / n;

  const yOf = (v: number) => PAD.t + plotH - ((v - min) / span) * plotH;
  const xCenter = (i: number) => PAD.l + slot * i + slot / 2;

  const tickCount = 4;
  const ticks = Array.from({ length: tickCount + 1 }, (_, i) => min + (span * i) / tickCount);
  const maxLabels = 8;
  const labelStep = Math.max(1, Math.ceil(n / maxLabels));

  return (
    <div className="chart-panel">
      <div className="chart-toolbar">
        <div className="tabs" role="tablist" aria-label="Chart type">
          <button
            type="button"
            role="tab"
            aria-selected={mode === 'bar'}
            className="tab"
            onClick={() => setMode('bar')}
          >
            Bars
          </button>
          <button
            type="button"
            role="tab"
            aria-selected={mode === 'line'}
            className="tab"
            onClick={() => setMode('line')}
          >
            Line
          </button>
        </div>
        <div className="chart-legend">
          {numericCols.map((s, i) => (
            <span className="chart-legend-item" key={s.name}>
              <span className="chart-swatch" style={{ background: PALETTE[i % PALETTE.length] }} />
              {s.name}
            </span>
          ))}
        </div>
      </div>

      <svg className="chart-svg" viewBox={`0 0 ${W} ${H}`} role="img" aria-label="Query result chart">
        {ticks.map((t, i) => (
          <g key={i}>
            <line
              x1={PAD.l}
              x2={W - PAD.r}
              y1={yOf(t)}
              y2={yOf(t)}
              stroke="var(--line-subtle)"
              strokeWidth={1}
            />
            <text x={PAD.l - 8} y={yOf(t) + 3} textAnchor="end" className="chart-axis-text">
              {Math.abs(t) >= 1000 ? `${(t / 1000).toFixed(1)}k` : t.toFixed(0)}
            </text>
          </g>
        ))}

        {labels.map((label, i) =>
          i % labelStep === 0 ? (
            <text key={i} x={xCenter(i)} y={H - PAD.b + 16} textAnchor="middle" className="chart-axis-text">
              {label.length > 10 ? `${label.slice(0, 9)}…` : label}
            </text>
          ) : null,
        )}

        {mode === 'bar'
          ? numericCols.map((s, si) =>
              s.values.map((v, i) => {
                const barW = Math.max(2, (slot * 0.7) / numericCols.length);
                const x = PAD.l + slot * i + slot * 0.15 + si * barW;
                const y = yOf(v);
                const h = Math.max(0, PAD.t + plotH - y);
                return (
                  <rect
                    key={`${s.name}-${i}`}
                    x={x}
                    y={y}
                    width={barW}
                    height={h}
                    fill={PALETTE[si % PALETTE.length]}
                    opacity={0.85}
                    rx={1.5}
                  >
                    <title>{`${labels[i]} · ${s.name}: ${v}`}</title>
                  </rect>
                );
              }),
            )
          : numericCols.map((s, si) => {
              const points = s.values.map((v, i) => `${xCenter(i)},${yOf(v)}`).join(' ');
              return (
                <polyline
                  key={s.name}
                  points={points}
                  fill="none"
                  stroke={PALETTE[si % PALETTE.length]}
                  strokeWidth={2}
                  strokeLinejoin="round"
                />
              );
            })}
      </svg>
    </div>
  );
}

export default ChartPanel;
