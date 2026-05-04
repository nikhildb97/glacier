const nodes = [
  {
    icon: "◫",
    title: "Frontend",
    items: ["Prompt input", "Recommendation UI", "Analytics dashboard"],
  },
  {
    icon: "◈",
    title: "API Gateway",
    items: ["Auth & rate limits", "Request validation", "Usage tracking"],
  },
  {
    icon: "◉",
    title: "Routing Engine",
    items: ["Cost scoring", "Quality scoring", "Use-case matching"],
  },
  {
    icon: "▣",
    title: "Model Registry",
    items: ["12 supported models", "Pricing & capabilities", "Availability status"],
  },
];

const nodes2 = [
  {
    icon: "⬡",
    title: "Inference Orchestrator",
    items: ["Provider API adapters", "Job queue & retry logic", "Fallback model selection"],
  },
  {
    icon: "◐",
    title: "Feedback Layer",
    items: ["Quality ratings", "Preference signals", "RLHF dataset builder"],
  },
  {
    icon: "◭",
    title: "Analytics",
    items: ["Routing performance", "Cost optimization", "Model rankings"],
  },
];

export function ArchitectureSection() {
  return (
    <section className="architecture-section landing-section">
      <div className="section-heading">
        <p className="eyebrow">System Design</p>
        <h2>Infrastructure between users and video AI.</h2>
      </div>

      <p className="hero-lede" style={{ marginTop: "16px", marginBottom: "0" }}>
        Glacier sits at the routing layer — parsing intent, scoring models, dispatching inference,
        and learning from every outcome. Not a wrapper. Infrastructure.
      </p>

      <div className="arch-grid">
        {nodes.map((node) => (
          <div className="arch-node" key={node.title}>
            <span className="arch-node-icon">{node.icon}</span>
            <h3>{node.title}</h3>
            <ul>
              {node.items.map((item) => (
                <li key={item}>{item}</li>
              ))}
            </ul>
          </div>
        ))}
      </div>

      <div className="arch-grid-row2">
        {nodes2.map((node) => (
          <div className="arch-node" key={node.title}>
            <span className="arch-node-icon">{node.icon}</span>
            <h3>{node.title}</h3>
            <ul>
              {node.items.map((item) => (
                <li key={item}>{item}</li>
              ))}
            </ul>
          </div>
        ))}
      </div>
    </section>
  );
}
