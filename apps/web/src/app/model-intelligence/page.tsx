import { DemoShell } from "@/components/demo-shell";
import { ModelIntelligenceCharts } from "@/components/model-intelligence-charts";
import { SimulationModeBanner } from "@/components/simulation-mode-banner";
import { VCDemoNote } from "@/components/vc-demo-mode";
import {
  getAllModels,
  getLeaderboard,
  getOverviewMetrics,
  type UseCaseKey,
  type VideoModel,
} from "@/lib/mock-data";

type LeaderboardSection = {
  title: string;
  description: string;
  models: VideoModel[];
};

const formatMoney = (cents: number) => `$${(cents / 100).toFixed(2)}`;

export default function ModelIntelligencePage() {
  const models = getAllModels();
  const metrics = getOverviewMetrics();
  const leaderboard = getLeaderboard();
  const avgCost = Math.round(
    models.reduce((sum, model) => sum + model.costPerGenerationCents, 0) / models.length,
  );
  const avgQuality = Math.round(
    models.reduce((sum, model) => sum + model.qualityScore, 0) / models.length,
  );
  const cheapest = [...models].sort(
    (left, right) => left.costPerGenerationCents - right.costPerGenerationCents,
  )[0];
  const premium = [...models].sort(
    (left, right) => right.costPerGenerationCents - left.costPerGenerationCents,
  )[0];
  const highestQuality = [...models].sort(
    (left, right) => right.qualityScore - left.qualityScore,
  )[0];
  const highestReliability = [...models].sort(
    (left, right) => right.reliabilityScore - left.reliabilityScore,
  )[0];
  const providers = new Set(models.map((model) => model.provider));
  const costSavedVsPremium = Math.round(
    ((premium.costPerGenerationCents - avgCost) / premium.costPerGenerationCents) * 100,
  );

  // Adaptive routing metrics
  const totalSamples = models.reduce((sum, m) => sum + m.sampleCount, 0);
  const avgFleetReward = models.reduce((sum, m) => sum + m.avgReward, 0) / models.length;
  const avgFleetRlhf = models.reduce((sum, m) => sum + m.avgRlhfScore, 0) / models.length;
  const bestRewardModel = [...models].sort((a, b) => b.avgReward - a.avgReward)[0];
  const highestSuccessModel = [...models].sort((a, b) => b.successRate - a.successRate)[0];
  const lowestErrorModel = [...models].sort((a, b) => a.errorRate - b.errorRate)[0];
  const lowestUncertaintyModel = [...models].sort((a, b) => a.uncertainty - b.uncertainty)[0];
  const feedbackMetrics = [
    { label: "User ratings collected", value: "12,840" },
    { label: "Routing success rate", value: `${metrics.routingSuccessRate}%` },
    { label: "Regeneration rate", value: `${metrics.regenerationRate}%` },
    { label: "Most improved model", value: "Glacier Product Pro" },
    { label: "Strongest learning signal", value: "Product ads" },
  ];
  const feedbackFlow = [
    "Prompt type",
    "Selected model",
    "User rating",
    "Score adjustment",
    "Better future recommendation",
  ];
  const feedbackEvents = [
    {
      model: "glacier-product-pro",
      change: "+4.2",
      context: "Improved for product ads",
      tone: "positive",
    },
    {
      model: "glacier-fast-social",
      change: "+3.1",
      context: "Improved for social reels",
      tone: "positive",
    },
    {
      model: "glacier-animation-style",
      change: "-2.0",
      context: "Decreased for photorealistic product ads",
      tone: "negative",
    },
  ];
  const sections: LeaderboardSection[] = [
    {
      title: "Best Overall",
      description: "Composite routing value across quality, reliability, speed, and cost.",
      models: leaderboard.slice(0, 3),
    },
    {
      title: "Best for Product Ads",
      description: "Strongest product realism and commercial prompt fit.",
      models: rankByUseCase(models, "productAds"),
    },
    {
      title: "Best for Cinematic B-roll",
      description: "Highest cinematic quality for brand films, b-roll, and premium motion.",
      models: rankByUseCase(models, "cinematic"),
    },
    {
      title: "Best for Social Reels",
      description: "Fast vertical output for iteration-heavy social creative.",
      models: rankByUseCase(models, "socialReels"),
    },
    {
      title: "Best for Animation",
      description: "Most reliable stylized and animation-first model choices.",
      models: rankByUseCase(models, "animation"),
    },
    {
      title: "Cheapest Usable",
      description: "Lowest-cost models that still clear the demo quality bar.",
      models: [...models]
        .filter((model) => model.qualityScore >= 75)
        .sort((left, right) => left.costPerGenerationCents - right.costPerGenerationCents)
        .slice(0, 3),
    },
    {
      title: "Fastest Reliable",
      description: "Best speed among models with reliability above 90.",
      models: [...models]
        .filter((model) => model.reliabilityScore >= 90)
        .sort((left, right) => right.speedScore - left.speedScore)
        .slice(0, 3),
    },
  ];

  return (
    <DemoShell activePath="/model-intelligence">
      <section className="page-header intelligence-console-header">
        <p className="eyebrow">Model Intelligence</p>
        <h1>Glacier understands the video model market.</h1>
        <p>
          A simulated intelligence console for tracking model capability, cost, quality,
          reliability, and routing value across the video generation market.
        </p>
      </section>

      <VCDemoNote>
        This dashboard shows the data moat: model capability scores, pricing, latency,
        reliability, and feedback outcomes.
      </VCDemoNote>

      <SimulationModeBanner />

      <section className="intelligence-overview-grid" aria-label="Model intelligence overview">
        <IntelMetric label="Total recommendations" value={metrics.totalRecommendations.toLocaleString()} />
        <IntelMetric label="Routing success rate" value={`${metrics.routingSuccessRate}%`} />
        <IntelMetric label="Average cost saved" value={`${metrics.averageCostSaved}%`} />
        <IntelMetric label="Average latency saved" value={`${metrics.averageLatencySaved}%`} />
        <IntelMetric label="Average confidence" value={`${metrics.averageConfidence}%`} />
        <IntelMetric label="Models tracked" value={String(metrics.totalModelsTracked)} />
        <IntelMetric label="Total samples observed" value={totalSamples.toLocaleString()} />
        <IntelMetric label="Fleet avg reward" value={`${(avgFleetReward * 100).toFixed(1)}%`} />
        <IntelMetric label="Fleet avg RLHF" value={`${(avgFleetRlhf * 100).toFixed(1)}%`} />
      </section>

      <ModelIntelligenceCharts models={models} metrics={metrics} />

      <section className="intelligence-console-section">
        <div className="section-heading compact">
          <p className="eyebrow">Model leaderboard</p>
          <h2>Best model by job type</h2>
        </div>
        <div className="intelligence-leaderboard-grid">
          {sections.map((section) => (
            <article className="intelligence-rank-card" key={section.title}>
              <div>
                <h3>{section.title}</h3>
                <p>{section.description}</p>
              </div>
              <ol>
                {section.models.map((model) => (
                  <li key={model.id}>
                    <span>{model.name}</span>
                    <strong>{getGlacierScore(model)}</strong>
                  </li>
                ))}
              </ol>
            </article>
          ))}
        </div>
      </section>

      <section className="intelligence-split-grid">
        <IntelPanel eyebrow="Cost Intelligence" title="Spend decisions before generation">
          <IntelFact label="Average provider cost" value={formatMoney(avgCost)} />
          <IntelFact label="Cheapest usable model" value={cheapest.name} />
          <IntelFact label="Most expensive premium model" value={premium.name} />
          <IntelFact label="Estimated cost saved vs premium baseline" value={`${costSavedVsPremium}%`} />
        </IntelPanel>

        <IntelPanel eyebrow="Quality Intelligence" title="Quality and regeneration risk">
          <IntelFact label="Average quality score" value={`${avgQuality}/100`} />
          <IntelFact label="Highest quality model" value={highestQuality.name} />
          <IntelFact label="Highest reliability model" value={highestReliability.name} />
          <IntelFact label="Regeneration rate" value={`${metrics.regenerationRate}%`} />
        </IntelPanel>

        <IntelPanel eyebrow="Market Intelligence" title="Model market coverage">
          <IntelFact label="Tracked models" value={String(models.length)} />
          <IntelFact label="Tracked providers" value={String(providers.size)} />
          <IntelFact label="New models added this month" value="3 simulated imports" />
          <IntelFact label="Benchmark/import story" value="Provider evals and feedback imports queued" />
        </IntelPanel>

        <IntelPanel eyebrow="Adaptive Intelligence" title="Bandit routing signals">
          <IntelFact label="Best avg reward" value={`${bestRewardModel.name} — ${(bestRewardModel.avgReward * 100).toFixed(1)}%`} />
          <IntelFact label="Highest success rate" value={`${highestSuccessModel.name} — ${(highestSuccessModel.successRate * 100).toFixed(0)}%`} />
          <IntelFact label="Lowest error rate" value={`${lowestErrorModel.name} — ${(lowestErrorModel.errorRate * 100).toFixed(0)}%`} />
          <IntelFact label="Most confident estimate" value={`${lowestUncertaintyModel.name} — ${lowestUncertaintyModel.sampleCount.toLocaleString()} samples`} />
          <IntelFact label="Total observed decisions" value={totalSamples.toLocaleString()} />
        </IntelPanel>
      </section>

      <section className="feedback-learning-section">
        <div className="section-heading compact">
          <p className="eyebrow">Feedback Learning</p>
          <h2>Every generation improves future routing.</h2>
        </div>

        <div className="feedback-learning-grid">
          {feedbackMetrics.map((metric) => (
            <article className="feedback-metric-card" key={metric.label}>
              <span>{metric.label}</span>
              <strong>{metric.value}</strong>
            </article>
          ))}
        </div>

        <div className="feedback-flow" aria-label="Feedback improves routing flow">
          {feedbackFlow.map((step, index) => (
            <div className="feedback-flow-step" key={step}>
              <span>{String(index + 1).padStart(2, "0")}</span>
              <strong>{step}</strong>
            </div>
          ))}
        </div>

        <div className="feedback-events">
          {feedbackEvents.map((event) => (
            <article className={`feedback-event ${event.tone}`} key={event.model}>
              <span>{event.model}</span>
              <strong>{event.change} points</strong>
              <p>{event.context}</p>
            </article>
          ))}
        </div>

        <p className="feedback-learning-copy">
          Every generation teaches Glacier which model works best for each use case. Over time,
          Glacier builds a proprietary routing dataset across cost, latency, quality, and user
          preference.
        </p>
      </section>

      <section className="model-intelligence-table-section">
        <div className="section-heading compact">
          <p className="eyebrow">Model registry</p>
          <h2>Capability, cost, speed, and routing value</h2>
        </div>
        <div className="model-intelligence-table" role="table" aria-label="Model intelligence table">
          <div className="model-intelligence-row header" role="row">
            <span role="columnheader">Model</span>
            <span role="columnheader">Provider</span>
            <span role="columnheader">Best for</span>
            <span role="columnheader">Weakness</span>
            <span role="columnheader">Cost</span>
            <span role="columnheader">Speed</span>
            <span role="columnheader">Quality</span>
            <span role="columnheader">Reliability</span>
            <span role="columnheader">Glacier score</span>
          </div>
          {models
            .sort((left, right) => getGlacierScore(right) - getGlacierScore(left))
            .map((model) => (
              <div className="model-intelligence-row" role="row" key={model.id}>
                <strong role="cell">{model.name}</strong>
                <span role="cell">{model.provider}</span>
                <span role="cell">{model.bestFor}</span>
                <span role="cell">{model.weakness}</span>
                <span role="cell">{formatMoney(model.costPerGenerationCents)}</span>
                <ScoreMeter value={model.speedScore} />
                <ScoreMeter value={model.qualityScore} />
                <ScoreMeter value={model.reliabilityScore} />
                <ScoreMeter value={getGlacierScore(model)} />
              </div>
            ))}
        </div>
      </section>
    </DemoShell>
  );
}

