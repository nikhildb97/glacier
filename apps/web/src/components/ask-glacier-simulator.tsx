"use client";

import { useState } from "react";
import { type SupportedAspectRatio } from "@/lib/mock-data";
import {
  getUseCaseLabel,
  recommendModelAdaptive,
  type AdaptiveRecommendationResult,
  type OptimizationMode,
  type SelectedUseCase,
} from "@/lib/recommendation-engine";

// ── Feedback types ────────────────────────────────────────────────────────────

type IssueChip =
  | "too_slow"
  | "too_expensive"
  | "bad_motion"
  | "visual_artifacts"
  | "wrong_style"
  | "character_inconsistency"
  | "poor_prompt_following";

type FeedbackState = {
  thumb: "up" | "down" | null;
  rlhfScore: number;
  comment: string;
  issues: IssueChip[];
  submitted: boolean;
};

const ISSUE_CHIPS: Array<{ id: IssueChip; label: string }> = [
  { id: "too_slow", label: "Too slow" },
  { id: "too_expensive", label: "Too expensive" },
  { id: "bad_motion", label: "Bad motion" },
  { id: "visual_artifacts", label: "Visual artifacts" },
  { id: "wrong_style", label: "Wrong style" },
  { id: "character_inconsistency", label: "Character inconsistency" },
  { id: "poor_prompt_following", label: "Poor prompt following" },
];

function defaultFeedback(): FeedbackState {
  return { thumb: null, rlhfScore: 7, comment: "", issues: [], submitted: false };
}

type DurationOption = 5 | 10 | 15;
type SamplePrompt = {
  label: string;
  prompt: string;
  useCase: SelectedUseCase;
  mode: OptimizationMode;
  budget: number;
  duration: DurationOption;
  aspectRatio: SupportedAspectRatio;
};

const defaultPrompt =
  "Create a luxury perfume ad with slow camera movement, glass bottle reflection, golden background, cinematic 9:16.";

const useCaseOptions: Array<{ label: string; value: SelectedUseCase }> = [
  { label: "Auto", value: "auto" },
  { label: "Product Ad", value: "product_ad" },
  { label: "Social Reel", value: "social_reel" },
  { label: "Cinematic B-roll", value: "cinematic_broll" },
  { label: "Stock Footage", value: "stock_footage" },
  { label: "Animation", value: "animation" },
  { label: "Avatar / Talking Head", value: "avatar_talking_head" },
  { label: "Real Estate", value: "real_estate" },
  { label: "Fashion", value: "fashion" },
  { label: "Food", value: "food" },
  { label: "Gaming", value: "gaming" },
  { label: "Music Video", value: "music_video" },
  { label: "Educational Explainer", value: "educational_explainer" },
];

const modeOptions: Array<{ label: string; value: OptimizationMode }> = [
  { label: "Balanced", value: "balanced" },
  { label: "Cheapest", value: "cheapest" },
  { label: "Fastest", value: "fastest" },
  { label: "Highest Quality", value: "highest_quality" },
  { label: "Most Reliable", value: "most_reliable" },
];

const samplePrompts: SamplePrompt[] = [
  {
    label: "Product Ad",
    prompt:
      "Create a luxury perfume ad with slow camera movement, glass bottle reflection, golden background, cinematic 9:16.",
    useCase: "product_ad",
    mode: "highest_quality",
    budget: 250,
    duration: 10,
    aspectRatio: "9:16",
  },
  {
    label: "Cheap Social Reel",
    prompt:
      "I need a cheap 5-second product video for Instagram. It has to look premium but stay under $0.50.",
    useCase: "social_reel",
    mode: "cheapest",
    budget: 50,
    duration: 5,
    aspectRatio: "9:16",
  },
  {
    label: "Cinematic B-roll",
    prompt:
      "Create cinematic drone b-roll of a mountain road at sunrise with smooth camera movement and realistic lighting.",
    useCase: "cinematic_broll",
    mode: "highest_quality",
    budget: 350,
    duration: 15,
    aspectRatio: "16:9",
  },
  {
    label: "Animation",
    prompt:
      "Create a colorful animated mascot video introducing a new mobile app, playful style, 10 seconds.",
    useCase: "animation",
    mode: "balanced",
    budget: 180,
    duration: 10,
    aspectRatio: "1:1",
  },
  {
    label: "Real Estate",
    prompt:
      "Create a clean real estate walkthrough video for a modern apartment with bright natural lighting.",
    useCase: "real_estate",
    mode: "most_reliable",
    budget: 200,
    duration: 10,
    aspectRatio: "16:9",
  },
  {
    label: "Food",
    prompt:
      "Create a close-up restaurant promo video of pasta being plated with steam, cinematic lighting, vertical format.",
    useCase: "food",
    mode: "balanced",
    budget: 175,
    duration: 10,
    aspectRatio: "9:16",
  },
];

