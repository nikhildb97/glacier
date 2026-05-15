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

// ── Adaptive types ────────────────────────────────────────────────────────────

/** Structured prompt features extracted before scoring. Mirrors VideoPromptFeatures in router-rust/src/types.rs. */
export type VideoPromptFeatures = {
  useCase: Exclude<SelectedUseCase, "auto">;
  complexity: "low" | "medium" | "high";
  style: string;
  motionComplexity: number;   // 0–1
  realismRequired: number;    // 0–1
  productFocus: number;       // 0–1
  budgetSensitivity: number;  // 0–1
  hasHumanFaces: boolean;
  cameraMovement: string;
};

/** Signed contribution of each signal to the predicted reward scalar. Mirrors feature_contributions in RewardPrediction. */
export type RewardFeatureContributions = {
  baseRouterScore: number;
  useCaseMatch: number;          // +0.08 capability match | -0.05 mismatch
  reliability: number;           // (reliabilityScore/100 − 0.85) × 0.20
  costPenalty: number;           // negative; capped at −0.10
  latencyPenalty: number;        // negative; capped at −0.10
  historicalPerformance: number; // blend toward model.avgReward, weight ∝ sampleCount
};

/** Per-candidate adaptive scoring breakdown returned to the UI. */
export type CandidateRewardBreakdown = {
  modelId: string;
  modelName: string;
  provider: string;
  baseRouterScore: number;  // normalised 0–1 from the 0-100 base score
  predictedReward: number;  // 0–1 from reward model
  uncertainty: number;      // 0–0.95 epistemic uncertainty
  finalBanditScore: number; // predictedReward + β × uncertainty (UCB)
  featureContributions: RewardFeatureContributions;
  capabilityMatch: boolean;
  driftScore: number;
  wasSelected: boolean;
};

/** Structured routing explanation for operators. Mirrors OperatorExplanation in router-rust/src/types.rs. */
export type OperatorExplanation = {
  summary: string;
  whyThisModel: string;
  whyNotRunnerUp: string;
  mainMetrics: string[];
  tradeoffs: string[];
  risks: string[];
  confidence: "high" | "medium" | "low";
};

