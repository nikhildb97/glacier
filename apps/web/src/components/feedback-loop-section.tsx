const loopSteps = [
  {
    num: "01",
    title: "User Prompt",
    desc: "Creator describes their video goal, constraints, and intended platform.",
  },
  {
    num: "02",
    title: "Model Recommendation",
    desc: "Glacier scores every available model and routes to the optimal choice.",
  },
  {
    num: "03",
    title: "Video Generation",
    desc: "The selected model generates output via the inference orchestrator.",
  },
  {
    num: "04",
    title: "User Feedback",
    desc: "Quality ratings, preference signals, and regeneration patterns are captured.",
  },
  {
    num: "05",
    title: "Preference Model",
    desc: "Signals are aggregated per model, use case, and prompt archetype.",
  },
  {
    num: "06",
    title: "Improved Routing",
    desc: "Future routing decisions incorporate learned preferences automatically.",
  },
];

const feedbackQuestions = [
  {
    question: "Was this the right model for this prompt?",
    tags: ["Yes, perfect", "Close enough", "No, wrong fit"],
  },
  {
    question: "What mattered most to you?",
    tags: ["Quality", "Cost", "Speed", "Prompt accuracy", "Motion"],
  },
];

export function FeedbackLoopSection() {
  return (
    <section className="rlhf-section landing-section">
      <div className="section-heading">
        <p className="eyebrow">RLHF Routing Loop</p>
        <h2>Every generation makes Glacier smarter.</h2>
      </div>

      <p className="rlhf-intro">
        Glacier learns which models perform best for each use case, prompt type, and user
        constraint. Feedback improves routing decisions — not foundation models.
      </p>

      <div className="rlhf-loop-grid">
        {loopSteps.map((step) => (
          <div className="rlhf-step" key={step.num}>
            <span className="rlhf-step-num">{step.num}</span>
            <h4>{step.title}</h4>
            <p>{step.desc}</p>
          </div>
        ))}
      </div>

      <div className="rlhf-feedback-buttons">
        <p className="eyebrow" style={{ margin: 0 }}>Example feedback signals Glacier collects</p>
        {feedbackQuestions.map((q) => (
          <div key={q.question}>
            <p className="rlhf-feedback-question">{q.question}</p>
            <div className="rlhf-feedback-row">
              {q.tags.map((tag) => (
                <span className="rlhf-tag" key={tag}>{tag}</span>
              ))}
            </div>
          </div>
        ))}
      </div>
    </section>
  );
}
