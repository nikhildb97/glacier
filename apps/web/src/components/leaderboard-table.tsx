import type { UseCaseKey, VideoModel } from "@/lib/mock-data";

type LeaderboardCategory = {
  id: string;
  title: string;
  description: string;
  entries: Array<{
    model: VideoModel;
    score: number;
    reason: string;
  }>;
};

export function LeaderboardTable({ models }: { models: VideoModel[] }) {
  const categories = buildLeaderboardCategories(models);

  return (
    <section className="leaderboard-page">
      <article className="benchmark-explainer">
        <p className="eyebrow">Glacier ranking logic</p>
        <h2>Benchmarks are not enough to route production workloads.</h2>
        <p>
          Public benchmarks show model quality, but Glacier combines benchmark-style capability
          scores with cost, latency, reliability, and user feedback to decide which model should
          actually be used.
        </p>
      </article>

      <div className="leaderboard-category-grid">
        {categories.map((category) => (
          <article className="leaderboard-category-card" key={category.id}>
            <div className="category-card-header">
              <div>
                <p className="eyebrow">Leaderboard</p>
                <h2>{category.title}</h2>
              </div>
              <p>{category.description}</p>
            </div>

            <div className="category-entry-list">
              {category.entries.map((entry, index) => (
                <div className="category-entry" key={entry.model.id}>
                  <span className="category-rank">#{index + 1}</span>
                  <div className="category-model">
                    <strong>{entry.model.name}</strong>
                    <span>{entry.model.provider}</span>
                  </div>
                  <div className="category-score">
                    <span>Score</span>
                    <strong>{entry.score}</strong>
                  </div>
                  <div className="category-use-case">
                    <span>Best use case</span>
                    <strong>{entry.model.bestFor}</strong>
                  </div>
                  <p>{entry.reason}</p>
                </div>
              ))}
            </div>
          </article>
        ))}
      </div>
    </section>
  );
}

function buildLeaderboardCategories(models: VideoModel[]): LeaderboardCategory[] {
  return [
    {
      id: "overall",
      title: "Best Overall",
      description: "Best aggregate routing value across capability, cost, latency, and reliability.",
      entries: rankModels(models, getOverallScore, (model) =>
        `${model.name} balances quality, reliability, speed, and cost better than the broader pool.`,
      ),
    },
    {
      id: "product-ads",
      title: "Best for Product Ads",
      description: "Highest fit for commercial product prompts and product realism.",
      entries: rankUseCase(models, "productAds", "product-ad capability"),
    },
    {
      id: "cinematic",
      title: "Best for Cinematic B-roll",
      description: "Strongest cinematic motion, lighting, and stock-style visual quality.",
      entries: rankUseCase(models, "cinematic", "cinematic capability"),
    },
    {
      id: "social-reels",
      title: "Best for Social Reels",
      description: "Best fit for fast vertical clips and social campaign iteration.",
      entries: rankUseCase(models, "socialReels", "social reel capability"),
    },
    {
      id: "animation",
      title: "Best for Animation",
      description: "Highest strength for animation, stylized motion, and explainers.",
      entries: rankUseCase(models, "animation", "animation capability"),
    },
    {
      id: "under-50-cents",
      title: "Best Under $0.50",
      description: "Low-cost models that remain usable for simulation and draft generation.",
      entries: rankModels(
        models.filter((model) => model.costPerGenerationCents <= 50),
        (model) => Math.round(model.qualityScore * 0.45 + model.costEfficiencyScore * 0.55),
        (model) =>
          `${model.name} stays below $0.50 while maintaining enough quality for low-cost evaluation.`,
      ),
    },
    {
      id: "fastest-reliable",
      title: "Fastest Reliable",
      description: "Speed leaders with enough reliability for practical routing.",
      entries: rankModels(
        models.filter((model) => model.reliabilityScore >= 90),
        (model) => Math.round(model.speedScore * 0.6 + model.reliabilityScore * 0.4),
        (model) =>
          `${model.name} pairs a ${model.speedScore}/100 speed score with ${model.reliabilityScore}/100 reliability.`,
      ),
    },
    {
      id: "most-reliable",
      title: "Most Reliable",
      description: "Models Glacier would trust when failed generations are expensive.",
      entries: rankModels(
        models,
        (model) => model.reliabilityScore,
        (model) =>
          `${model.name} ranks highly because reliability reduces retries, failed jobs, and user churn.`,
      ),
    },
  ];
}

function rankUseCase(models: VideoModel[], useCase: UseCaseKey, label: string) {
  return rankModels(
    models,
    (model) => model.useCaseStrengths[useCase],
    (model) =>
      `${model.name} ranks here with ${model.useCaseStrengths[useCase]}/100 ${label}, before cost and reliability tradeoffs are applied.`,
  );
}

function rankModels(
  models: VideoModel[],
  getScore: (model: VideoModel) => number,
  getReason: (model: VideoModel) => string,
) {
  return [...models]
    .sort((left, right) => getScore(right) - getScore(left))
    .slice(0, 3)
    .map((model) => ({
      model,
      score: getScore(model),
      reason: getReason(model),
    }));
}

function getOverallScore(model: VideoModel) {
  return Math.round(
    model.qualityScore * 0.35 +
      model.reliabilityScore * 0.25 +
      model.speedScore * 0.2 +
      model.costEfficiencyScore * 0.2,
  );
}
