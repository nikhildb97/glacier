import { DemoShell } from "@/components/demo-shell";
import { ModelBattleSimulator } from "@/components/model-battle-simulator";
import { SimulationModeBanner } from "@/components/simulation-mode-banner";
import { VCDemoNote } from "@/components/vc-demo-mode";

export default function ModelBattlePage() {
  return (
    <DemoShell activePath="/model-battle">
      <section className="page-header">
        <p className="eyebrow">Predicted comparison</p>
        <h1>Compare two video models without generating video.</h1>
        <p>
          Glacier predicts which model should win for a prompt by scoring use-case fit, quality,
          cost, latency, reliability, and feedback signals before any generation spend.
        </p>
      </section>
      <VCDemoNote>
        Predicted battles let users compare model tradeoffs before spending money on generation.
      </VCDemoNote>
      <SimulationModeBanner />
      <ModelBattleSimulator />
    </DemoShell>
  );
}
