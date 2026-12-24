/** Colours of the graph layers (index.css): the planes Sources, Data, Entities, Concepts,
 *  then Mappings and Rules, in the order of the server's layer index. */
export const LAYER_TOKENS = ['--layer-sources', '--layer-data', '--layer-entities', '--layer-concepts', '--layer-mappings', '--layer-rules'];

/** The layer's colour as a CSS value; it follows the theme by itself. */
export const layerColor = (index: number) => `var(${LAYER_TOKENS[index] ?? '--layer-mappings'})`;

export function token(name: string): string {
  return getComputedStyle(document.documentElement).getPropertyValue(name).trim();
}

/** A hex or rgb() colour as three numbers from 0 to 1, for WebGL. */
export function cssRgb(value: string): number[] {
  const v = value.trim();
  if (v.startsWith('#')) {
    const hex = v.length === 4 ? v.slice(1).split('').map((c) => c + c).join('') : v.slice(1);
    return [0, 2, 4].map((i) => parseInt(hex.slice(i, i + 2), 16) / 255);
  }
  return (v.match(/[\d.]+/g) ?? ['0', '0', '0']).slice(0, 3).map((x) => Number(x) / 255);
}