export function AskGlacierSimulator() {
  const [prompt, setPrompt] = useState(defaultPrompt);
  const [useCase, setUseCase] = useState<SelectedUseCase>("auto");
  const [mode, setMode] = useState<OptimizationMode>("balanced");
  const [budget, setBudget] = useState(250);
  const [duration, setDuration] = useState<DurationOption>(10);
  const [aspectRatio, setAspectRatio] = useState<SupportedAspectRatio>("9:16");
  const [result, setResult] = useState<AdaptiveRecommendationResult>(() =>
    recommendModelAdaptive({
      prompt: defaultPrompt,
      selectedUseCase: "auto",
      optimizationMode: "balanced",
      budget,
      durationSeconds: duration,
      aspectRatio: "9:16",
    }),
  );
  const [feedback, setFeedback] = useState<FeedbackState>(defaultFeedback);

  const runSimulation = () => {
    setResult(
      recommendModelAdaptive({
        prompt,
        selectedUseCase: useCase,
        optimizationMode: mode,
        budget,
        durationSeconds: duration,
        aspectRatio,
      }),
    );
    setFeedback(defaultFeedback());
  };

  const applySamplePrompt = (sample: SamplePrompt) => {
    setPrompt(sample.prompt);
    setUseCase(sample.useCase);
    setMode(sample.mode);
    setBudget(sample.budget);
    setDuration(sample.duration);
    setAspectRatio(sample.aspectRatio);
    setResult(
      recommendModelAdaptive({
        prompt: sample.prompt,
        selectedUseCase: sample.useCase,
        optimizationMode: sample.mode,
        budget: sample.budget,
        durationSeconds: sample.duration,
        aspectRatio: sample.aspectRatio,
      }),
    );
    setFeedback(defaultFeedback());
  };

  const updateFeedback = (patch: Partial<Omit<FeedbackState, "submitted">>) =>
    setFeedback((prev) => ({ ...prev, ...patch }));

  const submitFeedback = () =>
    setFeedback((prev) => ({ ...prev, submitted: true }));

  const reviseFeedback = () =>
    setFeedback((prev) => ({ ...prev, submitted: false }));

  const recommendedScore = result.scoringBreakdown[result.recommendedModel.id];
  const breakdownItems = [
    { label: "Use-case fit", value: recommendedScore.useCaseFit },
    { label: "Predicted quality", value: recommendedScore.predictedQuality },
    { label: "Cost efficiency", value: recommendedScore.costEfficiency },
    { label: "Latency score", value: recommendedScore.latencyScore },
    { label: "Reliability score", value: recommendedScore.reliabilityScore },
    { label: "Feedback score", value: recommendedScore.feedbackScore },
  ];

  return (
    <section className="ask-glacier-workbench">
      <div className="routing-form">
        <div className="sample-prompt-picker">
          <div>
            <p className="eyebrow">Sample prompts</p>
            <h2>Load a routed scenario</h2>
          </div>
          <div className="sample-prompt-grid">
            {samplePrompts.map((sample) => (
              <button
                className={prompt === sample.prompt ? "sample-prompt active" : "sample-prompt"}
                key={sample.label}
                onClick={() => applySamplePrompt(sample)}
                type="button"
              >
                {sample.label}
              </button>
            ))}
          </div>
        </div>

        <label>
          <span>Prompt</span>
          <textarea value={prompt} onChange={(event) => setPrompt(event.target.value)} />
        </label>

        <div className="form-grid">
          <SelectField
            label="Use case"
            onChange={setUseCase}
            options={useCaseOptions}
            value={useCase}
          />
          <SelectField
            label="Optimization mode"
            onChange={setMode}
            options={modeOptions}
            value={mode}
          />
          <label>
            <span>Budget</span>
            <input
              min={0}
              onChange={(event) => setBudget(Number(event.target.value))}
              type="number"
              value={budget}
            />
          </label>
          <label>
            <span>Duration</span>
            <select
              onChange={(event) => setDuration(Number(event.target.value) as DurationOption)}
              value={duration}
            >
              <option value={5}>5 seconds</option>
              <option value={10}>10 seconds</option>
              <option value={15}>15 seconds</option>
            </select>
          </label>
          <label>
            <span>Aspect ratio</span>
            <select
              onChange={(event) => setAspectRatio(event.target.value as SupportedAspectRatio)}
              value={aspectRatio}
            >
              <option value="9:16">9:16</option>
              <option value="16:9">16:9</option>
              <option value="1:1">1:1</option>
            </select>
          </label>
        </div>

        <button className="button primary routing-button" onClick={runSimulation} type="button">
          Simulate Routing
        </button>
      </div>

      <aside className="routing-result" aria-label="Simulated routing result">
        <p className="eyebrow">Simulated decision</p>
        <div className="result-hero">
          <span>Recommended model</span>
          <h2>{result.recommendedModel.name}</h2>
          <div className="result-hero-footer">
            <strong>{result.confidence}% confidence</strong>
            <span className="result-provider">{result.recommendedModel.provider}</span>
            {result.exploration && (
              <span className="exploration-badge">Exploration</span>
            )}
            <span className="route-class-badge">{result.policyType.replace("_", " ").toUpperCase()}</span>
          </div>
        </div>

        <div className="result-metrics">
          <ResultMetric label="Provider" value={result.recommendedModel.provider} />
          <ResultMetric label="Detected use case" value={getUseCaseLabel(result.profile.useCase)} />
          <ResultMetric
            label="Predicted reward"
            value={`${(result.predictedReward * 100).toFixed(1)}%`}
          />
          <ResultMetric
            label="Uncertainty"
            value={`${(result.uncertainty * 100).toFixed(1)}%`}
          />
          <ResultMetric label="Bandit score" value={result.finalBanditScore.toFixed(3)} />
          <ResultMetric
            label="Drift score"
            value={`${(result.driftScore * 100).toFixed(1)}%`}
          />
          <ResultMetric
            label="Est. cost"
            value={`$${result.recommendedModel.avgCostUsd.toFixed(2)}`}
          />
          <ResultMetric
            label="Est. latency"
            value={`${(result.recommendedModel.p95LatencyMs / 1000).toFixed(0)}s p95`}
          />
        </div>

        <div className="explanation-card operator-explanation">
          <div className="operator-explanation-header">
            <h3>Operator explanation</h3>
            <span className={`confidence-badge confidence-${result.operatorExplanation.confidence}`}>
              {result.operatorExplanation.confidence} confidence
            </span>
          </div>
          <p className="explanation-summary">{result.operatorExplanation.summary}</p>
          <p>{result.operatorExplanation.whyThisModel}</p>
          <p>{result.operatorExplanation.whyNotRunnerUp}</p>
          <div className="operator-lists">
            <div>
              <p className="eyebrow">Key metrics</p>
              <ul>
                {result.operatorExplanation.mainMetrics.map((m) => (
                  <li key={m}>{m}</li>
                ))}
              </ul>
            </div>
            <div>
              <p className="eyebrow">Tradeoffs</p>
              <ul>
                {result.operatorExplanation.tradeoffs.map((t) => (
                  <li key={t}>{t}</li>
                ))}
              </ul>
            </div>
            <div>
              <p className="eyebrow">Risks</p>
              <ul>
                {result.operatorExplanation.risks.map((r) => (
                  <li key={r}>{r}</li>
                ))}
              </ul>
            </div>
          </div>
        </div>

        <div className="runner-up-panel">
          <p className="eyebrow">Runner-up</p>
          <div className="runner-up-row">
            <div>
              <strong>{result.runnerUp.name}</strong>
              <span>{result.runnerUp.provider}</span>
            </div>
            <div className="runner-up-scores">
              {(() => {
                const ru = result.candidateScores.find((c) => c.modelId === result.runnerUp.id);
                return (
                  <>
                    <span>Reward {((ru?.predictedReward ?? 0) * 100).toFixed(1)}%</span>
                    <span>UCB {ru?.finalBanditScore.toFixed(3) ?? "—"}</span>
                  </>
                );
              })()}
            </div>
          </div>
        </div>

        <div className="scoring-breakdown-panel">
          <div className="section-heading compact">
            <p className="eyebrow">Scoring Breakdown</p>
            <h2>{result.recommendedModel.name}</h2>
          </div>
          <div className="breakdown-grid">
            {breakdownItems.map((item) => (
              <ScoreBar label={item.label} value={item.value} key={item.label} />
            ))}
          </div>
        </div>

        <FeedbackPanel
          modelName={result.recommendedModel.name}
          feedback={feedback}
          onChange={updateFeedback}
          onSubmit={submitFeedback}
          onRevise={reviseFeedback}
        />
      </aside>

      <section className="candidate-comparison-panel">
        <div className="section-heading compact">
          <p className="eyebrow">Candidate ranking</p>
          <h2>All models scored by Glacier</h2>
        </div>
        <div className="candidate-comparison-table" role="table" aria-label="Ranked model candidates">
          <div className="candidate-comparison-row header" role="row">
            <span role="columnheader">Rank</span>
            <span role="columnheader">Model</span>
            <span role="columnheader">Best for</span>
            <span role="columnheader">Final score</span>
            <span role="columnheader">Quality</span>
            <span role="columnheader">Cost</span>
            <span role="columnheader">Latency</span>
            <span role="columnheader">Reliability</span>
            <span role="columnheader">Reward</span>
            <span role="columnheader">Uncertainty</span>
            <span role="columnheader">UCB score</span>
            <span role="columnheader">Why it ranked here</span>
          </div>
          {result.candidates.map((candidate, index) => {
            const adaptive = result.candidateScores.find(
              (c) => c.modelId === candidate.model.id,
            );
            return (
              <div className="candidate-comparison-row" role="row" key={candidate.model.id}>
                <strong data-label="Rank" role="cell">
                  #{index + 1}
                </strong>
                <div data-label="Model" role="cell">
                  <strong>{candidate.model.name}</strong>
                  <span>{candidate.model.provider}</span>
                </div>
                <span data-label="Best for" role="cell">
                  {candidate.model.bestFor}
                </span>
                <ScoreCell label="Final score" value={candidate.score.finalScore} />
                <ScoreCell label="Quality" value={candidate.score.predictedQuality} />
                <ScoreCell label="Cost" value={candidate.score.costEfficiency} />
                <span data-label="Latency" role="cell">
                  {candidate.model.estimatedLatencySeconds}s
                </span>
                <ScoreCell label="Reliability" value={candidate.score.reliabilityScore} />
                <ScoreCell
                  label="Reward"
                  value={Math.round((adaptive?.predictedReward ?? 0) * 100)}
                />
                <ScoreCell
                  label="Uncertainty"
                  value={Math.round((adaptive?.uncertainty ?? 0) * 100)}
                />
                <span data-label="UCB score" role="cell">
                  {adaptive?.finalBanditScore.toFixed(3) ?? "—"}
                </span>
                <span data-label="Why it ranked here" role="cell">
                  {getRankReason(candidate, index)}
                </span>
              </div>
            );
          })}
        </div>
      </section>
    </section>
  );
}

