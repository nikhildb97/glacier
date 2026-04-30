import { getAllModels, type UseCaseKey, type VideoModel } from "./mock-data";

export type DemoScenario = {
  id: string;
  label: string;
  prompt: string;
  useCase: UseCaseKey;
  userPickId: string;
  priority: "balanced" | "quality" | "speed" | "budget";
};

export type RecommendationResult = {
  scenario: DemoScenario;
  selectedModel: VideoModel;
  fallbackModel: VideoModel;
  userPick: VideoModel;
  confidence: number;
  costSavedCents: number;
  latencySavedSeconds: number;
  reason: string;
  rankedCandidates: Array<{
    model: VideoModel;
    score: number;
    useCaseFit: number;
  }>;
};

export const demoScenarios: DemoScenario[] = [
  {
    id: "product-launch",
    label: "Product launch ad",
    prompt: "Create a cinematic 9:16 product ad for a black running shoe in rain.",
    useCase: "productAds",
    userPickId: "glacier-premium-cinematic",
    priority: "balanced",
  },
  {
    id: "founder-broll",
    label: "Founder story b-roll",
    prompt: "Generate warm cinematic office b-roll for a founder story montage.",
    useCase: "cinematic",
    userPickId: "glacier-balanced-default",
    priority: "quality",
  },
  {
    id: "animated-explainer",
    label: "Animated explainer",
    prompt: "Make a playful animated explainer clip about AI routing decisions.",
    useCase: "animation",
    userPickId: "glacier-fast-social",
    priority: "quality",
  },
  {
    id: "social-variant",
    label: "Social variant sprint",
    prompt: "Create five short vertical social clips for a new skincare campaign.",
    useCase: "socialReels",
    userPickId: "glacier-product-pro",
    priority: "speed",
  },
];

const priorityWeights = {
  balanced: { quality: 0.32, fit: 0.28, speed: 0.18, cost: 0.14, reliability: 0.08 },
  quality: { quality: 0.42, fit: 0.3, speed: 0.08, cost: 0.08, reliability: 0.12 },
  speed: { quality: 0.22, fit: 0.22, speed: 0.34, cost: 0.12, reliability: 0.1 },
  budget: { quality: 0.2, fit: 0.22, speed: 0.12, cost: 0.36, reliability: 0.1 },
} satisfies Record<
  DemoScenario["priority"],
  { quality: number; fit: number; speed: number; cost: number; reliability: number }
>;

const scoreModel = (model: VideoModel, scenario: DemoScenario) => {
  const weights = priorityWeights[scenario.priority];
  const fit = model.useCaseStrengths[scenario.useCase];

  return Math.round(
    model.qualityScore * weights.quality +
      fit * weights.fit +
      model.speedScore * weights.speed +
      model.costEfficiencyScore * weights.cost +
      model.reliabilityScore * weights.reliability,
  );
};

export function getRecommendation(scenarioId = demoScenarios[0].id): RecommendationResult {
  const scenario =
    demoScenarios.find((item) => item.id === scenarioId) ?? demoScenarios[0];
  const models = getAllModels();
  const rankedCandidates = models
    .map((model) => ({
      model,
      score: scoreModel(model, scenario),
      useCaseFit: model.useCaseStrengths[scenario.useCase],
    }))
    .sort((left, right) => right.score - left.score);

  const selectedModel = rankedCandidates[0].model;
  const fallbackModel = rankedCandidates[1].model;
  const userPick =
    models.find((model) => model.id === scenario.userPickId) ?? fallbackModel;
  const scoreGap = rankedCandidates[0].score - rankedCandidates[1].score;

  return {
    scenario,
    selectedModel,
    fallbackModel,
    userPick,
    confidence: Math.min(97, 86 + scoreGap),
    costSavedCents: Math.max(
      0,
      userPick.costPerGenerationCents - selectedModel.costPerGenerationCents,
    ),
    latencySavedSeconds: Math.max(
      0,
      userPick.estimatedLatencySeconds - selectedModel.estimatedLatencySeconds,
    ),
    reason: `${selectedModel.name} has the strongest ${scenario.label.toLowerCase()} fit after balancing quality, speed, cost, and reliability.`,
    rankedCandidates,
  };
}

export function getBattlePrediction(leftId: string, rightId: string, useCase: UseCaseKey) {
  const models = getAllModels();
  const left = models.find((model) => model.id === leftId) ?? models[0];
  const right = models.find((model) => model.id === rightId) ?? models[1];
  const leftScore =
    left.useCaseStrengths[useCase] * 0.42 +
    left.qualityScore * 0.28 +
    left.speedScore * 0.12 +
    left.costEfficiencyScore * 0.1 +
    left.reliabilityScore * 0.08;
  const rightScore =
    right.useCaseStrengths[useCase] * 0.42 +
    right.qualityScore * 0.28 +
    right.speedScore * 0.12 +
    right.costEfficiencyScore * 0.1 +
    right.reliabilityScore * 0.08;
  const winner = leftScore >= rightScore ? left : right;
  const loser = winner.id === left.id ? right : left;

  return {
    left,
    right,
    winner,
    loser,
    leftScore: Math.round(leftScore),
    rightScore: Math.round(rightScore),
    confidence: Math.min(96, 82 + Math.round(Math.abs(leftScore - rightScore))),
  };
}
