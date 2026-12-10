/** Bar centres and angles from the Claude Design "Agent Cranny Logo" (SVG units). */
const BARS: [number, number, number][] = [
  [177, 110, 45], [227, 110, -45],
  [125, 161, 45], [177, 161, -45], [227, 161, 45], [279, 161, -45],
  [125, 212, -45], [177, 212, 45], [227, 212, -45], [279, 212, 45],
  [177, 263, -45], [227, 263, 45],
];

/** Agent Cranny logo: twelve rounded bars on a 45° lattice. Fills with currentColor. */
export function LogoMark({ size = 28 }: { size?: number }) {
  return (
    <svg viewBox="100 85 204 204" width={size} height={size} fill="currentColor" aria-hidden>
      {BARS.map(([x, y, deg]) => (
        <rect key={`${x}-${y}`} x={-24} y={-7.5} width={48} height={15} rx={4} transform={`translate(${x},${y}) rotate(${deg})`} />
      ))}
    </svg>
  );
}

/** Logo + "Agent Cranny" wordmark, as used in the header. */
export function Logo() {
  return (
    <span className="flex items-center gap-2.5">
      <span className="flex text-logo">
        <LogoMark size={26} />
      </span>
      <span className="font-heading text-[22px] tracking-[0.04em] text-paper">Agent Cranny</span>
    </span>
  );
}
