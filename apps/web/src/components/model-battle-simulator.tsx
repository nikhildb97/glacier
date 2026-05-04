"use client";

import { useState } from "react";
import { getAllModels, type VideoModel } from "@/lib/mock-data";
import {
  classifyPrompt,
  getUseCaseLabel,
  recommendModel,
  scoreModel,
  type ModelScore,
  type OptimizationMode,
} from "@/lib/recommendation-engine";

type BattleResult = {
  modelA: VideoModel;
  modelB: VideoModel;
  scoreA: ModelScore;
  scoreB: ModelScore;
  winner: VideoModel;
  loser: VideoModel;
  confidence: number;
  detectedUseCase: string;
  routingConfidence: number;
  budget?: number;
  winnerExplanation: string;
  otherModelStrength: string;
};

const defaultPrompt =
  "I need a cheap 5-second product video for Instagram. It has to look premium but I only want to spend under $0.50.";

const modeOptions: Array<{ label: string; value: OptimizationMode }> = [
  { label: "Balanced", value: "balanced" },
  { label: "Cheapest", value: "cheapest" },
  { label: "Fastest", value: "fastest" },
  { label: "Highest Quality", value: "highest_quality" },
  { label: "Most Reliable", value: "most_reliable" },
];

export function ModelBattleSimulator() {
  const models = getAllModels();
  const [prompt, setPrompt] = useState(defaultPrompt);
  const [modelBId, setModelBId] = useState("glacier-product-pro");
  const [mode, setMode] = useState<OptimizationMode>("cheapest");
  const [result, setResult] = useState<BattleResult>(() =>
    compareModels({
      prompt: defaultPrompt,
      modelBId: "glacier-product-pro",
      mode: "cheapest",
      models,
    }),
  );
  const effectiveModelBId = modelBId === result.modelA.id ? result.modelB.id : modelBId;

  const refreshComparison = ({
    nextMode = mode,
    nextModelBId = modelBId,
    nextPrompt = prompt,
  }: {
    nextMode?: OptimizationMode;
    nextModelBId?: string;
    nextPrompt?: string;
  }) => {
    const nextResult = compareModels({
      prompt: nextPrompt,
      modelBId: nextModelBId,
      mode: nextMode,
      models,
    });
    setModelBId(nextResult.modelB.id);
    setResult(nextResult);
  };

  const updatePrompt = (nextPrompt: string) => {
    setPrompt(nextPrompt);
    refreshComparison({ nextPrompt });
  };

  const updateMode = (nextMode: OptimizationMode) => {
    setMode(nextMode);
    refreshComparison({ nextMode });
  };

  const updateComparisonModel = (nextModelBId: string) => {
    refreshComparison({ nextModelBId });
  };

  return (
    <section className="model-battle-workbench">
      <div className="model-battle-form">
        <p className="eyebrow">Predicted comparison</p>
        <div className="locked-route-card">
          <span>Model A refreshed by Glacier</span>
          <strong>{result.modelA.name}</strong>
          <p>
            Glacier automatically predicts the best route for the current prompt at{" "}
            {result.routingConfidence}% confidence. Users compare alternatives, but Glacier owns the
            routing recommendation.
          </p>
        </div>
        <label>
          <span>Prompt</span>
          <textarea value={prompt} onChange={(event) => updatePrompt(event.target.value)} />
        </label>
        <div className="battle-form-grid">
          <ModelSelect
            disabledModelId={result.modelA.id}
            label="Model B"
            models={models}
            value={effectiveModelBId}
            onChange={updateComparisonModel}
          />
          <label>
            <span>Optimization mode</span>
            <select value={mode} onChange={(event) => updateMode(event.target.value as OptimizationMode)}>
              {modeOptions.map((option) => (
                <option value={option.value} key={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </label>
        </div>
        <button className="button primary routing-button" onClick={() => refreshComparison({})} type="button">
          Compare
        </button>
      </div>

      <aside className="model-battle-result">
        <div className="battle-winner-panel">
          <span>Predicted winner</span>
          <h2>{result.winner.id}</h2>
          <strong>{result.confidence}% confidence</strong>
          <small>
            Detected use case: {result.detectedUseCase}
            {result.budget ? ` / inferred budget ${formatMoney(result.budget)}` : ""}
            {` / Glacier route confidence ${result.routingConfidence}%`}
          </small>
        </div>

        <div className="battle-score-card-grid">
          <BattleScoreCard label="Model A - Glacier predicted route" model={result.modelA} score={result.scoreA} winner={result.winner.id === result.modelA.id} />
          <BattleScoreCard label="Model B" model={result.modelB} score={result.scoreB} winner={result.winner.id === result.modelB.id} />
        </div>

        <div className="battle-comparison-table" role="table" aria-label="Side-by-side model comparison">
          <div className="battle-comparison-row header" role="row">
            <span role="columnheader">Signal</span>
            <span role="columnheader">Model A</span>
            <span role="columnheader">Model B</span>
          </div>
          <ComparisonRow label="Use-case fit" left={result.scoreA.useCaseFit} right={result.scoreB.useCaseFit} />
          <ComparisonRow label="Quality" left={result.scoreA.predictedQuality} right={result.scoreB.predictedQuality} />
          <ComparisonRow label="Cost" left={result.scoreA.costEfficiency} right={result.scoreB.costEfficiency} />
          <ComparisonRow label="Latency" left={result.scoreA.latencyScore} right={result.scoreB.latencyScore} />
          <ComparisonRow label="Reliability" left={result.scoreA.reliabilityScore} right={result.scoreB.reliabilityScore} />
          <ComparisonRow label="Feedback score" left={result.scoreA.feedbackScore} right={result.scoreB.feedbackScore} />
        </div>

        <div className="battle-explanation-grid">
          <article>
            <h3>{result.winner.name} wins because...</h3>
            <p>{result.winnerExplanation}</p>
          </article>
          <article>
            <h3>{result.loser.name} is better for...</h3>
            <p>{result.otherModelStrength}</p>
          </article>
        </div>
      </aside>
    </section>
  );
}

function ModelSelect({
  disabledModelId,
  label,
  models,
  onChange,
  value,
}: {
  disabledModelId?: string;
  label: string;
  models: VideoModel[];
  onChange: (value: string) => void;
  value: string;
}) {
  return (
    <label>
      <span>{label}</span>
      <select value={value} onChange={(event) => onChange(event.target.value)}>
        {models.filter((model) => model.id !== disabledModelId).map((model) => (
          <option value={model.id} key={model.id}>
            {model.name}
          </option>
        ))}
      </select>
    </label>
  );
}

function BattleScoreCard({
  label,
  model,
  score,
  winner,
}: {
  label: string;
  model: VideoModel;
  score: ModelScore;
  winner: boolean;
}) {
  return (
    <article className={winner ? "battle-score-card winner" : "battle-score-card"}>
      <span>{label}</span>
      <h3>{model.name}</h3>
      <strong>{score.finalScore}</strong>
      <p>
        {model.provider} / {model.bestFor} / {formatMoney(model.costPerGenerationCents)}
      </p>
    </article>
  );
}

function ComparisonRow({ label, left, right }: { label: string; left: number; right: number }) {
  return (
    <div className="battle-comparison-row" role="row">
      <strong role="cell">{label}</strong>
      <ScoreValue label="Model A" value={left} />
      <ScoreValue label="Model B" value={right} />
    </div>
  );
}

function ScoreValue({ label, value }: { label: string; value: number }) {
  return (
    <div className="table-score-cell" data-label={label} role="cell">
      <meter max={100} value={value} />
      <strong>{value}</strong>
    </div>
  );
}

function compareModels({
  prompt,
  modelBId,
  mode,
  models,
}: {
  prompt: string;
  modelBId: string;
  mode: OptimizationMode;
  models: VideoModel[];
}): BattleResult {
  const budget = inferBudget(prompt);
  const prediction = getPredictedRoute({ prompt, mode, models, modelBId });
  const profile = classifyPrompt(prompt, "auto");
  const modelA = prediction.modelA;
  const modelB = prediction.modelB;
  const scoreA = prediction.scoreA ?? scoreModel(modelA, profile, mode, budget);
  const scoreB = prediction.scoreB ?? scoreModel(modelB, profile, mode, budget);
  const winner = scoreA.finalScore >= scoreB.finalScore ? modelA : modelB;
  const loser = winner.id === modelA.id ? modelB : modelA;
  const winnerScore = winner.id === modelA.id ? scoreA : scoreB;
  const loserScore = winner.id === modelA.id ? scoreB : scoreA;

  return {
    modelA,
    modelB,
    scoreA,
    scoreB,
    winner,
    loser,
    confidence: Math.min(97, Math.max(70, 74 + Math.abs(scoreA.finalScore - scoreB.finalScore) * 3)),
    detectedUseCase: getUseCaseLabel(profile.useCase),
    routingConfidence: prediction.routingConfidence,
    budget,
    winnerExplanation: buildWinnerExplanation(winner, winnerScore, loser, loserScore, mode),
    otherModelStrength: buildOtherStrength(loser, loserScore, winnerScore),
  };
}

function getPredictedRoute({
  prompt,
  mode,
  models,
  modelBId,
}: {
  prompt: string;
  mode: OptimizationMode;
  models: VideoModel[];
  modelBId: string;
}) {
  const budget = inferBudget(prompt);
  const recommendation = recommendModel({
    prompt,
    selectedUseCase: "auto",
    optimizationMode: mode,
    budget,
  });
  const modelA = recommendation.recommendedModel;
  const selectedModelB = models.find((model) => model.id === modelBId);
  const modelB =
    selectedModelB && selectedModelB.id !== modelA.id
      ? selectedModelB
      : recommendation.fallbackModel.id !== modelA.id
        ? recommendation.fallbackModel
        : models.find((model) => model.id !== modelA.id) ?? models[0];

  return {
    modelA,
    modelB,
    routingConfidence: recommendation.confidence,
    scoreA: recommendation.scoringBreakdown[modelA.id],
    scoreB: recommendation.scoringBreakdown[modelB.id],
  };
}

function buildWinnerExplanation(
  winner: VideoModel,
  winnerScore: ModelScore,
  loser: VideoModel,
  loserScore: ModelScore,
  mode: OptimizationMode,
) {
  const lead = winnerScore.finalScore - loserScore.finalScore;
  const strongestSignal = getStrongestSignal(winnerScore, loserScore);

  return `${winner.name} beats ${loser.name} by ${lead} points in ${mode.replace("_", " ")} mode. Glacier locks Model A as its predicted route, then shows whether the comparison model can beat it on ${strongestSignal}, quality, cost, latency, reliability, and feedback.`;
}

function buildOtherStrength(model: VideoModel, score: ModelScore, winnerScore: ModelScore) {
  if (score.predictedQuality > winnerScore.predictedQuality) {
    return `${model.name} is better when maximum visual quality matters more than budget or speed.`;
  }
  if (score.reliabilityScore > winnerScore.reliabilityScore) {
    return `${model.name} is better when reliability is the primary constraint.`;
  }
  if (score.latencyScore > winnerScore.latencyScore) {
    return `${model.name} is better for faster iteration and lower-latency experiments.`;
  }
  if (score.costEfficiency > winnerScore.costEfficiency) {
    return `${model.name} is better for budget-sensitive drafts and low-cost simulations.`;
  }

  return `${model.name} is better when the user specifically wants ${model.bestFor.toLowerCase()}.`;
}

function getStrongestSignal(winner: ModelScore, loser: ModelScore) {
  const deltas = [
    { label: "use-case fit", value: winner.useCaseFit - loser.useCaseFit },
    { label: "quality", value: winner.predictedQuality - loser.predictedQuality },
    { label: "cost efficiency", value: winner.costEfficiency - loser.costEfficiency },
    { label: "latency", value: winner.latencyScore - loser.latencyScore },
    { label: "reliability", value: winner.reliabilityScore - loser.reliabilityScore },
    { label: "feedback", value: winner.feedbackScore - loser.feedbackScore },
  ];

  return deltas.sort((left, right) => right.value - left.value)[0].label;
}

function inferBudget(prompt: string) {
  const centsMatch = prompt.match(/\$0\.(\d{1,2})/);
  if (centsMatch) {
    return Number(centsMatch[1].padEnd(2, "0"));
  }

  const dollarMatch = prompt.match(/\$(\d+)(?:\.(\d{1,2}))?/);
  if (dollarMatch) {
    return Number(dollarMatch[1]) * 100 + Number((dollarMatch[2] ?? "0").padEnd(2, "0"));
  }

  if (/\bcheap|budget|under\b/i.test(prompt)) {
    return 50;
  }

  return undefined;
}

function formatMoney(cents: number) {
  return `$${(cents / 100).toFixed(2)}`;
}
