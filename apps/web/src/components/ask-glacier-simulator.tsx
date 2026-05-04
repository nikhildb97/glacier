"use client";

import { useState } from "react";
import { type SupportedAspectRatio } from "@/lib/mock-data";
import {
  getUseCaseLabel,
  recommendModel,
  type OptimizationMode,
  type RecommendationResult,
  type SelectedUseCase,
} from "@/lib/recommendation-engine";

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
  const [result, setResult] = useState<RecommendationResult>(() =>
    recommendModel({
      prompt: defaultPrompt,
      selectedUseCase: "auto",
      optimizationMode: "balanced",
      budget,
      durationSeconds: duration,
      aspectRatio: "9:16",
    }),
  );

  const runSimulation = () => {
    setResult(
      recommendModel({
        prompt,
        selectedUseCase: useCase,
        optimizationMode: mode,
        budget,
        durationSeconds: duration,
        aspectRatio,
      }),
    );
  };
  const applySamplePrompt = (sample: SamplePrompt) => {
    setPrompt(sample.prompt);
    setUseCase(sample.useCase);
    setMode(sample.mode);
    setBudget(sample.budget);
    setDuration(sample.duration);
    setAspectRatio(sample.aspectRatio);
    setResult(
      recommendModel({
        prompt: sample.prompt,
        selectedUseCase: sample.useCase,
        optimizationMode: sample.mode,
        budget: sample.budget,
        durationSeconds: sample.duration,
        aspectRatio: sample.aspectRatio,
      }),
    );
  };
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
          <strong>{result.confidence}% confidence</strong>
        </div>

        <div className="result-metrics">
          <ResultMetric label="Detected use case" value={getUseCaseLabel(result.profile.useCase)} />
          <ResultMetric
            label="Estimated cost"
            value={`$${(result.recommendedModel.costPerGenerationCents / 100).toFixed(2)}`}
          />
          <ResultMetric
            label="Estimated latency"
            value={`${result.recommendedModel.estimatedLatencySeconds}s`}
          />
          <ResultMetric
            label="Expected quality"
            value={`${result.scoringBreakdown[result.recommendedModel.id].predictedQuality}/100`}
          />
          <ResultMetric label="Fallback model" value={result.fallbackModel.name} />
          <ResultMetric label="Avoid model" value={result.avoidModel.name} />
        </div>

        <div className="explanation-card">
          <h3>Why Glacier chose this route</h3>
          <p className="explanation-summary">{result.explanation.summary}</p>
          <ul>
            {result.explanation.reasons.map((reason) => (
              <li key={reason}>{reason}</li>
            ))}
          </ul>
          {result.explanation.costRisk ? <p>{result.explanation.costRisk}</p> : null}
          <p>
            Avoid: <strong>{result.avoidModel.name}</strong> because{" "}
            {result.explanation.avoidReason}
          </p>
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
            <span role="columnheader">Why it ranked here</span>
          </div>
          {result.candidates.map((candidate, index) => (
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
              <span data-label="Why it ranked here" role="cell">
                {getRankReason(candidate, index)}
              </span>
            </div>
          ))}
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

function getRankReason(candidate: RecommendationResult["candidates"][number], index: number) {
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
