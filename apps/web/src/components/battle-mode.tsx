"use client";

import { useMemo, useState } from "react";
import { getAllModels, useCaseLabels, type UseCaseKey } from "@/lib/mock-data";
import { getBattlePrediction } from "@/lib/recommendations";

const useCases = Object.keys(useCaseLabels) as UseCaseKey[];

export function BattleMode() {
  const models = getAllModels();
  const [leftId, setLeftId] = useState(models[0].id);
  const [rightId, setRightId] = useState(models[1].id);
  const [useCase, setUseCase] = useState<UseCaseKey>("productAds");
  const prediction = useMemo(
    () => getBattlePrediction(leftId, rightId, useCase),
    [leftId, rightId, useCase],
  );

  return (
    <section className="battle-mode">
      <div className="battle-controls">
        <label>
          <span>Use case</span>
          <select value={useCase} onChange={(event) => setUseCase(event.target.value as UseCaseKey)}>
            {useCases.map((item) => (
              <option value={item} key={item}>
                {useCaseLabels[item]}
              </option>
            ))}
          </select>
        </label>
        <label>
          <span>Model A</span>
          <select value={leftId} onChange={(event) => setLeftId(event.target.value)}>
            {models.map((model) => (
              <option value={model.id} key={model.id}>
                {model.name}
              </option>
            ))}
          </select>
        </label>
        <label>
          <span>Model B</span>
          <select value={rightId} onChange={(event) => setRightId(event.target.value)}>
            {models.map((model) => (
              <option value={model.id} key={model.id}>
                {model.name}
              </option>
            ))}
          </select>
        </label>
      </div>

      <div className="battle-arena">
        <BattleModel name={prediction.left.name} score={prediction.leftScore} winner={prediction.winner.id === prediction.left.id} />
        <div className="versus">
          <span>Predicted winner</span>
          <strong>{prediction.winner.name}</strong>
          <small>{prediction.confidence}% confidence</small>
        </div>
        <BattleModel name={prediction.right.name} score={prediction.rightScore} winner={prediction.winner.id === prediction.right.id} />
      </div>
    </section>
  );
}

function BattleModel({
  name,
  score,
  winner,
}: {
  name: string;
  score: number;
  winner: boolean;
}) {
  return (
    <article className={winner ? "battle-model winner" : "battle-model"}>
      <span>{winner ? "Winner" : "Candidate"}</span>
      <h2>{name}</h2>
      <div className="score-ring">
        <strong>{score}</strong>
      </div>
    </article>
  );
}