function rankByUseCase(models: VideoModel[], useCase: UseCaseKey) {
  return [...models]
    .sort((left, right) => right.useCaseStrengths[useCase] - left.useCaseStrengths[useCase])
    .slice(0, 3);
}

function getGlacierScore(model: VideoModel) {
  return Math.round(
    model.qualityScore * 0.35 +
      model.reliabilityScore * 0.25 +
      model.speedScore * 0.2 +
      model.costEfficiencyScore * 0.2,
  );
}

function IntelMetric({ label, value }: { label: string; value: string }) {
  return (
    <article className="intel-metric-card">
      <span>{label}</span>
      <strong>{value}</strong>
    </article>
  );
}

function IntelPanel({
  eyebrow,
  title,
  children,
}: {
  eyebrow: string;
  title: string;
  children: React.ReactNode;
}) {
  return (
    <article className="intel-panel">
      <p className="eyebrow">{eyebrow}</p>
      <h2>{title}</h2>
      <div>{children}</div>
    </article>
  );
}

function IntelFact({ label, value }: { label: string; value: string }) {
  return (
    <div className="intel-fact">
      <span>{label}</span>
      <strong>{value}</strong>
    </div>
  );
}

function ScoreMeter({ value }: { value: number }) {
  return (
    <div className="table-score-cell" role="cell">
      <meter max={100} value={value} />
      <strong>{value}</strong>
    </div>
  );
}
