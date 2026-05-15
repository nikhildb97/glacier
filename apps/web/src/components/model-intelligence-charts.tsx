"use client";

import {
  Bar,
  BarChart,
  CartesianGrid,
  Cell,
  Legend,
  ResponsiveContainer,
  Scatter,
  ScatterChart,
  Tooltip,
  XAxis,
  YAxis,
} from "recharts";
import type { OverviewMetrics, UseCaseKey, VideoModel } from "@/lib/mock-data";
import { useCaseLabels } from "@/lib/mock-data";

const chartColors = ["#315b47", "#ba563e", "#d8a735", "#79a9b7", "#1f3b31", "#7a6f59"];

export function ModelIntelligenceCharts({
  models,
  metrics,
}: {
  models: VideoModel[];
  metrics: OverviewMetrics;
}) {
  const costQualityData = models.map((model) => ({
    name: model.name,
    cost: model.costPerGenerationCents,
    quality: model.qualityScore,
    reliability: model.reliabilityScore,
  }));
  const latencyQualityData = models.map((model) => ({
    name: model.name,
    latency: model.estimatedLatencySeconds,
    quality: model.qualityScore,
  }));
  const useCaseData = models.map((model) => ({
    name: shortName(model.name),
    productAds: model.useCaseStrengths.productAds,
    cinematic: model.useCaseStrengths.cinematic,
    animation: model.useCaseStrengths.animation,
    socialReels: model.useCaseStrengths.socialReels,
    stockFootage: model.useCaseStrengths.stockFootage,
  }));
  const outcomeData = [
    { name: "Accepted", value: Math.round(metrics.routingSuccessRate) },
    { name: "Regenerated", value: Math.round(metrics.regenerationRate) },
    { name: "Failed", value: 4 },
    { name: "Rated Poor", value: 6 },
  ];
  const providerFailureData = [
    { name: "Glacier Routing", value: 3.8 },
    { name: "Open Model Pool", value: 8.4 },
    { name: "Premium Providers", value: 2.9 },
    { name: "Experimental Imports", value: 12.6 },
  ];

  // ── Adaptive chart data ───────────────────────────────────────────────────

  const rewardRlhfData = [...models]
    .sort((a, b) => b.avgReward - a.avgReward)
    .map((m) => ({
      name: shortName(m.name),
      "Avg Reward": Math.round(m.avgReward * 100),
      "RLHF Score": Math.round(m.avgRlhfScore * 100),
    }));

  const reliabilityData = [...models]
    .sort((a, b) => b.successRate - a.successRate)
    .map((m) => ({
      name: shortName(m.name),
      "Success Rate": Math.round(m.successRate * 100),
      "Error Rate": Math.round(m.errorRate * 100),
    }));

  const p95LatencyData = [...models]
    .sort((a, b) => a.p95LatencyMs - b.p95LatencyMs)
    .map((m) => ({
      name: shortName(m.name),
      "p95 Latency (s)": Math.round(m.p95LatencyMs / 1000),
    }));

  const avgCostData = [...models]
    .sort((a, b) => a.avgCostUsd - b.avgCostUsd)
    .map((m) => ({
      name: shortName(m.name),
      "Avg Cost ($)": m.avgCostUsd,
    }));

  const sampleCountData = [...models]
    .sort((a, b) => b.sampleCount - a.sampleCount)
    .map((m) => ({
      name: shortName(m.name),
      "Sample Count": m.sampleCount,
    }));

  return (
    <section className="model-chart-grid">
      <ChartCard
        title="Cost vs Quality"
        insight="Glacier identifies models that are high quality but overpriced, and routes users to better cost-quality options."
      >
        <ResponsiveContainer height={310} width="100%">
          <ScatterChart margin={{ bottom: 18, left: 0, right: 16, top: 8 }}>
            <CartesianGrid stroke="#d8d0c2" strokeDasharray="4 4" />
            <XAxis
              dataKey="cost"
              name="Cost"
              tick={{ fill: "#5f675e", fontSize: 12 }}
              tickFormatter={(value) => `$${(Number(value) / 100).toFixed(2)}`}
              type="number"
            />
            <YAxis
              dataKey="quality"
              domain={[60, 100]}
              name="Quality"
              tick={{ fill: "#5f675e", fontSize: 12 }}
              type="number"
            />
            <Tooltip content={<ScatterTooltip xLabel="Cost" xPrefix="$" xScale={100} yLabel="Quality" />} />
            <Scatter data={costQualityData} fill="#315b47" name="Models">
              {costQualityData.map((entry, index) => (
                <Cell fill={chartColors[index % chartColors.length]} key={entry.name} />
              ))}
            </Scatter>
          </ScatterChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Latency vs Quality"
        insight="Glacier can distinguish premium-but-slow models from models that preserve quality while improving iteration speed."
      >
        <ResponsiveContainer height={310} width="100%">
          <ScatterChart margin={{ bottom: 18, left: 0, right: 16, top: 8 }}>
            <CartesianGrid stroke="#d8d0c2" strokeDasharray="4 4" />
            <XAxis dataKey="latency" name="Latency" tick={{ fill: "#5f675e", fontSize: 12 }} type="number" />
            <YAxis
              dataKey="quality"
              domain={[60, 100]}
              name="Quality"
              tick={{ fill: "#5f675e", fontSize: 12 }}
              type="number"
            />
            <Tooltip content={<ScatterTooltip xLabel="Latency" xSuffix="s" yLabel="Quality" />} />
            <Scatter data={latencyQualityData} fill="#ba563e" name="Models">
              {latencyQualityData.map((entry, index) => (
                <Cell fill={chartColors[index % chartColors.length]} key={entry.name} />
              ))}
            </Scatter>
          </ScatterChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        wide
        title="Model Score by Use Case"
        insight="The market is not one-size-fits-all: Glacier separates product, cinematic, animation, social, and stock strengths."
      >
        <ResponsiveContainer height={360} width="100%">
          <BarChart data={useCaseData} margin={{ bottom: 8, left: 0, right: 18, top: 8 }}>
            <CartesianGrid stroke="#d8d0c2" strokeDasharray="4 4" vertical={false} />
            <XAxis dataKey="name" tick={{ fill: "#5f675e", fontSize: 12 }} />
            <YAxis domain={[0, 100]} tick={{ fill: "#5f675e", fontSize: 12 }} />
            <Tooltip />
            <Legend />
            <Bar dataKey="productAds" fill="#315b47" name="Product Ads" />
            <Bar dataKey="cinematic" fill="#ba563e" name="Cinematic" />
            <Bar dataKey="animation" fill="#d8a735" name="Animation" />
            <Bar dataKey="socialReels" fill="#79a9b7" name="Social Reels" />
            <Bar dataKey="stockFootage" fill="#1f3b31" name="Stock Footage" />
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Recommendation Outcomes"
        insight="Outcome tracking shows the feedback loop Glacier uses to reduce retries and improve future routing decisions."
      >
        <ResponsiveContainer height={300} width="100%">
          <BarChart data={outcomeData} margin={{ bottom: 8, left: 0, right: 18, top: 8 }}>
            <CartesianGrid stroke="#d8d0c2" strokeDasharray="4 4" vertical={false} />
            <XAxis dataKey="name" tick={{ fill: "#5f675e", fontSize: 12 }} />
            <YAxis tick={{ fill: "#5f675e", fontSize: 12 }} />
            <Tooltip />
            <Bar dataKey="value" name="Share">
              {outcomeData.map((entry, index) => (
                <Cell fill={chartColors[index % chartColors.length]} key={entry.name} />
              ))}
            </Bar>
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Provider Failure Rate"
        insight="Provider-level failure signals let Glacier prefer reliable infrastructure before users experience failed generations."
      >
        <ResponsiveContainer height={300} width="100%">
          <BarChart data={providerFailureData} layout="vertical" margin={{ bottom: 8, left: 24, right: 18, top: 8 }}>
            <CartesianGrid stroke="#d8d0c2" strokeDasharray="4 4" horizontal={false} />
            <XAxis tick={{ fill: "#5f675e", fontSize: 12 }} type="number" />
            <YAxis dataKey="name" tick={{ fill: "#5f675e", fontSize: 12 }} type="category" width={132} />
            <Tooltip />
            <Bar dataKey="value" fill="#ba563e" name="Failure rate %" />
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>

      {/* ── Adaptive routing metrics section break ───────────────────────────── */}

      <div className="model-chart-section-break">
        <p className="eyebrow">Adaptive Routing Metrics</p>
        <h2>Observed signals from the bandit pipeline</h2>
        <p>
          Aggregated from <code>routing_events</code> and <code>routing_feedback</code> — reward,
          RLHF preference, provider reliability, and data density per model.
        </p>
      </div>

      <ChartCard
        wide
        title="Avg Reward & RLHF Score by Model"
        insight="Reward combines RLHF preference (60%), latency (20%), and cost (20%). RLHF score is the raw human preference signal from post-generation feedback."
      >
        <ResponsiveContainer height={300} width="100%">
          <BarChart data={rewardRlhfData} margin={{ bottom: 8, left: 0, right: 18, top: 8 }}>
            <CartesianGrid stroke="#d8d0c2" strokeDasharray="4 4" vertical={false} />
            <XAxis dataKey="name" tick={{ fill: "#5f675e", fontSize: 12 }} />
            <YAxis domain={[0, 100]} tick={{ fill: "#5f675e", fontSize: 12 }} tickFormatter={(v) => `${v}%`} />
            <Tooltip formatter={(value) => [`${value}%`]} />
            <Legend />
            <Bar dataKey="Avg Reward" fill="#818cf8" radius={[2, 2, 0, 0]} />
            <Bar dataKey="RLHF Score" fill="#5eead4" radius={[2, 2, 0, 0]} />
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Success Rate vs Error Rate"
        insight="Success rate is the fraction of jobs that reached the succeeded state. Error rate counts provider_error events — a direct signal of upstream instability."
      >
        <ResponsiveContainer height={300} width="100%">
          <BarChart data={reliabilityData} margin={{ bottom: 8, left: 0, right: 18, top: 8 }}>
            <CartesianGrid stroke="#d8d0c2" strokeDasharray="4 4" vertical={false} />
            <XAxis dataKey="name" tick={{ fill: "#5f675e", fontSize: 11 }} />
            <YAxis domain={[0, 100]} tick={{ fill: "#5f675e", fontSize: 12 }} tickFormatter={(v) => `${v}%`} />
            <Tooltip formatter={(value) => [`${value}%`]} />
            <Legend />
            <Bar dataKey="Success Rate" fill="#34d399" radius={[2, 2, 0, 0]} />
            <Bar dataKey="Error Rate" fill="#f87171" radius={[2, 2, 0, 0]} />
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="p95 Latency by Model"
        insight="95th-percentile end-to-end latency from job creation to succeeded state. Glacier uses this to penalise slow models when latency is the operator's priority."
      >
        <ResponsiveContainer height={300} width="100%">
          <BarChart data={p95LatencyData} layout="vertical" margin={{ bottom: 8, left: 16, right: 32, top: 8 }}>
            <CartesianGrid stroke="#d8d0c2" strokeDasharray="4 4" horizontal={false} />
            <XAxis
              tick={{ fill: "#5f675e", fontSize: 12 }}
              tickFormatter={(v) => `${v}s`}
              type="number"
            />
            <YAxis dataKey="name" tick={{ fill: "#5f675e", fontSize: 11 }} type="category" width={96} />
            <Tooltip formatter={(value) => [`${value}s`]} />
            <Bar dataKey="p95 Latency (s)" fill="#d8a735" radius={[0, 2, 2, 0]} />
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        title="Average Cost by Model"
        insight="Average actual cost per generation from observed routing events. Differs from list price — Glacier learns real-world cost through telemetry."
      >
        <ResponsiveContainer height={300} width="100%">
          <BarChart data={avgCostData} layout="vertical" margin={{ bottom: 8, left: 16, right: 40, top: 8 }}>
            <CartesianGrid stroke="#d8d0c2" strokeDasharray="4 4" horizontal={false} />
            <XAxis
              tick={{ fill: "#5f675e", fontSize: 12 }}
              tickFormatter={(v: number) => `$${v.toFixed(2)}`}
              type="number"
            />
            <YAxis dataKey="name" tick={{ fill: "#5f675e", fontSize: 11 }} type="category" width={96} />
            <Tooltip formatter={(value) => [`$${Number(value).toFixed(2)}`]} />
            <Bar dataKey="Avg Cost ($)" fill="#79a9b7" radius={[0, 2, 2, 0]} />
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        wide
        title="Sample Count by Model"
        insight="Number of observed routing decisions per model. Higher sample counts reduce epistemic uncertainty and make reward estimates more reliable."
      >
        <ResponsiveContainer height={240} width="100%">
          <BarChart data={sampleCountData} margin={{ bottom: 8, left: 0, right: 18, top: 8 }}>
            <CartesianGrid stroke="#d8d0c2" strokeDasharray="4 4" vertical={false} />
            <XAxis dataKey="name" tick={{ fill: "#5f675e", fontSize: 12 }} />
            <YAxis tick={{ fill: "#5f675e", fontSize: 12 }} tickFormatter={(v: number) => v.toLocaleString()} />
            <Tooltip formatter={(value) => [Number(value).toLocaleString()]} />
            <Bar dataKey="Sample Count" radius={[2, 2, 0, 0]}>
              {sampleCountData.map((entry, index) => (
                <Cell fill={chartColors[index % chartColors.length]} key={entry.name} />
              ))}
            </Bar>
          </BarChart>
        </ResponsiveContainer>
      </ChartCard>

      <ChartCard
        wide
        title="Use-Case Strength Matrix"
        insight="Each cell shows a model's strength score (0–100) for a given use case. Glacier uses this matrix to route prompts to the model with the highest contextual fit."
      >
        <UseCaseMatrix models={models} />
      </ChartCard>
    </section>
  );
}

