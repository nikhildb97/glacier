import {
  getAllModels,
  type SupportedAspectRatio,
  type UseCaseKey,
  type VideoModel,
} from "./mock-data";

export type SelectedUseCase =
  | "auto"
  | "product_ad"
  | "social_reel"
  | "cinematic_broll"
  | "stock_footage"
  | "animation"
  | "avatar_talking_head"
  | "real_estate"
  | "fashion"
  | "food"
  | "gaming"
  | "music_video"
  | "educational_explainer";

export type OptimizationMode =
  | "balanced"
  | "cheapest"
  | "fastest"
  | "highest_quality"
  | "most_reliable";

export type PromptProfile = {
  useCase: Exclude<SelectedUseCase, "auto">;
  style: string;
  motionComplexity: number;
  realismRequired: number;
  productFocus: number;
  humanFaces: boolean;
  cameraMovement: string;
  budgetSensitivity: number;
  recommendedPriority: OptimizationMode;
};

export type ScoreWeights = {
  useCaseFit: number;
  predictedQuality: number;
  costEfficiency: number;
  latencyScore: number;
  reliabilityScore: number;
  feedbackScore: number;
};

export type ModelScore = {
  finalScore: number;
  useCaseFit: number;
  predictedQuality: number;
  costEfficiency: number;
  latencyScore: number;
  reliabilityScore: number;
  feedbackScore: number;
  weightsUsed: ScoreWeights;
};

export type RecommendationRequest = {
  prompt: string;
  selectedUseCase: SelectedUseCase;
  optimizationMode: OptimizationMode;
  budget?: number;
  durationSeconds?: number;
  aspectRatio?: SupportedAspectRatio;
};

export type RecommendationCandidate = {
  model: VideoModel;
  score: ModelScore;
  costRisk: boolean;
  formatSupported: boolean;
  durationSupported: boolean;
};

export type RecommendationResult = {
  profile: PromptProfile;
  recommendedModel: VideoModel;
  fallbackModel: VideoModel;
  avoidModel: VideoModel;
  confidence: number;
  candidates: RecommendationCandidate[];
  scoringBreakdown: Record<string, ModelScore>;
  explanation: {
    summary: string;
    reasons: string[];
    costRisk?: string;
    avoidReason: string;
  };
};

const useCaseToModelKey: Record<Exclude<SelectedUseCase, "auto">, UseCaseKey> = {
  product_ad: "productAds",
  social_reel: "socialReels",
  cinematic_broll: "cinematic",
  stock_footage: "stockFootage",
  animation: "animation",
  avatar_talking_head: "cinematic",
  real_estate: "stockFootage",
  fashion: "productAds",
  food: "productAds",
  gaming: "animation",
  music_video: "cinematic",
  educational_explainer: "animation",
};

const displayUseCases: Record<Exclude<SelectedUseCase, "auto">, string> = {
  product_ad: "Product Ad",
  social_reel: "Social Reel",
  cinematic_broll: "Cinematic B-roll",
  stock_footage: "Stock Footage",
  animation: "Animation",
  avatar_talking_head: "Avatar / Talking Head",
  real_estate: "Real Estate",
  fashion: "Fashion",
  food: "Food",
  gaming: "Gaming",
  music_video: "Music Video",
  educational_explainer: "Educational Explainer",
};

const weightsByMode: Record<OptimizationMode, ScoreWeights> = {
  balanced: {
    useCaseFit: 0.3,
    predictedQuality: 0.25,
    costEfficiency: 0.15,
    latencyScore: 0.1,
    reliabilityScore: 0.1,
    feedbackScore: 0.1,
  },
  cheapest: {
    costEfficiency: 0.4,
    useCaseFit: 0.2,
    predictedQuality: 0.15,
    latencyScore: 0.1,
    reliabilityScore: 0.1,
    feedbackScore: 0.05,
  },
  highest_quality: {
    predictedQuality: 0.4,
    useCaseFit: 0.25,
    reliabilityScore: 0.15,
    feedbackScore: 0.1,
    costEfficiency: 0.05,
    latencyScore: 0.05,
  },
  fastest: {
    latencyScore: 0.35,
    reliabilityScore: 0.2,
    useCaseFit: 0.2,
    predictedQuality: 0.15,
    costEfficiency: 0.05,
    feedbackScore: 0.05,
  },
  most_reliable: {
    reliabilityScore: 0.4,
    predictedQuality: 0.2,
    useCaseFit: 0.2,
    latencyScore: 0.1,
    costEfficiency: 0.05,
    feedbackScore: 0.05,
  },
};

const feedbackByModelId: Record<string, number> = {
  "glacier-product-pro": 92,
  "glacier-premium-cinematic": 90,
  "glacier-fast-social": 88,
  "glacier-animation-style": 89,
  "glacier-budget-open": 78,
  "glacier-balanced-default": 91,
};

