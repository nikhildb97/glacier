export type UseCaseKey =
  | "productAds"
  | "cinematic"
  | "animation"
  | "socialReels"
  | "stockFootage";

export type SupportedAspectRatio = "16:9" | "9:16" | "1:1" | "4:5" | "21:9";
export type SupportedInputType = "text" | "image" | "reference_video";

export type VideoModel = {
  id: string;
  name: string;
  provider: string;
  bestFor: string;
  weakness: string;
  useCaseStrengths: Record<UseCaseKey, number>;
  costPerGenerationCents: number;
  estimatedLatencySeconds: number;
  qualityScore: number;
  reliabilityScore: number;
  speedScore: number;
  costEfficiencyScore: number;
  apiAvailable: boolean;
  supportedAspectRatios: SupportedAspectRatio[];
  supportedInputTypes: SupportedInputType[];
  maxDurationSeconds: number;
  description: string;
  // Adaptive routing observability fields (sourced from routing_events + routing_feedback)
  avgReward: number;        // 0–1  composite RLHF + latency + cost reward
  avgRlhfScore: number;     // 0–1  human preference signal
  successRate: number;      // 0–1  fraction of jobs that reached succeeded state
  errorRate: number;        // 0–1  fraction of jobs with provider_error = true
  p95LatencyMs: number;     // 95th-percentile end-to-end latency in ms
  avgCostUsd: number;       // average actual cost per generation in USD
  sampleCount: number;      // number of observed routing decisions
  uncertainty: number;      // 0–1  epistemic uncertainty from bandit reward model
  bestUseCases: UseCaseKey[];  // ordered list of use cases where this model excels
  weaknesses: string[];        // known failure modes, human-readable
};

export type OverviewMetrics = {
  totalRecommendations: number;
  routingSuccessRate: number;
  regenerationRate: number;
  averageCostSaved: number;
  averageLatencySaved: number;
  averageConfidence: number;
  totalModelsTracked: number;
  totalProvidersTracked: number;
};

export type LeaderboardEntry = VideoModel & {
  rank: number;
  overallScore: number;
};

export type CostQualityDatum = {
  id: string;
  name: string;
  provider: string;
  costPerGenerationCents: number;
  qualityScore: number;
  costEfficiencyScore: number;
};

export type LatencyQualityDatum = {
  id: string;
  name: string;
  provider: string;
  estimatedLatencySeconds: number;
  qualityScore: number;
  speedScore: number;
};

export type UseCaseScoreDatum = {
  id: string;
  name: string;
  provider: string;
} & Record<UseCaseKey, number>;

export const useCaseLabels: Record<UseCaseKey, string> = {
  productAds: "Product ads",
  cinematic: "Cinematic",
  animation: "Animation",
  socialReels: "Social reels",
  stockFootage: "Stock footage",
};

