/** An oven read once a minute: steady at 180, up to 190 in five minutes, steady again. */
const OVEN = [180, 180.2, 179.9, 180.1, 180, 182, 184.1, 186, 187.9, 190, 190.2, 189.9, 190.1]

/** The oven readings (dashed) with the ones a mode keeps, joined the way that mode reads back. */
export default function OvenChart({ kept, steps }: { kept: number[]; steps?: boolean }) {
  const x = (i: number) => 8 + i * 25
  const y = (v: number) => 72 - (v - 179) * 5
  const line = kept
    .map((i, n) => (n === 0 ? `M${x(i)} ${y(OVEN[i])}` : steps ? `H${x(i)}V${y(OVEN[i])}` : `L${x(i)} ${y(OVEN[i])}`))
    .join('')
  return (
    <svg viewBox="0 0 316 80" className="kx-help-chart" aria-hidden="true">
      <polyline className="raw" points={OVEN.map((v, i) => `${x(i)},${y(v)}`).join(' ')} />
      <path className="kept" d={line + (steps ? `H${x(OVEN.length - 1)}` : '')} />
      {kept.map((i) => (
        <circle key={i} cx={x(i)} cy={y(OVEN[i])} r={4} />
      ))}
    </svg>
  )
}
