"use client";

import { useMemo, useState } from "react";
import { demoScenarios, getRecommendation } from "@/lib/recommendations";

export function AskGlacierConsole() {
  const [scenarioId, setScenarioId] = useState(demoScenarios[0].id);
  const recommendation = useMemo(() => getRecommendation(scenarioId), [scenarioId]);

  return (
    <section className="ask-console">
      <div className="scenario-list" aria-label="Demo scenarios">
        {demoScenarios.map((scenario) => (
          <button
            className={scenario.id === scenarioId ? "scenario-button active" : "scenario-button"}
            key={scenario.id}
            onClick={() => setScenarioId(scenario.id)}
            type="button"
          >
            <span>{scenario.label}</span>
            <small>{scenario.priority}</small>
          </button>
        ))}
      </div>

      <div className="prompt-panel">
        <p className="eyebrow">Prompt</p>
        <h2>{recommendation.scenario.prompt}</h2>
        <div className="classifier-grid">
          <div>
            <span>Use case</span>
            <strong>{recommendation.scenario.useCase}</strong>
          </div>
          <div>
            <span>Policy</span>
            <strong>{recommendation.scenario.priority}</strong>
          </div>
          <div>
            <span>Confidence</span>
            <strong>{recommendation.confidence}%</strong>
          </div>
        </div>
      </div>

      <div className="result-panel">
        <p className="eyebrow">Glacier recommends</p>
        <h2>{recommendation.selectedModel.name}</h2>
        <p>{recommendation.reason}</p>
        <div className="savings-strip">
          <div>
            <span>Cost saved vs user pick</span>
            <strong>${(recommendation.costSavedCents / 100).toFixed(2)}</strong>
          </div>
          <div>
            <span>Latency saved</span>
            <strong>{recommendation.latencySavedSeconds}s</strong>
          </div>
          <div>
            <span>Fallback</span>
            <strong>{recommendation.fallbackModel.name}</strong>
          </div>
        </div>
        <div className="candidate-list">
          {recommendation.rankedCandidates.map((candidate) => (
            <div className="candidate-row" key={candidate.model.id}>
              <span>{candidate.model.name}</span>
              <meter max={100} value={candidate.score} />
              <strong>{candidate.score}</strong>
            </div>
          ))}
        </div>
      </div>
    </section>
  );
}