const models: VideoModel[] = [
  {
    id: "runway-gen3",
    name: "Runway Gen-3",
    provider: "Runway",
    bestFor: "Cinematic product ads",
    weakness: "Highest cost per generation",
    useCaseStrengths: {
      productAds: 94,
      cinematic: 96,
      animation: 66,
      socialReels: 76,
      stockFootage: 88,
    },
    costPerGenerationCents: 142,
    estimatedLatencySeconds: 48,
    qualityScore: 94,
    reliabilityScore: 92,
    speedScore: 64,
    costEfficiencyScore: 60,
    apiAvailable: true,
    supportedAspectRatios: ["16:9", "9:16", "1:1", "4:5", "21:9"],
    supportedInputTypes: ["text", "image", "reference_video"],
    maxDurationSeconds: 16,
    description:
      "Industry-leading cinematic motion and camera control for premium brand films, product showcases, and high-fidelity visual narratives.",
    avgReward: 0.82,
    avgRlhfScore: 0.85,
    successRate: 0.91,
    errorRate: 0.05,
    p95LatencyMs: 72000,
    avgCostUsd: 1.42,
    sampleCount: 3241,
    uncertainty: 0.18,
    bestUseCases: ["cinematic", "productAds"],
    weaknesses: ["Highest cost per generation", "Slow for rapid iteration"],
  },
  {
    id: "kling-2",
    name: "Kling 2.0",
    provider: "Kling",
    bestFor: "Motion realism & live-action style",
    weakness: "Slower inference",
    useCaseStrengths: {
      productAds: 86,
      cinematic: 90,
      animation: 72,
      socialReels: 80,
      stockFootage: 84,
    },
    costPerGenerationCents: 120,
    estimatedLatencySeconds: 55,
    qualityScore: 91,
    reliabilityScore: 90,
    speedScore: 58,
    costEfficiencyScore: 68,
    apiAvailable: true,
    supportedAspectRatios: ["16:9", "9:16", "1:1", "4:5"],
    supportedInputTypes: ["text", "image"],
    maxDurationSeconds: 16,
    description:
      "Exceptional physics-based motion realism for live-action footage, product interaction scenes, and natural human movement sequences.",
    avgReward: 0.79,
    avgRlhfScore: 0.81,
    successRate: 0.89,
    errorRate: 0.06,
    p95LatencyMs: 84000,
    avgCostUsd: 1.20,
    sampleCount: 2187,
    uncertainty: 0.21,
    bestUseCases: ["cinematic", "socialReels"],
    weaknesses: ["Slower inference", "Higher cost than budget tier"],
  },
  {
    id: "pika-2",
    name: "Pika 2.0",
    provider: "Pika Labs",
    bestFor: "Short-form social content",
    weakness: "Limited max duration",
    useCaseStrengths: {
      productAds: 74,
      cinematic: 70,
      animation: 88,
      socialReels: 95,
      stockFootage: 72,
    },
    costPerGenerationCents: 62,
    estimatedLatencySeconds: 25,
    qualityScore: 82,
    reliabilityScore: 91,
    speedScore: 96,
    costEfficiencyScore: 90,
    apiAvailable: true,
    supportedAspectRatios: ["9:16", "1:1", "4:5", "16:9"],
    supportedInputTypes: ["text", "image"],
    maxDurationSeconds: 8,
    description:
      "Fast, cost-effective generation optimized for short-form social reels, animated clips, and rapid creative iteration at scale.",
    avgReward: 0.74,
    avgRlhfScore: 0.76,
    successRate: 0.92,
    errorRate: 0.04,
    p95LatencyMs: 38000,
    avgCostUsd: 0.62,
    sampleCount: 4812,
    uncertainty: 0.14,
    bestUseCases: ["socialReels", "animation"],
    weaknesses: ["Limited max duration", "Less control over cinematic framing"],
  },
  {
    id: "luma-dream",
    name: "Luma Dream Machine",
    provider: "Luma AI",
    bestFor: "Fast iteration & photorealistic scenes",
    weakness: "Less prompt flexibility",
    useCaseStrengths: {
      productAds: 80,
      cinematic: 85,
      animation: 78,
      socialReels: 82,
      stockFootage: 86,
    },
    costPerGenerationCents: 95,
    estimatedLatencySeconds: 31,
    qualityScore: 86,
    reliabilityScore: 89,
    speedScore: 87,
    costEfficiencyScore: 82,
    apiAvailable: true,
    supportedAspectRatios: ["16:9", "9:16", "1:1"],
    supportedInputTypes: ["text", "image"],
    maxDurationSeconds: 10,
    description:
      "Photorealistic output with strong scene coherence and fast turnaround for product photography-style motion and architectural shots.",
    avgReward: 0.76,
    avgRlhfScore: 0.78,
    successRate: 0.88,
    errorRate: 0.07,
    p95LatencyMs: 48000,
    avgCostUsd: 0.95,
    sampleCount: 1893,
    uncertainty: 0.22,
    bestUseCases: ["stockFootage", "cinematic"],
    weaknesses: ["Less prompt flexibility", "Inconsistent composition on complex scenes"],
  },
  {
    id: "stable-video",
    name: "Stable Video Diffusion",
    provider: "Stability AI",
    bestFor: "Budget-conscious prototyping",
    weakness: "Lower production polish",
    useCaseStrengths: {
      productAds: 68,
      cinematic: 68,
      animation: 75,
      socialReels: 82,
      stockFootage: 76,
    },
    costPerGenerationCents: 30,
    estimatedLatencySeconds: 40,
    qualityScore: 76,
    reliabilityScore: 84,
    speedScore: 84,
    costEfficiencyScore: 97,
    apiAvailable: true,
    supportedAspectRatios: ["16:9", "9:16", "1:1"],
    supportedInputTypes: ["text"],
    maxDurationSeconds: 6,
    description:
      "Open-weight model ideal for rapid drafts, internal previews, and budget-sensitive campaigns where cost efficiency is the top priority.",
    avgReward: 0.63,
    avgRlhfScore: 0.64,
    successRate: 0.85,
    errorRate: 0.09,
    p95LatencyMs: 60000,
    avgCostUsd: 0.30,
    sampleCount: 2956,
    uncertainty: 0.28,
    bestUseCases: ["socialReels", "stockFootage"],
    weaknesses: ["Lower production polish", "Weak prompt adherence on complex scenes", "Short max duration"],
  },
  {
    id: "hailuo-ai",
    name: "Hailuo AI",
    provider: "MiniMax",
    bestFor: "Balanced quality-cost routing",
    weakness: "Not a specialist in any single category",
    useCaseStrengths: {
      productAds: 84,
      cinematic: 86,
      animation: 78,
      socialReels: 85,
      stockFootage: 82,
    },
    costPerGenerationCents: 110,
    estimatedLatencySeconds: 38,
    qualityScore: 88,
    reliabilityScore: 93,
    speedScore: 82,
    costEfficiencyScore: 79,
    apiAvailable: true,
    supportedAspectRatios: ["16:9", "9:16", "1:1", "4:5"],
    supportedInputTypes: ["text", "image"],
    maxDurationSeconds: 12,
    description:
      "High-reliability general-purpose model with strong cross-category performance and consistent output quality across diverse prompt types.",
    avgReward: 0.77,
    avgRlhfScore: 0.79,
    successRate: 0.91,
    errorRate: 0.05,
    p95LatencyMs: 56000,
    avgCostUsd: 1.10,
    sampleCount: 1654,
    uncertainty: 0.19,
    bestUseCases: ["productAds", "socialReels"],
    weaknesses: ["No standout specialty", "Higher cost than budget tier"],
  },
];

