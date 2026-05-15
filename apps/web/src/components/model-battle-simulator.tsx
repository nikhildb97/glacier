"use client";

import { useState } from "react";
import { getAllModels, type VideoModel } from "@/lib/mock-data";
import {
  classifyPrompt,
  getUseCaseLabel,
  recommendModelAdaptive,
  type CandidateRewardBreakdown,
  type ModelScore,
  type OptimizationMode,
} from "@/lib/recommendation-engine";

type BattleResult = {
  modelA: VideoModel;
  modelB: VideoModel;
  scoreA: ModelScore;
  scoreB: ModelScore;
  adaptiveA: CandidateRewardBreakdown;
  adaptiveB: CandidateRewardBreakdown;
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
  const [modelBId, setModelBId] = useState("kling-2");
  const [mode, setMode] = useState<OptimizationMode>("cheapest");
  const [result, setResult] = useState<BattleResult>(() =>
    compareModels({ prompt: defaultPrompt, modelBId: "kling-2", mode: "cheapest", models }),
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
    const next = compareModels({ prompt: nextPrompt, modelBId: nextModelBId, mode: nextMode, models });
    setModelBId(next.modelB.id);
    setResult(next);
  };

  const updatePrompt = (next: string) => { setPrompt(next); refreshComparison({ nextPrompt: next }); };
  const updateMode = (next: OptimizationMode) => { setMode(next); refreshComparison({ nextMode: next }); };
  const updateModelB = (next: string) => refreshComparison({ nextModelBId: next });

  // Normalise cost and latency to 0-100 for meter display (inverted: lower raw = higher score)
  const costRange = Math.max(result.modelA.avgCostUsd, result.modelB.avgCostUsd) - Math.min(result.modelA.avgCostUsd, result.modelB.avgCostUsd) || 1;
  const costMin = Math.min(result.modelA.avgCostUsd, result.modelB.avgCostUsd);
  const normCostA = Math.round(100 - ((result.modelA.avgCostUsd - costMin) / costRange) * 100);
  const normCostB = Math.round(100 - ((result.modelB.avgCostUsd - costMin) / costRange) * 100);

  const latRange = Math.max(result.modelA.p95LatencyMs, result.modelB.p95LatencyMs) - Math.min(result.modelA.p95LatencyMs, result.modelB.p95LatencyMs) || 1;
  const latMin = Math.min(result.modelA.p95LatencyMs, result.modelB.p95LatencyMs);
  const normLatA = Math.round(100 - ((result.modelA.p95LatencyMs - latMin) / latRange) * 100);
  const normLatB = Math.round(100 - ((result.modelB.p95LatencyMs - latMin) / latRange) * 100);

  const winnerAdaptive = result.winner.id === result.modelA.id ? result.adaptiveA : result.adaptiveB;

  return (
    <section className="model-battle-workbench">
      <div className="model-battle-form">
        <p className="eyebrow">Predicted comparison</p>
        <div className="locked-route-card">
          <span>Model A — Glacier adaptive route</span>
          <strong>{result.modelA.name}</strong>
          <p>
            Glacier selects Model A via UCB bandit policy at {result.routingConfidence}% routing
            confidence. Compare any challenger as Model B.
          </p>
        </div>
        <label>
          <span>Prompt</span>
          <textarea value={prompt} onChange={(e) => updatePrompt(e.target.value)} />
        </label>
        <div className="battle-form-grid">
          <ModelSelect
            disabledModelId={result.modelA.id}
            label="Model B"
            models={models}
            value={effectiveModelBId}
            onChange={updateModelB}
          />
          <label>
            <span>Optimization mode</span>
            <select value={mode} onChange={(e) => updateMode(e.target.value as OptimizationMode)}>
              {modeOptions.map((opt) => (
                <option key={opt.value} value={opt.value}>{opt.label}</option>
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
          <h2>{result.winner.name}</h2>
          <div className="battle-winner-footer">
            <strong>{result.confidence}% confidence</strong>
            <span className="route-class-badge">UCB</span>
          </div>
          <small>
            Reward {(winnerAdaptive.predictedReward * 100).toFixed(1)}%
            {" · "}Bandit {winnerAdaptive.finalBanditScore.toFixed(3)}
            {" · "}Use case: {result.detectedUseCase}
            {result.budget ? ` · Budget ${formatMoney(result.budget)}` : ""}
          </small>
        </div>

        <div className="battle-score-card-grid">
          <BattleScoreCard
            adaptive={result.adaptiveA}
            label="Model A — Glacier route"
            model={result.modelA}
            winner={result.winner.id === result.modelA.id}
          />
          <BattleScoreCard
            adaptive={result.adaptiveB}
            label="Model B — Challenger"
            model={result.modelB}
            winner={result.winner.id === result.modelB.id}
          />
        </div>

        <div className="battle-comparison-table" role="table" aria-label="Side-by-side adaptive model comparison">
          <div className="battle-comparison-row header" role="row">
            <span role="columnheader">Signal</span>
            <span role="columnheader">Model A</span>
            <span role="columnheader">Model B</span>
          </div>

          <ComparisonRow
            label="Predicted reward"
            leftVal={Math.round(result.adaptiveA.predictedReward * 100)}
            rightVal={Math.round(result.adaptiveB.predictedReward * 100)}
            leftFormatted={`${(result.adaptiveA.predictedReward * 100).toFixed(1)}%`}
            rightFormatted={`${(result.adaptiveB.predictedReward * 100).toFixed(1)}%`}
          />
          <ComparisonRow
            label="Uncertainty"
            leftVal={Math.round(result.adaptiveA.uncertainty * 100)}
            rightVal={Math.round(result.adaptiveB.uncertainty * 100)}
            leftFormatted={`${(result.adaptiveA.uncertainty * 100).toFixed(0)}%`}
            rightFormatted={`${(result.adaptiveB.uncertainty * 100).toFixed(0)}%`}
            lowerBetter
          />
          <ComparisonRow
            label="UCB bandit score"
            leftVal={Math.round(result.adaptiveA.finalBanditScore * 100)}
            rightVal={Math.round(result.adaptiveB.finalBanditScore * 100)}
            leftFormatted={result.adaptiveA.finalBanditScore.toFixed(3)}
            rightFormatted={result.adaptiveB.finalBanditScore.toFixed(3)}
          />
          <ComparisonRow
            label="Quality score"
            leftVal={result.scoreA.predictedQuality}
            rightVal={result.scoreB.predictedQuality}
          />
          <ComparisonRow
            label="Use-case fit"
            leftVal={result.scoreA.useCaseFit}
            rightVal={result.scoreB.useCaseFit}
          />
          <ComparisonRow
            label="Reliability"
            leftVal={result.modelA.reliabilityScore}
            rightVal={result.modelB.reliabilityScore}
          />
          <ComparisonRow
            label="Historical RLHF"
            leftVal={Math.round(result.modelA.avgRlhfScore * 100)}
            rightVal={Math.round(result.modelB.avgRlhfScore * 100)}
            leftFormatted={`${(result.modelA.avgRlhfScore * 100).toFixed(0)}%`}
            rightFormatted={`${(result.modelB.avgRlhfScore * 100).toFixed(0)}%`}
          />
          <ComparisonRow
            label="Success rate"
            leftVal={Math.round(result.modelA.successRate * 100)}
            rightVal={Math.round(result.modelB.successRate * 100)}
            leftFormatted={`${(result.modelA.successRate * 100).toFixed(0)}%`}
            rightFormatted={`${(result.modelB.successRate * 100).toFixed(0)}%`}
          />
          <ComparisonRow
            label="Error rate"
            leftVal={Math.round(result.modelA.errorRate * 100)}
            rightVal={Math.round(result.modelB.errorRate * 100)}
            leftFormatted={`${(result.modelA.errorRate * 100).toFixed(0)}%`}
            rightFormatted={`${(result.modelB.errorRate * 100).toFixed(0)}%`}
            lowerBetter
          />
          <ComparisonRow
            label="Avg cost"
            leftVal={normCostA}
            rightVal={normCostB}
            leftFormatted={`$${result.modelA.avgCostUsd.toFixed(2)}`}
            rightFormatted={`$${result.modelB.avgCostUsd.toFixed(2)}`}
          />
          <ComparisonRow
            label="p95 Latency"
            leftVal={normLatA}
            rightVal={normLatB}
            leftFormatted={`${(result.modelA.p95LatencyMs / 1000).toFixed(0)}s`}
            rightFormatted={`${(result.modelB.p95LatencyMs / 1000).toFixed(0)}s`}
          />
        </div>

        <div className="battle-explanation-grid">
          <article>
            <h3>{result.winner.name} wins because&hellip;</h3>
            <p>{result.winnerExplanation}</p>
          </article>
          <article>
            <h3>{result.loser.name} is better for&hellip;</h3>
            <p>{result.otherModelStrength}</p>
          </article>
        </div>
      </aside>
    </section>
  );
}

// ── Sub-components ───────────────────────────────────────────────────────────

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
      <select value={value} onChange={(e) => onChange(e.target.value)}>
        {models
          .filter((m) => m.id !== disabledModelId)
          .map((m) => (
            <option key={m.id} value={m.id}>{m.name}</option>
          ))}
      </select>
    </label>
  );
}

function BattleScoreCard({
  adaptive,
  label,
  model,
  winner,
}: {
  adaptive: CandidateRewardBreakdown;
  label: string;
  model: VideoModel;
  winner: boolean;
}) {
  return (
    <article className={winner ? "battle-score-card winner" : "battle-score-card"}>
      <span>{label}</span>
      <h3>{model.name}</h3>
      <div className="battle-score-card-adaptive">
        <div>
          <span>Predicted reward</span>
          <strong>{(adaptive.predictedReward * 100).toFixed(1)}%</strong>
        </div>
        <div>
          <span>UCB score</span>
          <strong>{adaptive.finalBanditScore.toFixed(3)}</strong>
        </div>
        <div>
          <span>Uncertainty</span>
          <strong>{(adaptive.uncertainty * 100).toFixed(0)}%</strong>
        </div>
      </div>
      <p>{model.provider} · {model.bestFor}</p>
    </article>
  );
}

function ComparisonRow({
  label,
  leftVal,
  rightVal,
  leftFormatted,
  rightFormatted,
  lowerBetter = false,
}: {
  label: string;
  leftVal: number;
  rightVal: number;
  leftFormatted?: string;
  rightFormatted?: string;
  lowerBetter?: boolean;
}) {
  const leftWins = lowerBetter ? leftVal <= rightVal : leftVal >= rightVal;
  return (
    <div className="battle-comparison-row" role="row">
      <strong role="cell">{label}</strong>
      <BattleCell label="Model A" meterVal={leftVal} formatted={leftFormatted} wins={leftWins} />
      <BattleCell label="Model B" meterVal={rightVal} formatted={rightFormatted} wins={!leftWins} />
    </div>
  );
}

function BattleCell({
  label,
  meterVal,
  formatted,
  wins,
}: {
  label: string;
  meterVal: number;
  formatted?: string;
  wins: boolean;
}) {
  return (
    <div className={`battle-metric-cell${wins ? " wins" : ""}`} data-label={label} role="cell">
      <meter max={100} value={meterVal} />
      <strong>{formatted ?? meterVal}</strong>
    </div>
  );
}

// ── Business logic ───────────────────────────────────────────────────────────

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
  const adaptive = recommendModelAdaptive({ prompt, selectedUseCase: "auto", optimizationMode: mode, budget });
  const profile = classifyPrompt(prompt, "auto");
  const modelA = adaptive.recommendedModel;

  const selectedB = models.find((m) => m.id === modelBId);
  const modelB =
    selectedB && selectedB.id !== modelA.id
      ? selectedB
      : adaptive.fallbackModel.id !== modelA.id
        ? adaptive.fallbackModel
        : models.find((m) => m.id !== modelA.id) ?? models[0];

  const scoreA = adaptive.scoringBreakdown[modelA.id];
  const scoreB = adaptive.scoringBreakdown[modelB.id];
  const adaptiveA = adaptive.candidateScores.find((c) => c.modelId === modelA.id)!;
  const adaptiveB = adaptive.candidateScores.find((c) => c.modelId === modelB.id)!;

  const winner = adaptiveA.finalBanditScore >= adaptiveB.finalBanditScore ? modelA : modelB;
  const loser = winner.id === modelA.id ? modelB : modelA;
  const winnerAdaptive = winner.id === modelA.id ? adaptiveA : adaptiveB;
  const loserAdaptive = winner.id === modelA.id ? adaptiveB : adaptiveA;

  const scoreDelta = Math.abs(adaptiveA.finalBanditScore - adaptiveB.finalBanditScore);
  const confidence = Math.min(97, Math.max(68, 70 + Math.round(scoreDelta * 120)));

  return {
    modelA,
    modelB,
    scoreA,
    scoreB,
    adaptiveA,
    adaptiveB,
    winner,
    loser,
    confidence,
    detectedUseCase: getUseCaseLabel(profile.useCase),
    routingConfidence: adaptive.confidence,
    budget,
    winnerExplanation: buildAdaptiveWinnerExplanation(winner, winnerAdaptive, loser, loserAdaptive),
    otherModelStrength: buildAdaptiveLoserStrength(loser, loserAdaptive, winner, winnerAdaptive),
  };
}

