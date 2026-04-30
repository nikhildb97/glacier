import { getRecommendation } from "@/lib/recommendations";

export function RecommendationPanel() {
  const recommendation = getRecommendation("product-launch");

  return (
    <section className="recommendation-panel">
      <p className="eyebrow">Decision preview</p>
      <h2>{recommendation.selectedModel.name}</h2>
      <p>{recommendation.reason}</p>
      <div className="confidence-row">
        <span>Confidence</span>
        <strong>{recommendation.confidence}%</strong>
      </div>
      <div className="confidence-meter" aria-hidden="true">
        <span style={{ width: `${recommendation.confidence}%` }} />
      </div>
      <div className="decision-columns">
        <div>
          <span>User pick</span>
          <strong>{recommendation.userPick.name}</strong>
        </div>
        <div>
          <span>Fallback</span>
          <strong>{recommendation.fallbackModel.name}</strong>
        </div>
      </div>
    </section>
  );
}
