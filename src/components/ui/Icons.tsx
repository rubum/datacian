import { useId, type ReactNode } from 'react';

/**
 * Datacian Workbench icon set.
 *
 * House grammar, taken from the brand mark:
 *   - 24x24 grid, bold monoline outline at 2 grid units, round caps and joins,
 *     currentColor, no fills and no container or badge around the glyph.
 *   - Composites carry an `accent`. The accent is stamped into a knockout pocket
 *     carved out of the primary silhouette (gap = 0.6x the stroke weight), so the
 *     two marks never overlap: the silhouette opens up and the accent sits in it.
 *   - One idea per icon, at most two marks. Unknown names render a neutral dot.
 */

export interface IconProps {
  name: string;
  size?: number;
  className?: string;
  /** Stroke weight in 24-grid units. Defaults to the house weight of 2. */
  strokeWidth?: number;
}

interface Glyph {
  /** Primary silhouette, drawn with the current stroke. */
  body: ReactNode;
  /** Secondary mark stamped over a knocked-out pocket in `body`. */
  accent?: ReactNode;
}

/** House stroke weight, in 24-grid units. */
const WEIGHT = 2;
/**
 * Ink gap kept around an accent, as a multiple of the stroke weight. The mask
 * dilates the accent by a stroke weight plus this gap, so the visible white
 * channel between the two marks works out to `WEIGHT * (0.5 + HALO_GAP)`, i.e.
 * 0.6x the stroke weight.
 */
const HALO_GAP = 0.1;

const fmt = (n: number): string => String(Number(n.toFixed(2)));

/**
 * Concave four-point sparkle centred on (cx, cy). Each side is a quadratic that
 * pulls through the centre, so the tips stay tangent-smooth once round joins
 * blunt them.
 */
function sparkle(cx: number, cy: number, r: number): string {
  const x = fmt(cx);
  const y = fmt(cy);
  const top = fmt(cy - r);
  const right = fmt(cx + r);
  const bottom = fmt(cy + r);
  const left = fmt(cx - r);
  return `M${x} ${top}Q${x} ${y} ${right} ${y}Q${x} ${y} ${x} ${bottom}Q${x} ${y} ${left} ${y}Q${x} ${y} ${x} ${top}Z`;
}

type Entry = ReactNode | Glyph;

function isGlyph(entry: Entry): entry is Glyph {
  return typeof entry === 'object' && entry !== null && 'body' in entry;
}

