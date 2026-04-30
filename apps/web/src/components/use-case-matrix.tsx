import { getAllModels, useCaseLabels, type UseCaseKey } from "@/lib/mock-data";

const useCases = Object.keys(useCaseLabels) as UseCaseKey[];

export function UseCaseMatrix() {
  const models = getAllModels();

  return (
    <section className="matrix-section">
      <div className="section-heading">
        <p className="eyebrow">Capability matrix</p>
        <h2>Prompt fit by use case</h2>
      </div>
      <div className="matrix-table" role="table" aria-label="Model capability matrix">
        <div className="matrix-row header" role="row">
          <span role="columnheader">Model</span>
          {useCases.map((useCase) => (
            <span role="columnheader" key={useCase}>
              {useCaseLabels[useCase]}
            </span>
          ))}
        </div>
        {models.map((model) => (
          <div className="matrix-row" role="row" key={model.id}>
            <strong role="cell">{model.name}</strong>
            {useCases.map((useCase) => (
              <span role="cell" key={useCase}>
                <i style={{ width: `${model.useCaseStrengths[useCase]}%` }} />
                {model.useCaseStrengths[useCase]}
              </span>
            ))}
          </div>
        ))}
      </div>
    </section>
  );
}
