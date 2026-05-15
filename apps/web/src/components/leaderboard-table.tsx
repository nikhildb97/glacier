"use client";

import { useState } from "react";
import { useCaseLabels, type UseCaseKey, type VideoModel } from "@/lib/mock-data";

type FilterKey =
  | "all"
  | "cinematic"
  | "product-ads"
  | "social-reels"
  | "character-consistency"
  | "motion-heavy"
  | "low-cost"
  | "fastest";

type SortKey =
  | "avg-reward"
  | "quality"
  | "cost-efficiency"
  | "latency"
  | "reliability"
  | "rlhf";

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

const filterOptions: Array<{ key: FilterKey; label: string }> = [
  { key: "all", label: "All models" },
  { key: "cinematic", label: "Cinematic" },
  { key: "product-ads", label: "Product ads" },
  { key: "social-reels", label: "Social reels" },
  { key: "character-consistency", label: "Character consistency" },
  { key: "motion-heavy", label: "Motion-heavy" },
  { key: "low-cost", label: "Low-cost" },
  { key: "fastest", label: "Fastest" },
];

const sortOptions: Array<{ key: SortKey; label: string }> = [
  { key: "avg-reward", label: "Avg reward" },
  { key: "quality", label: "Quality" },
  { key: "cost-efficiency", label: "Cost efficiency" },
  { key: "latency", label: "Latency" },
  { key: "reliability", label: "Reliability" },
  { key: "rlhf", label: "RLHF" },
];

export function LeaderboardTable({ models }: { models: VideoModel[] }) {
  const [activeFilter, setActiveFilter] = useState<FilterKey>("all");
  const [sortKey, setSortKey] = useState<SortKey>("avg-reward");

  const filteredModels = applySort(applyFilter(models, activeFilter), sortKey);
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

      <div className="leaderboard-controls">
        <div className="leaderboard-filter-bar">
          {filterOptions.map((f) => (
            <button
              key={f.key}
              className={`leaderboard-filter-chip${activeFilter === f.key ? " active" : ""}`}
              onClick={() => setActiveFilter(f.key)}
              type="button"
            >
              {f.label}
            </button>
          ))}
        </div>
        <div className="leaderboard-sort-bar">
          <span>Sort by</span>
          {sortOptions.map((s) => (
            <button
              key={s.key}
              className={`leaderboard-sort-btn${sortKey === s.key ? " active" : ""}`}
              onClick={() => setSortKey(s.key)}
              type="button"
            >
              {s.label}
            </button>
          ))}
        </div>
      </div>

      <div className="leaderboard-ranked-table" role="table" aria-label="Ranked model table">
        <div className="leaderboard-ranked-row header" role="row">
          <span role="columnheader">#</span>
          <span role="columnheader">Model</span>
          <span role="columnheader">Provider</span>
          <span role="columnheader">Avg reward</span>
          <span role="columnheader">Quality</span>
          <span role="columnheader">Cost eff.</span>
          <span role="columnheader">Latency p95</span>
          <span role="columnheader">Reliability</span>
          <span role="columnheader">RLHF</span>
          <span role="columnheader">Best use cases</span>
        </div>
        {filteredModels.map((model, i) => (
          <div className="leaderboard-ranked-row" role="row" key={model.id}>
            <span className="leaderboard-ranked-rank" role="cell">{i + 1}</span>
            <strong role="cell">{model.name}</strong>
            <span role="cell">{model.provider}</span>
            <ScoreCell value={Math.round(model.avgReward * 100)} label="%" />
            <ScoreCell value={model.qualityScore} />
            <ScoreCell value={model.costEfficiencyScore} />
            <span className="mono-cell" role="cell">{(model.p95LatencyMs / 1000).toFixed(0)}s</span>
            <ScoreCell value={model.reliabilityScore} />
            <ScoreCell value={Math.round(model.avgRlhfScore * 100)} label="%" />
            <div className="leaderboard-use-case-tags" role="cell">
              {model.bestUseCases.map((uc) => (
                <span key={uc}>{useCaseLabels[uc]}</span>
              ))}
            </div>
          </div>
        ))}
      </div>

      {activeFilter === "all" && (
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
      )}
    </section>
  );
}

function ScoreCell({ value, label = "" }: { value: number; label?: string }) {
  return (
    <div className="leaderboard-score-cell" role="cell">
      <meter max={100} value={value} />
      <strong>
        {value}
        {label}
      </strong>
    </div>
  );
}

function applyFilter(models: VideoModel[], filter: FilterKey): VideoModel[] {
  switch (filter) {
    case "cinematic":
      return models.filter((m) => m.useCaseStrengths.cinematic >= 80);
    case "product-ads":
      return models.filter((m) => m.useCaseStrengths.productAds >= 80);
    case "social-reels":
      return models.filter((m) => m.useCaseStrengths.socialReels >= 75);
    case "character-consistency":
      return models.filter((m) => m.useCaseStrengths.animation >= 70);
    case "motion-heavy":
      return models.filter((m) => m.useCaseStrengths.cinematic >= 85);
    case "low-cost":
      return models.filter((m) => m.avgCostUsd <= 0.75);
    case "fastest":
      return models.filter((m) => m.speedScore >= 80);
    default:
      return models;
  }
}

function applySort(models: VideoModel[], sort: SortKey): VideoModel[] {
  return [...models].sort((a, b) => {
    switch (sort) {
      case "avg-reward":
        return b.avgReward - a.avgReward;
      case "quality":
        return b.qualityScore - a.qualityScore;
      case "cost-efficiency":
        return b.costEfficiencyScore - a.costEfficiencyScore;
      case "latency":
        return a.p95LatencyMs - b.p95LatencyMs;
      case "reliability":
        return b.reliabilityScore - a.reliabilityScore;
      case "rlhf":
        return b.avgRlhfScore - a.avgRlhfScore;
    }
  });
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
      id: "avg-reward",
      title: "Highest Avg Reward",
      description: "Top models by composite RLHF + cost + latency reward signal from routing decisions.",
      entries: rankModels(
        models,
        (model) => Math.round(model.avgReward * 100),
        (model) =>
          `${model.name} earned ${(model.avgReward * 100).toFixed(1)}% average reward across ${model.sampleCount.toLocaleString()} routing decisions.`,
      ),
    },
    {
      id: "rlhf",
      title: "Highest RLHF Score",
      description: "Strongest human preference signal from user ratings and feedback.",
      entries: rankModels(
        models,
        (model) => Math.round(model.avgRlhfScore * 100),
        (model) =>
          `${model.name} achieved ${(model.avgRlhfScore * 100).toFixed(1)}% RLHF score — users prefer its outputs.`,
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
