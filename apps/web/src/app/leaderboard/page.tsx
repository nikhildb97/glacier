import { DemoShell } from "@/components/demo-shell";
import { LeaderboardTable } from "@/components/leaderboard-table";
import { getAllModels } from "@/lib/mock-data";

export default function LeaderboardPage() {
  return (
    <DemoShell activePath="/leaderboard">
      <section className="page-header">
        <p className="eyebrow">Leaderboard</p>
        <h1>Model leaderboard by real routing value</h1>
        <p>
          Glacier ranks models by the job they should actually do, not just by generic benchmark
          quality.
        </p>
      </section>
      <LeaderboardTable models={getAllModels()} />
    </DemoShell>
  );
}
