import type { VideoModel } from "@/lib/mock-data";

export function ModelCard({ model }: { model: VideoModel }) {
  return (
    <article className="model-card">
      <div className="model-card-header">
        <div>
          <p className="eyebrow">{model.provider}</p>
          <h2>{model.name}</h2>
        </div>
        <strong className="score-badge">{model.qualityScore}</strong>
      </div>
      <p>{model.description}</p>
      <dl className="model-stats">
        <div>
          <dt>Best for</dt>
          <dd>{model.bestFor}</dd>
        </div>
        <div>
          <dt>Weakness</dt>
          <dd>{model.weakness}</dd>
        </div>
        <div>
          <dt>Cost</dt>
          <dd>${(model.costPerGenerationCents / 100).toFixed(2)}</dd>
        </div>
        <div>
          <dt>Latency</dt>
          <dd>{model.estimatedLatencySeconds}s</dd>
        </div>
      </dl>
    </article>
  );
}
