"use client";

import { useState } from "react";
import { getAllModels, type VideoModel } from "@/lib/mock-data";
import {
  classifyPrompt,
  getUseCaseLabel,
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
  const [modelAId, setModelAId] = useState("glacier-product-pro");
  const [modelBId, setModelBId] = useState("glacier-budget-open");
  const [mode, setMode] = useState<OptimizationMode>("cheapest");
  const [result, setResult] = useState<BattleResult>(() =>
    compareModels({
      prompt: defaultPrompt,
      modelAId: "glacier-product-pro",
      modelBId: "glacier-budget-open",
      mode: "cheapest",
      models,
    }),
  );

  const runComparison = () => {
    setResult(compareModels({ prompt, modelAId, modelBId, mode, models }));
  };

  return (
    <section className="model-battle-workbench">
      <div className="model-battle-form">
        <p className="eyebrow">Predicted comparison</p>
        <label>
          <span>Prompt</span>
          <textarea value={prompt} onChange={(event) => setPrompt(event.target.value)} />
        </label>
        <div className="battle-form-grid">
          <ModelSelect label="Model A" models={models} value={modelAId} onChange={setModelAId} />
          <ModelSelect label="Model B" models={models} value={modelBId} onChange={setModelBId} />
          <label>
            <span>Optimization mode</span>
            <select value={mode} onChange={(event) => setMode(event.target.value as OptimizationMode)}>
              {modeOptions.map((option) => (
                <option value={option.value} key={option.value}>
                  {option.label}
                </option>
              ))}
            </select>
          </label>
        </div>
        <button className="button primary routing-button" onClick={runComparison} type="button">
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
          </small>
        </div>

        <div className="battle-score-card-grid">
          <BattleScoreCard label="Model A" model={result.modelA} score={result.scoreA} winner={result.winner.id === result.modelA.id} />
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
  label,
  models,
  onChange,
  value,
}: {
  label: string;
  models: VideoModel[];
  onChange: (value: string) => void;
  value: string;
}) {
  return (
    <label>
      <span>{label}</span>
      <select value={value} onChange={(event) => onChange(event.target.value)}>
        {models.map((model) => (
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
  modelAId,
  modelBId,
  mode,
  models,
}: {
  prompt: string;
  modelAId: string;
  modelBId: string;
  mode: OptimizationMode;
  models: VideoModel[];
}): BattleResult {
  const modelA = models.find((model) => model.id === modelAId) ?? models[0];
  const modelB = models.find((model) => model.id === modelBId) ?? models[1];
  const budget = inferBudget(prompt);
  const profile = classifyPrompt(prompt, "auto");
  const scoreA = scoreModel(modelA, profile, mode, budget);
  const scoreB = scoreModel(modelB, profile, mode, budget);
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
    budget,
    winnerExplanation: buildWinnerExplanation(winner, winnerScore, loser, loserScore, mode),
    otherModelStrength: buildOtherStrength(loser, loserScore, winnerScore),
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

  return `${winner.name} beats ${loser.name} by ${lead} points in ${mode.replace("_", " ")} mode. The deciding signal is ${strongestSignal}, while still preserving a ${winnerScore.predictedQuality}/100 predicted quality score.`;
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
