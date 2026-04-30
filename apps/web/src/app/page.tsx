import Link from "next/link";
import { DemoShell } from "@/components/demo-shell";
import { SimulationModeBanner } from "@/components/simulation-mode-banner";
import { VCDemoNote } from "@/components/vc-demo-mode";

export default function LandingPage() {
  const flowSteps = [
    "User prompt",
    "Prompt classification",
    "Model scoring",
    "Best model recommendation",
    "Cost/latency/quality tradeoff",
    "Feedback improves routing",
  ];
  const metrics = [
    { label: "Routing success", value: "78%" },
    { label: "Average cost saved", value: "41%" },
    { label: "Average latency saved", value: "35%" },
    { label: "Models tracked", value: "6" },
    { label: "Generation cost in simulation mode", value: "$0" },
  ];
  const intelligenceLayer = [
    "Prompt classifier",
    "Model capability matrix",
    "Recommendation engine",
    "Cost-quality charts",
    "Model leaderboard",
    "Predicted model battle",
    "Feedback-based routing",
  ];

  return (
    <DemoShell activePath="/">
      <section className="hero-scene">
        <div className="hero-copy">
          <p className="eyebrow">Phase 2 VC Demo</p>
          <h1>Glacier AI is the decision engine for AI video models.</h1>
          <p className="hero-lede">
            Give Glacier a video prompt. It predicts the best model based on quality, cost,
            latency, reliability, and use case fit before spending money on generation.
          </p>
          <div className="hero-actions">
            <Link className="button primary" href="/ask-glacier">
              Ask Glacier
            </Link>
            <Link className="button secondary" href="/model-intelligence">
              View Model Intelligence
            </Link>
          </div>
        </div>

        <div className="decision-map" aria-label="Glacier routing decision map">
          <div className="flow-lane">
            {flowSteps.map((step, index) => (
              <div className="flow-step" key={step}>
                <span>{String(index + 1).padStart(2, "0")}</span>
                <strong>{step}</strong>
              </div>
            ))}
          </div>
        </div>
      </section>

      <section className="metric-band landing-metrics" aria-label="Glacier demo metrics">
        {metrics.map((metric) => (
          <div className="metric-tile" key={metric.label}>
            <span>{metric.label}</span>
            <strong>{metric.value}</strong>
          </div>
        ))}
      </section>

      <VCDemoNote>
        Glacier turns a fragmented video model market into one intelligent routing layer.
      </VCDemoNote>

      <SimulationModeBanner />

      <section className="landing-section">
        <div className="section-heading">
          <p className="eyebrow">Why this matters</p>
          <h2>Video model choice is becoming infrastructure work.</h2>
        </div>
        <div className="insight-grid">
          <article>
            <h3>Model choice is getting complex</h3>
            <p>
              Teams now choose across fast, premium, open, cinematic, animation, and product-focused
              models. The best answer changes with every prompt.
            </p>
          </article>
          <article>
            <h3>Different use cases need different models</h3>
            <p>
              A model that wins for cinematic b-roll may waste budget on social variants or fail on
              stylized animation. Glacier makes those tradeoffs visible.
            </p>
          </article>
          <article>
            <h3>Wrong choices create hidden cost</h3>
            <p>
              Picking the wrong model means more retries, slower iteration, and unnecessary spend.
              Glacier predicts the right route before a generation starts.
            </p>
          </article>
          <article>
            <h3>Simulation mode avoids paid experiments</h3>
            <p>
              Users can compare models, inspect tradeoffs, and run predicted battles without paying
              for generations during evaluation.
            </p>
          </article>
        </div>
      </section>

      <section className="landing-section intelligence-layer">
        <div className="section-heading">
          <p className="eyebrow">Phase 2: Glacier Intelligence Layer</p>
          <h2>From model access to model judgment.</h2>
        </div>
        <div className="intelligence-grid">
          {intelligenceLayer.map((item) => (
            <article key={item}>
              <span />
              <h3>{item}</h3>
            </article>
          ))}
        </div>
      </section>

      <section className="landing-close">
        <p className="eyebrow">VC close</p>
        <h2>Today Glacier recommends the best model.</h2>
        <p>
          Tomorrow Glacier becomes the routing API every video product uses before calling a model.
        </p>
        <Link className="button primary" href="/ask-glacier">
          Run the demo flow
        </Link>
      </section>
    </DemoShell>
  );
}
