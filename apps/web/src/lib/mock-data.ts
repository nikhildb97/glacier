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
    id: "glacier-product-pro",
    name: "Glacier Product Pro",
    provider: "Glacier Routing",
    bestFor: "Product ads",
    weakness: "Higher latency",
    useCaseStrengths: {
      productAds: 94,
      cinematic: 86,
      animation: 62,
      socialReels: 78,
      stockFootage: 82,
    },
    costPerGenerationCents: 210,
    estimatedLatencySeconds: 74,
    qualityScore: 91,
    reliabilityScore: 94,
    speedScore: 70,
    costEfficiencyScore: 76,
    apiAvailable: true,
    supportedAspectRatios: ["16:9", "9:16", "1:1", "4:5"],
    supportedInputTypes: ["text", "image"],
    maxDurationSeconds: 12,
    description:
      "High-polish product visuals with strong prompt adherence, packaging detail, and commercial lighting control.",
  },
  {
    id: "glacier-premium-cinematic",
    name: "Glacier Premium Cinematic",
    provider: "Glacier Routing",
    bestFor: "Cinematic b-roll",
    weakness: "Higher cost",
    useCaseStrengths: {
      productAds: 88,
      cinematic: 96,
      animation: 70,
      socialReels: 74,
      stockFootage: 91,
    },
    costPerGenerationCents: 340,
    estimatedLatencySeconds: 96,
    qualityScore: 96,
    reliabilityScore: 92,
    speedScore: 62,
    costEfficiencyScore: 58,
    apiAvailable: true,
    supportedAspectRatios: ["16:9", "21:9", "9:16"],
    supportedInputTypes: ["text", "image", "reference_video"],
    maxDurationSeconds: 16,
    description:
      "Premium motion, lighting, and camera feel for cinematic b-roll, brand films, and high-stakes hero shots.",
  },
  {
    id: "glacier-fast-social",
    name: "Glacier Fast Social",
    provider: "Glacier Routing",
    bestFor: "Short social clips",
    weakness: "Lower realism",
    useCaseStrengths: {
      productAds: 76,
      cinematic: 72,
      animation: 78,
      socialReels: 95,
      stockFootage: 75,
    },
    costPerGenerationCents: 95,
    estimatedLatencySeconds: 28,
    qualityScore: 82,
    reliabilityScore: 91,
    speedScore: 96,
    costEfficiencyScore: 90,
    apiAvailable: true,
    supportedAspectRatios: ["9:16", "1:1", "4:5", "16:9"],
    supportedInputTypes: ["text", "image"],
    maxDurationSeconds: 8,
    description:
      "Fast, economical vertical video routing for short-form clips, UGC variants, and rapid campaign iteration.",
  },
  {
    id: "glacier-animation-style",
    name: "Glacier Animation Style",
    provider: "Glacier Routing",
    bestFor: "Animation and stylized videos",
    weakness: "Weak photorealism",
    useCaseStrengths: {
      productAds: 60,
      cinematic: 68,
      animation: 97,
      socialReels: 84,
      stockFootage: 64,
    },
    costPerGenerationCents: 160,
    estimatedLatencySeconds: 52,
    qualityScore: 88,
    reliabilityScore: 90,
    speedScore: 82,
    costEfficiencyScore: 80,
    apiAvailable: true,
    supportedAspectRatios: ["16:9", "9:16", "1:1"],
    supportedInputTypes: ["text", "image"],
    maxDurationSeconds: 12,
    description:
      "Stylized motion generation for animation-first concepts, illustrated explainers, and expressive social creative.",
  },
  {
    id: "glacier-budget-open",
    name: "Glacier Budget Open",
    provider: "Open Model Pool",
    bestFor: "Cheap usable generations",
    weakness: "Lower polish",
    useCaseStrengths: {
      productAds: 72,
      cinematic: 70,
      animation: 75,
      socialReels: 86,
      stockFootage: 77,
    },
    costPerGenerationCents: 42,
    estimatedLatencySeconds: 44,
    qualityScore: 76,
    reliabilityScore: 84,
    speedScore: 84,
    costEfficiencyScore: 97,
    apiAvailable: true,
    supportedAspectRatios: ["16:9", "9:16", "1:1", "4:5"],
    supportedInputTypes: ["text"],
    maxDurationSeconds: 6,
    description:
      "Low-cost model pool for drafts, internal previews, and budget-sensitive prompts where usable output matters most.",
  },
  {
    id: "glacier-balanced-default",
    name: "Glacier Balanced Default",
    provider: "Glacier Routing",
    bestFor: "Balanced routing",
    weakness: "Not always the best in one category",
    useCaseStrengths: {
      productAds: 84,
      cinematic: 85,
      animation: 81,
      socialReels: 87,
      stockFootage: 86,
    },
    costPerGenerationCents: 125,
    estimatedLatencySeconds: 48,
    qualityScore: 86,
    reliabilityScore: 93,
    speedScore: 87,
    costEfficiencyScore: 86,
    apiAvailable: true,
    supportedAspectRatios: ["16:9", "9:16", "1:1", "4:5"],
    supportedInputTypes: ["text", "image"],
    maxDurationSeconds: 10,
    description:
      "Default recommendation candidate for balanced quality, cost, latency, and reliability across common video prompts.",
  },
];

const overviewMetrics: OverviewMetrics = {
  totalRecommendations: 18420,
  routingSuccessRate: 94.8,
  regenerationRate: 8.7,
  averageCostSaved: 68,
  averageLatencySaved: 21,
  averageConfidence: 91.4,
  totalModelsTracked: models.length,
  totalProvidersTracked: new Set(models.map((model) => model.provider)).size,
};

const cloneModel = (model: VideoModel): VideoModel => ({
  ...model,
  useCaseStrengths: { ...model.useCaseStrengths },
  supportedAspectRatios: [...model.supportedAspectRatios],
  supportedInputTypes: [...model.supportedInputTypes],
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
