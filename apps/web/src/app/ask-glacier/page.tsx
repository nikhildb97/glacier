import { AskGlacierSimulator } from "@/components/ask-glacier-simulator";
import { DemoShell } from "@/components/demo-shell";
import { SimulationModeBanner } from "@/components/simulation-mode-banner";
import { VCDemoNote } from "@/components/vc-demo-mode";

export default function AskGlacierPage() {
  return (
    <DemoShell activePath="/ask-glacier">
      <section className="page-header">
        <p className="eyebrow">Ask Glacier</p>
        <h1>Simulated model recommendation</h1>
        <p>
          Enter a prompt and Glacier predicts the best video model before spending money on
          generation.
        </p>
      </section>
      <VCDemoNote>
        This endpoint can recommend a model without generating video, which means routing decisions
        can be simulated at zero cost.
      </VCDemoNote>
      <SimulationModeBanner />
      <AskGlacierSimulator />
    </DemoShell>
  );
}
