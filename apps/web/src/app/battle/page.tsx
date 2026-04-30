import { BattleMode } from "@/components/battle-mode";
import { DemoShell } from "@/components/demo-shell";

export default function BattlePage() {
  return (
    <DemoShell activePath="/model-battle">
      <section className="page-header">
        <p className="eyebrow">Model Battle</p>
        <h1>No-cost prediction mode</h1>
        <p>
          Compare two candidate models before generation. Glacier predicts the winner from the
          prompt, use case fit, cost, latency, reliability, and historical feedback signals.
        </p>
      </section>
      <BattleMode />
    </DemoShell>
  );
}
