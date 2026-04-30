import type { CostQualityDatum, LatencyQualityDatum } from "@/lib/mock-data";

export function QualityCharts({
  costData,
  latencyData,
}: {
  costData: CostQualityDatum[];
  latencyData: LatencyQualityDatum[];
}) {
  return (
    <section className="chart-grid">
      <ScatterChart
        data={costData.map((item) => ({
          id: item.id,
          label: item.name,
          x: item.costPerGenerationCents,
          y: item.qualityScore,
          meta: `$${(item.costPerGenerationCents / 100).toFixed(2)}`,
        }))}
        title="Cost vs quality"
        xLabel="Cost per generation"
        yLabel="Quality"
      />
      <ScatterChart
        data={latencyData.map((item) => ({
          id: item.id,
          label: item.name,
          x: item.estimatedLatencySeconds,
          y: item.qualityScore,
          meta: `${item.estimatedLatencySeconds}s`,
        }))}
        title="Latency vs quality"
        xLabel="Latency"
        yLabel="Quality"
      />
    </section>
  );
}

function ScatterChart({
  data,
  title,
  xLabel,
  yLabel,
}: {
  data: Array<{ id: string; label: string; x: number; y: number; meta: string }>;
  title: string;
  xLabel: string;
  yLabel: string;
}) {
  const maxX = Math.max(...data.map((item) => item.x));
  const minX = Math.min(...data.map((item) => item.x));
  const maxY = 100;
  const minY = 55;

  return (
    <article className="chart-panel">
      <div className="section-heading compact">
        <p className="eyebrow">{xLabel}</p>
        <h2>{title}</h2>
      </div>
      <div className="scatter-frame" aria-label={title}>
        {data.map((item) => {
          const left = ((item.x - minX) / (maxX - minX || 1)) * 82 + 8;
          const bottom = ((item.y - minY) / (maxY - minY || 1)) * 76 + 10;

          return (
            <span
              className="scatter-point"
              key={item.id}
              style={{ left: `${left}%`, bottom: `${bottom}%` }}
              title={`${item.label}: ${item.meta}, quality ${item.y}`}
            >
              <i />
            </span>
          );
        })}
        <span className="axis-label x">{xLabel}</span>
        <span className="axis-label y">{yLabel}</span>
      </div>
      <div className="chart-legend">
        {data.map((item) => (
          <span key={item.id}>
            <i />
            {item.label}
          </span>
        ))}
      </div>
    </article>
  );
}
