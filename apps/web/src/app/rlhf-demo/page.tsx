import { DemoShell } from "@/components/demo-shell";
import { RlhfDemoConsole } from "@/components/rlhf-demo-console";

export default function RlhfDemoPage() {
  return (
    <DemoShell activePath="/rlhf-demo">
      <section className="page-header">
        <p className="eyebrow">Live RLHF Loop</p>
        <h1>Reward model in real time</h1>
        <p>
          This page talks to the real Phase 1 backend (api-go, router-rust) and the local rlhf-server.
          Submit a prompt, vote on the recommendation, then re-ask with a similar prompt to watch the
          learned reward model shift its choice. Trained from synthetic preferences over the model
          catalog; updated online via <code>/v1/routing/feedback</code>.
        </p>
      </section>
      <RlhfDemoConsole />
    </DemoShell>
  );
}
