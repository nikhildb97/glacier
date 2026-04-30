export function SimulationModeBanner() {
  return (
    <section className="simulation-mode-banner" aria-label="Simulation mode">
      <div>
        <p className="eyebrow">Simulation Mode</p>
        <h2>
          Glacier predicts the best model without generating video, so teams can compare cost,
          latency, and quality before spending money.
        </h2>
      </div>
      <div className="simulation-mode-aside">
        <span>Zero generation cost</span>
        <p>No provider APIs are called in this demo.</p>
      </div>
    </section>
  );
}