function buildAdaptiveWinnerExplanation(
  winner: VideoModel,
  winnerAdaptive: CandidateRewardBreakdown,
  loser: VideoModel,
  loserAdaptive: CandidateRewardBreakdown,
): string {
  const ucbGap = (winnerAdaptive.finalBanditScore - loserAdaptive.finalBanditScore).toFixed(3);
  const rewardDeltaPp = ((winnerAdaptive.predictedReward - loserAdaptive.predictedReward) * 100).toFixed(1);

  const signals = [
    { label: "historical RLHF preference", delta: winner.avgRlhfScore - loser.avgRlhfScore },
    { label: "use-case capability match", delta: (winnerAdaptive.capabilityMatch ? 1 : 0) - (loserAdaptive.capabilityMatch ? 1 : 0) },
    { label: "success rate", delta: winner.successRate - loser.successRate },
    { label: "reliability", delta: (winner.reliabilityScore - loser.reliabilityScore) / 100 },
  ];
  const topSignal = [...signals].sort((a, b) => Math.abs(b.delta) - Math.abs(a.delta))[0].label;

  return (
    `${winner.name} takes the UCB bandit decision with a score of ` +
    `${winnerAdaptive.finalBanditScore.toFixed(3)} vs ${loserAdaptive.finalBanditScore.toFixed(3)} ` +
    `(gap: ${ucbGap}). Predicted reward is ${Math.abs(Number(rewardDeltaPp))}pp higher, driven ` +
    `primarily by stronger ${topSignal}. Glacier's bandit policy also favours ${winner.name} ` +
    `because its reward estimate carries lower uncertainty ` +
    `(${(winnerAdaptive.uncertainty * 100).toFixed(0)}% vs ${(loserAdaptive.uncertainty * 100).toFixed(0)}% ` +
    `for the challenger), giving the acquisition function more confidence.`
  );
}