// ── Use-case strength matrix ─────────────────────────────────────────────────

const USE_CASE_KEYS: UseCaseKey[] = [
  "productAds",
  "cinematic",
  "animation",
  "socialReels",
  "stockFootage",
];

function UseCaseMatrix({ models }: { models: VideoModel[] }) {
  const sorted = [...models].sort(
    (a, b) =>
      (b.qualityScore * 0.35 + b.reliabilityScore * 0.25 + b.speedScore * 0.2 + b.costEfficiencyScore * 0.2) -
      (a.qualityScore * 0.35 + a.reliabilityScore * 0.25 + a.speedScore * 0.2 + a.costEfficiencyScore * 0.2),
  );

  return (
    <div className="use-case-matrix">
      <div className="matrix-header">
        <div className="matrix-row-label" />
        {USE_CASE_KEYS.map((uc) => (
          <div className="matrix-col-label" key={uc}>
            {useCaseLabels[uc]}
          </div>
        ))}
      </div>
      {sorted.map((model) => (
        <div className="matrix-row" key={model.id}>
          <div className="matrix-row-label">{shortName(model.name)}</div>
          {USE_CASE_KEYS.map((uc) => {
            const score = model.useCaseStrengths[uc];
            const isBest = score >= 90;
            return (
              <div
                className={`matrix-cell${isBest ? " matrix-cell-best" : ""}`}
                key={uc}
                style={{ "--score": score / 100 } as React.CSSProperties}
                title={`${model.name} · ${useCaseLabels[uc]}: ${score}/100`}
              >
                <span className="matrix-score">{score}</span>
                {isBest && <span className="matrix-best-pip" aria-hidden="true" />}
              </div>
            );
          })}
        </div>
      ))}
    </div>
  );
}

