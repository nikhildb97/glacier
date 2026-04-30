import { AskGlacierConsole } from "@/components/ask-glacier-console";
import { DemoShell } from "@/components/demo-shell";

export default function AskPage() {
  return (
    <DemoShell activePath="/ask-glacier">
      <section className="page-header">
        <p className="eyebrow">Ask Glacier</p>
        <h1>Recommendation engine</h1>
        <p>
          Simulate how Glacier classifies a prompt, scores the model pool, and explains a routing
          decision before any generation cost is spent.
        </p>
      </section>
      <AskGlacierConsole />
    </DemoShell>
  );
}
