import type { OverviewMetrics } from "@/lib/mock-data";

export function MetricBand({ metrics }: { metrics: OverviewMetrics }) {
  const items = [
    { label: "Recommendations", value: metrics.totalRecommendations.toLocaleString() },
    { label: "Routing success", value: `${metrics.routingSuccessRate}%` },
    { label: "Regeneration rate", value: `${metrics.regenerationRate}%` },
    { label: "Avg cost saved", value: `$${(metrics.averageCostSaved / 100).toFixed(2)}` },
    { label: "Avg latency saved", value: `${metrics.averageLatencySaved}s` },
    { label: "Confidence", value: `${metrics.averageConfidence}%` },
  ];

  return (
    <section className="metric-band" aria-label="Glacier overview metrics">
      {items.map((item) => (
        <div className="metric-tile" key={item.label}>
          <span>{item.label}</span>
          <strong>{item.value}</strong>
        </div>
      ))}
    </section>
  );
}