const overviewMetrics: OverviewMetrics = {
  totalRecommendations: 12482,
  routingSuccessRate: 91.0,
  regenerationRate: 6.2,
  averageCostSaved: 38,
  averageLatencySaved: 24,
  averageConfidence: 91.4,
  totalModelsTracked: models.length,
  totalProvidersTracked: new Set(models.map((model) => model.provider)).size,
};

const cloneModel = (model: VideoModel): VideoModel => ({
  ...model,
  useCaseStrengths: { ...model.useCaseStrengths },
  supportedAspectRatios: [...model.supportedAspectRatios],
  supportedInputTypes: [...model.supportedInputTypes],
  bestUseCases: [...model.bestUseCases],
  weaknesses: [...model.weaknesses],
});

const getOverallScore = (model: VideoModel): number =>
  Math.round(
    model.qualityScore * 0.35 +
      model.reliabilityScore * 0.25 +
      model.speedScore * 0.2 +
      model.costEfficiencyScore * 0.2,
  );

export function getAllModels(): VideoModel[] {
  return models.map(cloneModel);
}

export function getModelById(id: string): VideoModel | undefined {
  const model = models.find((item) => item.id === id);
  return model ? cloneModel(model) : undefined;
}

export function getLeaderboard(): LeaderboardEntry[] {
  return models
    .map((model) => ({
      ...cloneModel(model),
      overallScore: getOverallScore(model),
    }))
    .sort((left, right) => right.overallScore - left.overallScore)
    .map((model, index) => ({
      ...model,
      rank: index + 1,
    }));
}

export function getOverviewMetrics(): OverviewMetrics {
  return { ...overviewMetrics };
}

export function getCostQualityData(): CostQualityDatum[] {
  return models.map((model) => ({
    id: model.id,
    name: model.name,
    provider: model.provider,
    costPerGenerationCents: model.costPerGenerationCents,
    qualityScore: model.qualityScore,
    costEfficiencyScore: model.costEfficiencyScore,
  }));
}

export function getLatencyQualityData(): LatencyQualityDatum[] {
  return models.map((model) => ({
    id: model.id,
    name: model.name,
    provider: model.provider,
    estimatedLatencySeconds: model.estimatedLatencySeconds,
    qualityScore: model.qualityScore,
    speedScore: model.speedScore,
  }));
}

export function getUseCaseScores(): UseCaseScoreDatum[] {
  return models.map((model) => ({
    id: model.id,
    name: model.name,
    provider: model.provider,
    ...model.useCaseStrengths,
  }));
}