export function classifyPrompt(prompt: string, selectedUseCase: SelectedUseCase): PromptProfile {
  const text = prompt.toLowerCase();
  const useCase = selectedUseCase === "auto" ? inferUseCase(text) : selectedUseCase;

  return {
    useCase,
    style: inferStyle(text, useCase),
    motionComplexity: scorePresence(text, ["slow camera", "camera", "drone", "movement", "walkthrough"], 42),
    realismRequired: scorePresence(text, ["realistic", "photoreal", "product", "bottle", "shoe", "food"], 58),
    productFocus: scorePresence(text, ["perfume", "bottle", "product", "skincare", "shoe", "ad", "commercial"], 34),
    humanFaces: /\b(talking head|avatar|presenter|person|founder|face|human)\b/.test(text),
    cameraMovement: inferCameraMovement(text),
    budgetSensitivity: scorePresence(text, ["cheap", "budget", "low cost", "draft", "test"], 38),
    recommendedPriority: inferPriority(text, useCase),
  };
}

export function scoreModel(
  model: VideoModel,
  profile: PromptProfile,
  optimizationMode: OptimizationMode,
  budget?: number,
): ModelScore {
  const modelUseCase = useCaseToModelKey[profile.useCase];
  const weightsUsed = weightsByMode[optimizationMode];
  const useCaseFit = model.useCaseStrengths[modelUseCase];
  const predictedQuality = clamp(
    Math.round(model.qualityScore * 0.65 + useCaseFit * 0.25 + profile.realismRequired * 0.1),
  );
  const budgetPenalty = budget && model.costPerGenerationCents > budget ? 18 : 0;
  const costEfficiency = clamp(model.costEfficiencyScore - budgetPenalty);
  const latencyScore = model.speedScore;
  const reliabilityScore = model.reliabilityScore;
  const feedbackScore = feedbackByModelId[model.id] ?? 82;
  const finalScore = Math.round(
    useCaseFit * weightsUsed.useCaseFit +
      predictedQuality * weightsUsed.predictedQuality +
      costEfficiency * weightsUsed.costEfficiency +
      latencyScore * weightsUsed.latencyScore +
      reliabilityScore * weightsUsed.reliabilityScore +
      feedbackScore * weightsUsed.feedbackScore,
  );

  return {
    finalScore,
    useCaseFit,
    predictedQuality,
    costEfficiency,
    latencyScore,
    reliabilityScore,
    feedbackScore,
    weightsUsed,
  };
}

export function recommendModel(request: RecommendationRequest): RecommendationResult {
  const profile = classifyPrompt(request.prompt, request.selectedUseCase);
  const models = getAllModels();
  const candidates = models
    .map((model) => {
      const score = scoreModel(model, profile, request.optimizationMode, request.budget);
      const formatSupported = request.aspectRatio
        ? model.supportedAspectRatios.includes(request.aspectRatio)
        : true;
      const durationSupported = request.durationSeconds
        ? model.maxDurationSeconds >= request.durationSeconds
        : true;
      const finalScore = clamp(
        score.finalScore + (formatSupported ? 0 : -10) + (durationSupported ? 0 : -8),
      );

      return {
        model,
        score: { ...score, finalScore },
        costRisk: Boolean(request.budget && model.costPerGenerationCents > request.budget),
        formatSupported,
        durationSupported,
      };
    })
    .sort((left, right) => right.score.finalScore - left.score.finalScore);

  const recommendedModel = candidates[0].model;
  const fallbackModel = candidates[1].model;
  const avoidCandidate = [...candidates].sort((left, right) => {
    const fitGap = left.score.useCaseFit - right.score.useCaseFit;
    return fitGap === 0 ? left.score.finalScore - right.score.finalScore : fitGap;
  })[0];
  const confidence = getConfidence(candidates[0].score.finalScore, candidates[1].score.finalScore);
  const scoringBreakdown = Object.fromEntries(
    candidates.map((candidate) => [candidate.model.id, candidate.score]),
  );

  return {
    profile,
    recommendedModel,
    fallbackModel,
    avoidModel: avoidCandidate.model,
    confidence,
    candidates,
    scoringBreakdown,
    explanation: buildExplanation({
      profile,
      recommended: candidates[0],
      fallback: candidates[1],
      avoid: avoidCandidate,
      budget: request.budget,
      aspectRatio: request.aspectRatio,
    }),
  };
}

export function getUseCaseLabel(useCase: Exclude<SelectedUseCase, "auto">) {
  return displayUseCases[useCase];
}