const ICONS: Record<string, Entry> = {
  /* ----------------------------------------------------- brand composites */

  // Datacian mark: storage drum with the sparkle on the glyph centre (12, 12).
  // Rim and base are mirrored ellipses about y=12, so the cavity is centred too
  // and the sparkle keeps an equal 1.1u ink channel above and below it.
  brand: {
    body: (
      <>
        <ellipse cx="12" cy="3.7" rx="7.8" ry="1.9" />
        <path d="M4.2 3.7v16.6" />
        <path d="M19.8 3.7v16.6" />
        <ellipse cx="12" cy="20.3" rx="7.8" ry="1.9" />
      </>
    ),
    accent: <path d={sparkle(12, 12, 3.3)} />,
  },

  // Table whose lower-right corner opens up for a plus: create table.
  'table-plus': {
    body: (
      <>
        <rect x="3" y="4" width="18" height="16" rx="2" />
        <path d="M3 9.5h18" />
        <path d="M9.5 9.5V20" />
      </>
    ),
    accent: (
      <>
        <path d="M18.6 15v6" />
        <path d="M15.6 18h6" />
      </>
    ),
  },

  /* -------------------------------------------------------------- glyphs */

  play: <path d="M7 4.5 19 12 7 19.5Z" />,
  database: (
    <>
      <ellipse cx="12" cy="5" rx="8" ry="3" />
      <path d="M4 5v7c0 1.66 3.58 3 8 3s8-1.34 8-3V5" />
      <path d="M4 12v7c0 1.66 3.58 3 8 3s8-1.34 8-3v-7" />
    </>
  ),
  table: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M3 10h18" />
      <path d="M3 15h18" />
      <path d="M9 4v16" />
    </>
  ),
  columns: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M9 4v16" />
      <path d="M15 4v16" />
    </>
  ),
  terminal: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="m7 9 3 3-3 3" />
      <path d="M13 15h4" />
    </>
  ),
  clock: (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 7v5l3 2" />
    </>
  ),
  history: (
    <>
      <path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8" />
      <path d="M3 3v5h5" />
      <path d="M12 7v5l3 2" />
    </>
  ),
  bookmark: <path d="M19 21 12 16.5 5 21V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v16Z" />,
  chart: (
    <>
      <path d="M3 3v18h18" />
      <path d="m7 14 4-4 3 3 5-6" />
    </>
  ),
  'chart-bar': (
    <>
      <path d="M3 3v18h18" />
      <path d="M8 21v-7" />
      <path d="M13 21V8" />
      <path d="M18 21v-11" />
    </>
  ),
  search: (
    <>
      <circle cx="11" cy="11" r="7" />
      <path d="m20 20-4-4" />
    </>
  ),
  settings: (
    <>
      <circle cx="12" cy="12" r="3" />
      <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 0 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 0 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 0 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 0 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1Z" />
    </>
  ),
  refresh: (
    <>
      <path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8" />
      <path d="M21 3v5h-5" />
      <path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16" />
      <path d="M3 21v-5h5" />
    </>
  ),
  trash: (
    <>
      <path d="M3 6h18" />
      <path d="M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2" />
      <path d="m19 6-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6" />
      <path d="M10 11v6" />
      <path d="M14 11v6" />
    </>
  ),
  copy: (
    <>
      <rect x="9" y="9" width="12" height="12" rx="2" />
      <path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1" />
    </>
  ),
  check: <path d="M20 6 9 17l-5-5" />,
  x: (
    <>
      <path d="M6 6l12 12" />
      <path d="M18 6 6 18" />
    </>
  ),
  'chevron-right': <path d="m9 5 7 7-7 7" />,
  'chevron-down': <path d="m5 9 7 7 7-7" />,
  'chevron-left': <path d="m15 5-7 7 7 7" />,
  'chevron-up': <path d="m5 15 7-7 7 7" />,
  plus: (
    <>
      <path d="M12 5v14" />
      <path d="M5 12h14" />
    </>
  ),
  minus: <path d="M5 12h14" />,
  info: (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 11v5" />
      <path d="M12 8h.01" />
    </>
  ),
  'alert-triangle': (
    <>
      <path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0Z" />
      <path d="M12 9v4" />
      <path d="M12 17h.01" />
    </>
  ),
  'alert-circle': (
    <>
      <circle cx="12" cy="12" r="9" />
      <path d="M12 7.5v5.5" />
      <path d="M12 16.5h.01" />
    </>
  ),
  book: (
    <>
      <path d="M4 19.5A2.5 2.5 0 0 1 6.5 17H20" />
      <path d="M6.5 2H20v20H6.5A2.5 2.5 0 0 1 4 19.5v-15A2.5 2.5 0 0 1 6.5 2Z" />
    </>
  ),
  command: (
    <path d="M18 3a3 3 0 0 0-3 3v12a3 3 0 0 0 3 3 3 3 0 0 0 3-3 3 3 0 0 0-3-3H6a3 3 0 0 0-3 3 3 3 0 0 0 3 3 3 3 0 0 0 3-3V6a3 3 0 0 0-3-3 3 3 0 0 0-3 3 3 3 0 0 0 3 3h12a3 3 0 0 0 3-3 3 3 0 0 0-3-3Z" />
  ),
  sparkles: (
    <>
      <path d={sparkle(10.5, 10.5, 6.2)} />
      <path d={sparkle(18.5, 18, 3.1)} />
    </>
  ),
  layers: (
    <>
      <path d="m12 2 10 5-10 5L2 7l10-5Z" />
      <path d="m2 12 10 5 10-5" />
      <path d="m2 17 10 5 10-5" />
    </>
  ),
  filter: <path d="M3 5h18l-7 8v6l-4 2v-8L3 5Z" />,
  download: (
    <>
      <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
      <path d="m7 10 5 5 5-5" />
      <path d="M12 15V3" />
    </>
  ),
  upload: (
    <>
      <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
      <path d="m7 8 5-5 5 5" />
      <path d="M12 3v12" />
    </>
  ),
  code: (
    <>
      <path d="m8 7-5 5 5 5" />
      <path d="m16 7 5 5-5 5" />
      <path d="m13.5 5-3 14" />
    </>
  ),
  'git-branch': (
    <>
      <circle cx="6" cy="6" r="3" />
      <circle cx="6" cy="18" r="3" />
      <circle cx="18" cy="6" r="3" />
      <path d="M6 9v6" />
      <path d="M18 9a6 6 0 0 1-6 6H6" />
    </>
  ),
  zap: <path d="M13 2 3 14h9l-1 8 10-12h-9l1-8Z" />,
  eye: (
    <>
      <path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12Z" />
      <circle cx="12" cy="12" r="3" />
    </>
  ),
  'panel-left': (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M9 4v16" />
    </>
  ),
  'panel-right': (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2" />
      <path d="M15 4v16" />
    </>
  ),
  loader: <path d="M12 3a9 9 0 1 0 9 9" />,
  'external-link': (
    <>
      <path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6" />
      <path d="M15 3h6v6" />
      <path d="M10 14 21 3" />
    </>
  ),
};

/** Renders one inline SVG icon from the set above. Unknown names render a neutral dot. */
export function Icon({ name, size = 16, className, strokeWidth = WEIGHT }: IconProps) {
  const uid = useId().replace(/:/g, '');
  const entry = ICONS[name];
  const glyph: Glyph = entry === undefined ? { body: null } : isGlyph(entry) ? entry : { body: entry };
  const classes = className ? `icon ${className}` : 'icon';
  const maskId = `dc-knock-${uid}`;
  // Accent stroke radius on each side plus the ink gap between the two marks.
  const halo = strokeWidth * (2 + 2 * HALO_GAP);

  return (
    <svg
      className={classes}
      width={size}
      height={size}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={strokeWidth}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      focusable="false"
      data-icon={name}
    >
      {glyph.accent ? (
        <>
          <defs>
            <mask id={maskId} maskUnits="userSpaceOnUse" x="0" y="0" width="24" height="24">
              <rect x="0" y="0" width="24" height="24" fill="#fff" stroke="none" />
              <g
                fill="#000"
                stroke="#000"
                strokeWidth={halo}
                strokeLinecap="round"
                strokeLinejoin="round"
              >
                {glyph.accent}
              </g>
            </mask>
          </defs>
          <g mask={`url(#${maskId})`}>{glyph.body}</g>
          <g>{glyph.accent}</g>
        </>
      ) : (
        glyph.body
      )}
      {entry === undefined && <circle cx="12" cy="12" r="2" fill="currentColor" stroke="none" />}
    </svg>
  );
}

export const ICON_NAMES: string[] = Object.keys(ICONS);

export default Icon;