function ScoreBar({ label, value }: { label: string; value: number }) {
  return (
    <div className="score-bar">
      <span>{label}</span>
      <meter max={100} value={value} />
      <strong>{value}</strong>
    </div>
  );
}

function ScoreCell({ label, value }: { label: string; value: number }) {
  return (
    <div className="table-score-cell" data-label={label} role="cell">
      <meter max={100} value={value} />
      <strong>{value}</strong>
    </div>
  );
}

function getRankReason(candidate: AdaptiveRecommendationResult["candidates"][number], index: number) {
  if (index === 0) {
    return "Best total score across fit, quality, reliability, cost, and latency.";
  }

  const caveats = [];

  if (candidate.costRisk) {
    caveats.push("cost risk");
  }
  if (!candidate.formatSupported) {
    caveats.push("format mismatch");
  }
  if (!candidate.durationSupported) {
    caveats.push("duration limit");
  }

  if (caveats.length > 0) {
    return `Strong candidate, but ranked lower due to ${caveats.join(", ")}.`;
  }

  if (candidate.score.useCaseFit < 75) {
    return "Lower use-case fit for this prompt profile.";
  }

  return "Useful alternative, but weaker aggregate tradeoff than higher-ranked models.";
}

function SelectField<T extends string>({
  label,
  value,
  onChange,
  options,
}: {
  label: string;
  value: T;
  onChange: (value: T) => void;
  options: Array<{ label: string; value: T }>;
}) {
  return (
    <label>
      <span>{label}</span>
      <select value={value} onChange={(event) => onChange(event.target.value as T)}>
        {options.map((option) => (
          <option value={option.value} key={option.value}>
            {option.label}
          </option>
        ))}
      </select>
    </label>
  );
}