function inferUseCase(text: string): Exclude<SelectedUseCase, "auto"> {
  if (hasAny(text, ["perfume", "bottle", "product", "skincare", "shoe", "ad", "commercial"])) {
    return "product_ad";
  }
  if (hasAny(text, ["instagram", "reel", "tiktok", "shorts", "vertical"])) {
    return "social_reel";
  }
  if (hasAny(text, ["cinematic", "drone", "b-roll", "film", "slow camera"])) {
    return "cinematic_broll";
  }
  if (hasAny(text, ["cartoon", "anime", "illustration", "stylized"])) {
    return "animation";
  }
  if (hasAny(text, ["talking head", "avatar", "presenter"])) {
    return "avatar_talking_head";
  }
  if (hasAny(text, ["apartment", "house", "property", "walkthrough"])) {
    return "real_estate";
  }
  if (hasAny(text, ["food", "recipe", "restaurant"])) {
    return "food";
  }
  if (hasAny(text, ["game", "gameplay", "trailer"])) {
    return "gaming";
  }
  if (hasAny(text, ["lyrics", "music video", "performance"])) {
    return "music_video";
  }
  if (hasAny(text, ["explain", "tutorial", "lesson"])) {
    return "educational_explainer";
  }

  return "cinematic_broll";
}

function buildExplanation({
  profile,
  recommended,
  fallback,
  avoid,
  budget,
  aspectRatio,
}: {
  profile: PromptProfile;
  recommended: RecommendationCandidate;
  fallback: RecommendationCandidate;
  avoid: RecommendationCandidate;
  budget?: number;
  aspectRatio?: SupportedAspectRatio;
}) {
  const useCaseLabel = displayUseCases[profile.useCase].toLowerCase();
  const reasons = [
    `Best ${useCaseLabel} score under the selected budget`,
    `${recommended.model.name} has a ${recommended.score.useCaseFit}/100 use-case fit`,
    `Predicted quality is ${recommended.score.predictedQuality}/100 after prompt classification`,
    `Reliability score is ${recommended.score.reliabilityScore}/100, ahead of cheaper risky alternatives`,
  ];

  if (aspectRatio && recommended.formatSupported) {
    reasons.push(`Supports ${aspectRatio} output`);
  }

  if (recommended.costRisk && budget) {
    reasons[0] = `Highest total score, with a cost risk above the selected $${(budget / 100).toFixed(2)} budget`;
  }

  const costRisk = recommended.costRisk
    ? `${recommended.model.name} is above the selected budget, so Glacier keeps expensive options visible but marks the tradeoff.`
    : undefined;

  return {
    summary: `${recommended.model.name} beats ${fallback.model.name} for this ${useCaseLabel} route by ${recommended.score.finalScore - fallback.score.finalScore} points.`,
    reasons,
    costRisk,
    avoidReason: `${avoid.model.name} has the weakest use-case fit (${avoid.score.useCaseFit}/100) for this request, so Glacier would avoid it unless the user explicitly wanted that style.`,
  };
}

function inferStyle(text: string, useCase: Exclude<SelectedUseCase, "auto">) {
  if (hasAny(text, ["cartoon", "anime", "illustration", "stylized"])) {
    return "stylized";
  }
  if (hasAny(text, ["cinematic", "film", "golden", "luxury"])) {
    return "cinematic";
  }
  if (useCase === "social_reel") {
    return "short-form social";
  }
  if (useCase === "product_ad") {
    return "commercial product";
  }
  return "general video";
}

function inferCameraMovement(text: string) {
  if (text.includes("slow camera")) {
    return "slow camera movement";
  }
  if (text.includes("drone")) {
    return "drone movement";
  }
  if (text.includes("walkthrough")) {
    return "walkthrough";
  }
  if (text.includes("camera")) {
    return "directed camera movement";
  }
  return "standard motion";
}

function inferPriority(text: string, useCase: Exclude<SelectedUseCase, "auto">): OptimizationMode {
  if (hasAny(text, ["cheap", "budget", "low cost"])) {
    return "cheapest";
  }
  if (hasAny(text, ["fast", "quick", "urgent"])) {
    return "fastest";
  }
  if (hasAny(text, ["premium", "luxury", "high quality", "cinematic"])) {
    return "highest_quality";
  }
  if (useCase === "avatar_talking_head") {
    return "most_reliable";
  }
  return "balanced";
}

function scorePresence(text: string, words: string[], baseline: number) {
  return clamp(baseline + words.filter((word) => text.includes(word)).length * 12);
}

function getConfidence(topScore: number, secondScore: number) {
  return clamp(72 + Math.round((topScore - secondScore) * 2.6), 72, 97);
}

function hasAny(text: string, words: string[]) {
  return words.some((word) => text.includes(word));
}

function clamp(value: number, min = 0, max = 100) {
  return Math.min(max, Math.max(min, value));
}