// ── Shared helpers ───────────────────────────────────────────────────────────

function ChartCard({
  children,
  insight,
  title,
  wide = false,
}: {
  children: React.ReactNode;
  insight: string;
  title: string;
  wide?: boolean;
}) {
  return (
    <article className={wide ? "model-chart-card wide" : "model-chart-card"}>
      <div className="section-heading compact">
        <p className="eyebrow">Chart</p>
        <h2>{title}</h2>
      </div>
      {children}
      <p className="chart-insight">{insight}</p>
    </article>
  );
}

function ScatterTooltip({
  active,
  payload,
  xLabel,
  xPrefix = "",
  xScale = 1,
  xSuffix = "",
  yLabel,
}: {
  active?: boolean;
  payload?: Array<{ payload: Record<string, string | number> }>;
  xLabel: string;
  xPrefix?: string;
  xScale?: number;
  xSuffix?: string;
  yLabel: string;
}) {
  if (!active || !payload?.[0]) {
    return null;
  }

  const item = payload[0].payload;
  const xValue = Number(item.cost ?? item.latency ?? 0) / xScale;

  return (
    <div className="chart-tooltip">
      <strong>{item.name}</strong>
      <span>
        {xLabel}: {xPrefix}
        {xValue.toFixed(xScale === 1 ? 0 : 2)}
        {xSuffix}
      </span>
      <span>{yLabel}: {item.quality}</span>
      {item.reliability ? <span>Reliability: {item.reliability}</span> : null}
    </div>
  );
}

function shortName(name: string) {
  const overrides: Record<string, string> = {
    "Stable Video Diffusion": "Stable Video",
    "Luma Dream Machine": "Luma Dream",
  };
  return overrides[name] ?? name.replace("Glacier ", "").replace("Premium ", "");
}