/** Full adaptive result — extends the existing RecommendationResult so all current UI consumers keep working. */
export type AdaptiveRecommendationResult = RecommendationResult & {
  predictedReward: number;
  uncertainty: number;
  finalBanditScore: number;
  policyType: "ucb" | "epsilon_greedy" | "static";
  driftScore: number;
  exploration: boolean; // true when UCB chose a model that wasn't the greedy-reward-best
  runnerUp: VideoModel;
  operatorExplanation: OperatorExplanation;
  candidateScores: CandidateRewardBreakdown[];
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
  "runway-gen3": 92,
  "kling-2": 90,
  "pika-2": 88,
  "luma-dream": 89,
  "stable-video": 78,
  "hailuo-ai": 91,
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

// ── Adaptive pipeline ─────────────────────────────────────────────────────────

function round4(v: number) { return Math.round(v * 10000) / 10000; }
function clamp01(v: number) { return Math.min(1, Math.max(0, v)); }

export function extractPromptFeatures(
  prompt: string,
  selectedUseCase: SelectedUseCase,
): VideoPromptFeatures {
  const profile = classifyPrompt(prompt, selectedUseCase);
  const complexity: "low" | "medium" | "high" =
    profile.motionComplexity > 65 ? "high" : profile.motionComplexity > 40 ? "medium" : "low";
  return {
    useCase: profile.useCase,
    complexity,
    style: profile.style,
    motionComplexity: round4(profile.motionComplexity / 100),
    realismRequired: round4(profile.realismRequired / 100),
    productFocus: round4(profile.productFocus / 100),
    budgetSensitivity: round4(profile.budgetSensitivity / 100),
    hasHumanFaces: profile.humanFaces,
    cameraMovement: profile.cameraMovement,
  };
}

interface ScoredCandidate {
  model: VideoModel;
  baseRouterScore: number;
  predictedReward: number;
  uncertainty: number;
  finalBanditScore: number;
  capabilityMatch: boolean;
  driftScore: number;
  featureContributions: RewardFeatureContributions;
}

function computeDriftScore(model: VideoModel): number {
  return clamp01(round4(model.uncertainty * 0.6 + (1 - model.avgReward) * 0.4));
}

function predictReward(
  model: VideoModel,
  baseRouterScore: number,
  _useCaseKey: UseCaseKey,
  capabilityMatch: boolean,
): { reward: number; contributions: RewardFeatureContributions } {
  const useCaseMatch = capabilityMatch ? 0.08 : -0.05;
  const reliability = round4((model.reliabilityScore / 100 - 0.85) * 0.20);
  const costPenalty = round4(Math.max(-0.10, -(model.avgCostUsd / 5.0) * 0.10));
  const latencyPenalty = round4(Math.max(-0.10, -(model.p95LatencyMs / 120_000) * 0.10));
  const histWeight = Math.min(model.sampleCount / 50, 0.50);
  const historicalPerformance = round4(histWeight * (model.avgReward - baseRouterScore));
  const raw = baseRouterScore + useCaseMatch + reliability + costPenalty + latencyPenalty + historicalPerformance;
  return {
    reward: clamp01(round4(raw)),
    contributions: { baseRouterScore, useCaseMatch, reliability, costPenalty, latencyPenalty, historicalPerformance },
  };
}

function estimateUncertainty(
  model: VideoModel,
  driftScore: number,
  useCaseKnown: boolean,
): number {
  let u = 0.20;
  if (model.sampleCount < 10) u += 0.30;
  else if (model.sampleCount < 50) u += ((50 - model.sampleCount) / 50) * 0.20;
  if (!useCaseKnown) u += 0.10;
  u += model.errorRate * 0.30;
  u += driftScore * 0.25;
  return clamp01(round4(u));
}

function buildOperatorExplanation(
  selected: ScoredCandidate,
  runnerUp: ScoredCandidate,
  features: VideoPromptFeatures,
  beta: number,
  explored: boolean,
): OperatorExplanation {
  const m = selected.model;
  const ru = runnerUp.model;
  const conf: OperatorExplanation["confidence"] =
    selected.predictedReward > 0.75 && selected.uncertainty < 0.30 ? "high"
    : selected.predictedReward > 0.60 || selected.uncertainty < 0.50 ? "medium"
    : "low";

  const mainMetrics = [
    `Predicted reward ${(selected.predictedReward * 100).toFixed(1)}%`,
    `Uncertainty ${(selected.uncertainty * 100).toFixed(1)}%`,
    `Bandit score ${selected.finalBanditScore.toFixed(3)} (β=${beta})`,
    `Drift proxy ${(selected.driftScore * 100).toFixed(1)}%`,
    `${m.sampleCount} historical decisions`,
  ];

  const tradeoffs: string[] = [];
  if (selected.featureContributions.costPenalty < -0.04)
    tradeoffs.push(`Cost penalty ${(selected.featureContributions.costPenalty * 100).toFixed(1)}% applied`);
  if (selected.featureContributions.latencyPenalty < -0.04)
    tradeoffs.push(`Latency penalty ${(selected.featureContributions.latencyPenalty * 100).toFixed(1)}% applied`);
  if (explored)
    tradeoffs.push(`Exploration: UCB selected a model with lower greedy reward to reduce uncertainty`);

  const risks: string[] = [];
  if (m.errorRate > 0.07) risks.push(`Error rate ${(m.errorRate * 100).toFixed(0)}% — above 7% threshold`);
  if (selected.uncertainty > 0.50) risks.push(`High epistemic uncertainty — reward estimate is approximate`);
  if (selected.driftScore > 0.40) risks.push(`Elevated drift score — model behaviour may have changed`);

  return {
    summary: `Glacier routed to ${m.name} via UCB bandit policy with predicted reward ${(selected.predictedReward * 100).toFixed(1)}%.`,
    whyThisModel: `${m.name} scored highest on the UCB acquisition function (${selected.finalBanditScore.toFixed(3)}) for "${features.useCase.replace(/_/g, " ")}" use case. Historical RLHF score ${(m.avgRlhfScore * 100).toFixed(0)}%, ${m.sampleCount} observed decisions.`,
    whyNotRunnerUp: `${ru.name} had a bandit score of ${runnerUp.finalBanditScore.toFixed(3)} vs ${selected.finalBanditScore.toFixed(3)} — a gap of ${(selected.finalBanditScore - runnerUp.finalBanditScore).toFixed(3)}. ${ru.name} has ${selected.uncertainty < runnerUp.uncertainty ? "higher" : "lower"} uncertainty (${(runnerUp.uncertainty * 100).toFixed(1)}%).`,
    mainMetrics,
    tradeoffs: tradeoffs.length ? tradeoffs : ["No significant tradeoffs — strong capability match"],
    risks: risks.length ? risks : ["No active risk signals"],
    confidence: conf,
  };
}

export function recommendModelAdaptive(
  request: RecommendationRequest,
  ucbBeta = 1.0,
): AdaptiveRecommendationResult {
  const base = recommendModel(request);
  const features = extractPromptFeatures(request.prompt, request.selectedUseCase);
  const useCaseKey = useCaseToModelKey[features.useCase];

  const models = getAllModels();
  const maxBaseScore = Math.max(...models.map((m) => base.scoringBreakdown[m.id]?.finalScore ?? 0));

  const scored: ScoredCandidate[] = models.map((model) => {
    const baseScore100 = base.scoringBreakdown[model.id]?.finalScore ?? 50;
    const baseRouterScore = clamp01(baseScore100 / (maxBaseScore || 100));
    const capabilityMatch = model.bestUseCases.includes(useCaseKey);
    const driftScore = computeDriftScore(model);
    const useCaseKnown = model.bestUseCases.includes(useCaseKey);
    const { reward, contributions } = predictReward(model, baseRouterScore, useCaseKey, capabilityMatch);
    const uncertainty = estimateUncertainty(model, driftScore, useCaseKnown);
    const finalBanditScore = round4(reward + ucbBeta * uncertainty);
    return { model, baseRouterScore, predictedReward: reward, uncertainty, finalBanditScore, capabilityMatch, driftScore, featureContributions: contributions };
  });

  const byBandit = [...scored].sort((a, b) => b.finalBanditScore - a.finalBanditScore);
  const byGreedy = [...scored].sort((a, b) => b.predictedReward - a.predictedReward);
  const winner = byBandit[0];
  const runnerUpCandidate = byBandit[1];
  const exploration = winner.model.id !== byGreedy[0].model.id;

  const candidateScores: CandidateRewardBreakdown[] = byBandit.map((sc) => ({
    modelId: sc.model.id,
    modelName: sc.model.name,
    provider: sc.model.provider,
    baseRouterScore: sc.baseRouterScore,
    predictedReward: sc.predictedReward,
    uncertainty: sc.uncertainty,
    finalBanditScore: sc.finalBanditScore,
    featureContributions: sc.featureContributions,
    capabilityMatch: sc.capabilityMatch,
    driftScore: sc.driftScore,
    wasSelected: sc.model.id === winner.model.id,
  }));

  const operatorExplanation = buildOperatorExplanation(winner, runnerUpCandidate, features, ucbBeta, exploration);

  return {
    ...base,
    recommendedModel: winner.model,
    fallbackModel: runnerUpCandidate.model,
    predictedReward: winner.predictedReward,
    uncertainty: winner.uncertainty,
    finalBanditScore: winner.finalBanditScore,
    policyType: "ucb",
    driftScore: winner.driftScore,
    exploration,
    runnerUp: runnerUpCandidate.model,
    operatorExplanation,
    candidateScores,
  };
}
