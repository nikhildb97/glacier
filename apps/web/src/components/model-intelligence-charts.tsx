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
import type { OverviewMetrics, VideoModel } from "@/lib/mock-data";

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
    </section>
  );
}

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
  return name.replace("Glacier ", "").replace("Premium ", "Premium");
}
