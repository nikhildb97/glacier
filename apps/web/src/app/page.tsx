import Link from "next/link";
import { DemoShell } from "@/components/demo-shell";
import { SimulationModeBanner } from "@/components/simulation-mode-banner";
import { VCDemoNote } from "@/components/vc-demo-mode";
import { ArchitectureSection } from "@/components/architecture-section";
import { FeedbackLoopSection } from "@/components/feedback-loop-section";
import { WaitlistSection } from "@/components/waitlist-section";

export default function LandingPage() {
  const flowSteps = [
    "User enters a video prompt",
    "Glacier classifies intent & use case",
    "All models scored in real time",
    "Best model recommended with reason",
    "Cost, latency & quality tradeoffs shown",
    "Feedback improves future routing",
  ];
  const metrics = [
    { label: "Requests routed", value: "12,482" },
    { label: "Average cost saved", value: "38%" },
    { label: "Average latency reduced", value: "24%" },
    { label: "Recommendation accuracy", value: "91%" },
    { label: "Generation cost", value: "$0" },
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
          <p className="eyebrow">Routing Intelligence Demo</p>
          <h1>The intelligent routing layer for AI video generation.</h1>
          <p className="hero-lede">
            Glacier compares leading video generation models and routes every request to the best
            one based on quality, cost, latency, use case, and user feedback — automatically.
          </p>
          <div className="hero-actions">
            <Link className="button primary" href="/ask-glacier">
              Try model recommendation
            </Link>
            <Link className="button secondary" href="/model-intelligence">
              View routing dashboard
            </Link>
          </div>
        </div>

        <div className="decision-map" aria-label="Glacier routing decision flow">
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

      <section className="metric-band landing-metrics" aria-label="Glacier routing metrics">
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
              models. The best answer changes with every prompt and budget constraint.
            </p>
          </article>
          <article>
            <h3>Different use cases need different models</h3>
            <p>
              A model that wins for cinematic b-roll may waste budget on social content or fail on
              stylized animation. Glacier makes those tradeoffs visible before spend happens.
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
              Compare models, inspect tradeoffs, and run predicted battles without paying for
              generations during evaluation — zero generation cost in demo mode.
            </p>
          </article>
        </div>
      </section>

      <section className="landing-section intelligence-layer">
        <div className="section-heading">
          <p className="eyebrow">Intelligence Layer</p>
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

      <ArchitectureSection />

      <FeedbackLoopSection />

      <WaitlistSection />

      <section className="landing-close">
        <p className="eyebrow">VC close</p>
        <h2>Today Glacier recommends the best model.</h2>
        <p>
          Tomorrow Glacier becomes the routing API every video product uses before calling a model.
        </p>
        <Link className="button primary" href="/ask-glacier">
          Run the demo flow →
        </Link>
      </section>
    </DemoShell>
  );
}
