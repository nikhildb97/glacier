import { DemoShell } from "@/components/demo-shell";
import { QualityCharts } from "@/components/quality-charts";
import { UseCaseMatrix } from "@/components/use-case-matrix";
import { getCostQualityData, getLatencyQualityData } from "@/lib/mock-data";

export default function IntelligencePage() {
  return (
    <DemoShell activePath="/intelligence">
      <section className="page-header">
        <p className="eyebrow">Model Intelligence</p>
        <h1>Capability matrix and tradeoff map</h1>
        <p>
          Glacier tracks where models are strong, where they fail, and which tradeoffs matter for
          the prompt in front of the user.
        </p>
      </section>
      <UseCaseMatrix />
      <QualityCharts costData={getCostQualityData()} latencyData={getLatencyQualityData()} />
    </DemoShell>
  );
}