function ResultMetric({ label, value }: { label: string; value: string }) {
  return (
    <div>
      <span>{label}</span>
      <strong>{value}</strong>
    </div>
  );
}

// ── Feedback panel ────────────────────────────────────────────────────────────

function FeedbackPanel({
  modelName,
  feedback,
  onChange,
  onSubmit,
  onRevise,
}: {
  modelName: string;
  feedback: FeedbackState;
  onChange: (patch: Partial<Omit<FeedbackState, "submitted">>) => void;
  onSubmit: () => void;
  onRevise: () => void;
}) {
  const toggleIssue = (id: IssueChip) =>
    onChange({
      issues: feedback.issues.includes(id)
        ? feedback.issues.filter((i) => i !== id)
        : [...feedback.issues, id],
    });

  if (feedback.submitted) {
    const thumbLabel =
      feedback.thumb === "up" ? "Positive" : feedback.thumb === "down" ? "Negative" : "No vote";
    const issueCount = feedback.issues.length;
    return (
      <div className="feedback-panel">
        <div className="feedback-captured">
          <span className="feedback-captured-check">&#10003;</span>
          <div className="feedback-captured-body">
            <strong>Feedback captured</strong>
            <p>
              {thumbLabel} &middot; Score {feedback.rlhfScore}/10
              {issueCount > 0 && ` · ${issueCount} issue${issueCount > 1 ? "s" : ""} flagged`}
            </p>
          </div>
          <button className="feedback-revise-btn" onClick={onRevise} type="button">
            Revise
          </button>
        </div>
      </div>
    );
  }

  const canSubmit =
    feedback.thumb !== null || feedback.issues.length > 0 || feedback.comment.trim().length > 0;

  return (
    <div className="feedback-panel">
      <div className="feedback-panel-header">
        <h3>Rate this route</h3>
        <span className="feedback-model-tag">{modelName}</span>
      </div>

      <div className="thumb-buttons">
        <button
          aria-pressed={feedback.thumb === "up"}
          className={`thumb-btn up${feedback.thumb === "up" ? " active" : ""}`}
          onClick={() => onChange({ thumb: feedback.thumb === "up" ? null : "up" })}
          type="button"
        >
          <ThumbUpIcon />
          Good route
        </button>
        <button
          aria-pressed={feedback.thumb === "down"}
          className={`thumb-btn down${feedback.thumb === "down" ? " active" : ""}`}
          onClick={() => onChange({ thumb: feedback.thumb === "down" ? null : "down" })}
          type="button"
        >
          <ThumbDownIcon />
          Bad route
        </button>
      </div>

      <div className="feedback-slider-section">
        <div className="feedback-slider-header">
          <span>Quality score</span>
          <strong className="rlhf-value">
            {feedback.rlhfScore}<span>/10</span>
          </strong>
        </div>
        <input
          className="rlhf-slider"
          max={10}
          min={1}
          onChange={(e) => onChange({ rlhfScore: Number(e.target.value) })}
          step={1}
          type="range"
          value={feedback.rlhfScore}
        />
      </div>

      <div className="feedback-chips-section">
        <span className="feedback-chips-label">Flag issues</span>
        <div className="issue-chips">
          {ISSUE_CHIPS.map(({ id, label }) => (
            <button
              aria-pressed={feedback.issues.includes(id)}
              className={`issue-chip${feedback.issues.includes(id) ? " active" : ""}`}
              key={id}
              onClick={() => toggleIssue(id)}
              type="button"
            >
              {label}
            </button>
          ))}
        </div>
      </div>

      <div className="feedback-comment-section">
        <span className="feedback-chips-label">Comment</span>
        <textarea
          className="feedback-comment"
          onChange={(e) => onChange({ comment: e.target.value })}
          placeholder="Describe what went wrong or what worked well…"
          rows={3}
          value={feedback.comment}
        />
      </div>

      <button
        className="button primary feedback-submit-btn"
        disabled={!canSubmit}
        onClick={onSubmit}
        type="button"
      >
        Submit feedback
      </button>
    </div>
  );
}

function ThumbUpIcon() {
  return (
    <svg aria-hidden="true" fill="currentColor" height="16" viewBox="0 0 24 24" width="16">
      <path d="M14 9V5a3 3 0 0 0-3-3l-4 9v11h11.28a2 2 0 0 0 2-1.7l1.38-9a2 2 0 0 0-2-2.3H14z" />
      <path d="M7 22H4a2 2 0 0 1-2-2v-7a2 2 0 0 1 2-2h3" />
    </svg>
  );
}

function ThumbDownIcon() {
  return (
    <svg aria-hidden="true" fill="currentColor" height="16" viewBox="0 0 24 24" width="16">
      <path d="M10 15v4a3 3 0 0 0 3 3l4-9V2H5.72a2 2 0 0 0-2 1.7l-1.38 9a2 2 0 0 0 2 2.3H10z" />
      <path d="M17 2h2.67A2.31 2.31 0 0 1 22 4v7a2.31 2.31 0 0 1-2.33 2H17" />
    </svg>
  );
}