function buildAdaptiveLoserStrength(
  loser: VideoModel,
  loserAdaptive: CandidateRewardBreakdown,
  winner: VideoModel,
  winnerAdaptive: CandidateRewardBreakdown,
): string {
  if (loser.avgCostUsd < winner.avgCostUsd) {
    const pct = Math.round((1 - loser.avgCostUsd / winner.avgCostUsd) * 100);
    return (
      `${loser.name} costs ${pct}% less per generation ($${loser.avgCostUsd.toFixed(2)} vs ` +
      `$${winner.avgCostUsd.toFixed(2)}). Route here when budget is the binding constraint ` +
      `and the reward margin can be traded for cost savings.`
    );
  }
  if (loser.p95LatencyMs < winner.p95LatencyMs) {
    const pct = Math.round((1 - loser.p95LatencyMs / winner.p95LatencyMs) * 100);
    return (
      `${loser.name} is ${pct}% faster at p95 ` +
      `(${(loser.p95LatencyMs / 1000).toFixed(0)}s vs ${(winner.p95LatencyMs / 1000).toFixed(0)}s). ` +
      `Prefer this model for rapid iteration loops where time-to-first-frame matters more than reward optimisation.`
    );
  }
  if (loserAdaptive.uncertainty < winnerAdaptive.uncertainty) {
    return (
      `${loser.name} has lower reward uncertainty ` +
      `(${(loserAdaptive.uncertainty * 100).toFixed(0)}% vs ${(winnerAdaptive.uncertainty * 100).toFixed(0)}%) — ` +
      `its behaviour is more predictable. Route here when consistency matters more than expected reward.`
    );
  }
  if (loser.successRate > winner.successRate) {
    return (
      `${loser.name} has a higher job success rate ` +
      `(${(loser.successRate * 100).toFixed(0)}% vs ${(winner.successRate * 100).toFixed(0)}%) — ` +
      `fewer retries and more consistent output under load.`
    );
  }
  return (
    `${loser.name} is the stronger choice when specifically targeting ${loser.bestFor.toLowerCase()}. ` +
    `Its use-case specialisation may outperform the global bandit recommendation in that narrow context.`
  );
}

function inferBudget(prompt: string) {
  const centsMatch = prompt.match(/\$0\.(\d{1,2})/);
  if (centsMatch) return Number(centsMatch[1].padEnd(2, "0"));
  const dollarMatch = prompt.match(/\$(\d+)(?:\.(\d{1,2}))?/);
  if (dollarMatch) return Number(dollarMatch[1]) * 100 + Number((dollarMatch[2] ?? "0").padEnd(2, "0"));
  if (/\bcheap|budget|under\b/i.test(prompt)) return 50;
  return undefined;
}

function formatMoney(cents: number) {
  return `$${(cents / 100).toFixed(2)}`;
}
