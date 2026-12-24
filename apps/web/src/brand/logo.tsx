// The Invariant logo. Colours come from --logo-outer, --logo-middle and --logo-core; the word takes the text colour.
import type { ComponentProps, CSSProperties } from 'react';
import { CURVES, LETTERS, LOGO } from '@/brand/shapes';

type Props = ComponentProps<'svg'>;

/** Rings that spread from the curves while the logo plays; not there otherwise. */
const Ripples = () => <g className="logo-ripples" fill="none" strokeWidth="1.5">{Object.keys(CURVES).map((name) => <path key={name} stroke={`var(--logo-${name})`} d="M-2 62C24 62 24 0 41 0C58 0 58 62 84 62" />)}</g>;

function Curves() {
  return Object.entries(CURVES).map(([name, d]) => <path key={name} className={`logo-${name}`} fill={`var(--logo-${name})`} fillRule="evenodd" d={d} />);
}

/** The curves alone. Decorative unless it is given a label. */
export function Mark(props: Props) {
  return <svg viewBox="0 0 82 62" aria-hidden={props['aria-label'] ? undefined : true} {...props}><Ripples /><Curves /></svg>;
}

/** Curves and word, both equally high. Set the height; the width follows. */
export function Logo(props: Props) {
  return (
    <svg viewBox={`0 0 ${LOGO.width} ${LOGO.height}`} role="img" aria-label="Invariant" {...props}>
      <g className="logo-mark"><g transform={`scale(${LOGO.rise / 62})`}><Ripples /><Curves /></g></g>
      <g className="logo-word" fill="currentColor">
        {LETTERS.map(([letter, dot], i) => <g key={i} style={{ '--i': i } as CSSProperties}><path className="logo-letter" d={letter} />{dot && <path className="logo-dot" d={dot} />}</g>)}
      </g>
    </svg>
  );
}
