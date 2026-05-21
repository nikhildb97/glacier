"use client";

/**
 * Investor-facing RLHF demo: submit a prompt → see live recommendation from
 * the real api-go + router-rust + rlhf-server stack → submit feedback → see
 * the recommendation list shift on a similar prompt within seconds.
 *
 * This is intentionally a single-file component. It talks to the Phase 1
 * backend via /api/glacier/* proxy routes — no mock data on this page.
 */
import { useCallback, useMemo, useState } from "react";
import {
  type CandidateScore,
  type RecommendResponse,
  recommend,
  submitFeedback,
} from "@/lib/api-client";

const USE_CASES = [
  "product_ad",
  "cinematic",
  "social_reel",
  "animation",
  "talking_head",
  "cheap_bulk",
];

const ASPECT_RATIOS = ["16:9", "9:16", "1:1", "21:9", "4:3"];

type DemoSnapshot = {
  label: string;
  takenAt: string;
  response: RecommendResponse;
};

function shortNum(n: number | undefined, digits = 3): string {
  if (n === undefined || Number.isNaN(n)) return "—";
  return n.toFixed(digits);
}

function candidateKey(c: CandidateScore): string {
  return c.model_slug ?? c.model_name ?? c.model_id ?? "unknown";
}

function CandidateList({
  candidates,
  chosen,
}: {
  candidates: CandidateScore[];
  chosen?: string;
}) {
  const sorted = [...candidates].sort(
    (a, b) => (b.predicted_reward ?? 0) - (a.predicted_reward ?? 0),
  );
  return (
    <table style={tableStyle}>
      <thead>
        <tr>
          <th style={thStyle}>Model</th>
          <th style={thStyle}>predicted_reward</th>
          <th style={thStyle}>uncertainty</th>
        </tr>
      </thead>
      <tbody>
        {sorted.map((c) => {
          const slug = candidateKey(c);
          const isChosen = slug === chosen;
          return (
            <tr key={slug} style={isChosen ? rowChosenStyle : undefined}>
              <td style={tdStyle}>
                {isChosen ? "★ " : "  "}
                {slug}
              </td>
              <td style={tdStyle}>{shortNum(c.predicted_reward)}</td>
              <td style={tdStyle}>{shortNum(c.uncertainty)}</td>
            </tr>
          );
        })}
      </tbody>
    </table>
  );
}

function SnapshotPanel({ snapshot }: { snapshot: DemoSnapshot }) {
  return (
    <div style={panelStyle}>
      <div style={panelHeaderStyle}>
        <span style={{ fontWeight: 600 }}>{snapshot.label}</span>
        <span style={{ color: "var(--text-muted)", fontSize: 12 }}>{snapshot.takenAt}</span>
      </div>
      <p style={{ margin: "4px 0 8px", color: "var(--text-secondary)", fontSize: 13 }}>
        chose <strong>{snapshot.response.chosen_model}</strong> · policy{" "}
        <code>{snapshot.response.policy_used}</code> · request_id{" "}
        <code style={{ fontSize: 11 }}>{snapshot.response.request_id.slice(0, 8)}</code>
      </p>
      <CandidateList
        candidates={snapshot.response.candidate_scores}
        chosen={snapshot.response.chosen_model}
      />
    </div>
  );
}

export function RlhfDemoConsole() {
  const [prompt, setPrompt] = useState(
    "Cinematic product shot of a luxury watch on a velvet stand, slow motion",
  );
  const [useCase, setUseCase] = useState("product_ad");
  const [duration, setDuration] = useState(6);
  const [aspect, setAspect] = useState("16:9");
  const [budgetSensitive, setBudgetSensitive] = useState(false);
  const [comment, setComment] = useState("");
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [before, setBefore] = useState<DemoSnapshot | null>(null);
  const [after, setAfter] = useState<DemoSnapshot | null>(null);
  const [lastFeedback, setLastFeedback] = useState<string | null>(null);

  const onRecommend = useCallback(
    async (snapshotInto: "before" | "after") => {
      setError(null);
      setLoading(true);
      try {
        const response = await recommend({
          prompt,
          use_case: useCase,
          duration_seconds: duration,
          aspect_ratio: aspect,
          input_type: "text",
          budget_limit_cents: budgetSensitive ? 200 : undefined,
          priority: "balanced",
        });
        const snap: DemoSnapshot = {
          label: snapshotInto === "before" ? "Before feedback" : "After feedback",
          takenAt: new Date().toLocaleTimeString(),
          response,
        };
        if (snapshotInto === "before") {
          setBefore(snap);
          setAfter(null);
          setLastFeedback(null);
        } else {
          setAfter(snap);
        }
      } catch (e) {
        setError((e as Error).message);
      } finally {
        setLoading(false);
      }
    },
    [prompt, useCase, duration, aspect, budgetSensitive],
  );

  const onFeedback = useCallback(
    async (positive: boolean) => {
      if (!before) {
        setError("Get a recommendation first.");
        return;
      }
      setError(null);
      setLoading(true);
      try {
        const fb = await submitFeedback({
          request_id: before.response.request_id,
          rlhf_score: positive ? 0.95 : 0.05,
          rlhf_label: positive ? "thumbs_up" : "thumbs_down",
          rlhf_comment:
            comment ||
            (positive
              ? "Great fit for this use case, exactly what I wanted."
              : "Wrong choice for this use case, output was poor."),
          provider_error: false,
        });
        setLastFeedback(
          `${positive ? "👍" : "👎"} on ${before.response.chosen_model} ` +
            `→ reward=${fb.computed_reward.total_reward.toFixed(3)}`,
        );
      } catch (e) {
        setError((e as Error).message);
      } finally {
        setLoading(false);
      }
    },
    [before, comment],
  );

  const recommendationDelta = useMemo(() => {
    if (!before || !after) return null;
    if (before.response.chosen_model !== after.response.chosen_model) {
      return `Glacier flipped its top pick: ${before.response.chosen_model} → ${after.response.chosen_model}`;
    }
    const beforeReward =
      before.response.candidate_scores.find(
        (c) => candidateKey(c) === before.response.chosen_model,
      )?.predicted_reward ?? 0;
    const afterReward =
      after.response.candidate_scores.find(
        (c) => candidateKey(c) === after.response.chosen_model,
      )?.predicted_reward ?? 0;
    const diff = afterReward - beforeReward;
    return `Same top pick (${after.response.chosen_model}). Confidence shifted by ${diff >= 0 ? "+" : ""}${diff.toFixed(3)}.`;
  }, [before, after]);

  return (
    <div style={consoleStyle}>
      <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 16, marginBottom: 16 }}>
        <label style={labelStyle}>
          Prompt
          <textarea
            value={prompt}
            onChange={(e) => setPrompt(e.target.value)}
            rows={4}
            style={inputStyle}
          />
        </label>
        <div style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          <label style={labelStyle}>
            Use case
            <select value={useCase} onChange={(e) => setUseCase(e.target.value)} style={inputStyle}>
              {USE_CASES.map((uc) => (
                <option key={uc} value={uc}>
                  {uc}
                </option>
              ))}
            </select>
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: 12 }}>
            <label style={labelStyle}>
              Duration (s)
              <input
                type="number"
                value={duration}
                onChange={(e) => setDuration(Math.max(1, Number(e.target.value)))}
                style={inputStyle}
                min={1}
                max={30}
              />
            </label>
            <label style={labelStyle}>
              Aspect ratio
              <select value={aspect} onChange={(e) => setAspect(e.target.value)} style={inputStyle}>
                {ASPECT_RATIOS.map((a) => (
                  <option key={a} value={a}>
                    {a}
                  </option>
                ))}
              </select>
            </label>
          </div>
          <label style={{ ...labelStyle, flexDirection: "row", alignItems: "center", gap: 8 }}>
            <input
              type="checkbox"
              checked={budgetSensitive}
              onChange={(e) => setBudgetSensitive(e.target.checked)}
            />
            Budget-sensitive
          </label>
        </div>
      </div>

      <div style={{ display: "flex", gap: 12, marginBottom: 16, flexWrap: "wrap" }}>
        <button
          onClick={() => onRecommend("before")}
          disabled={loading}
          style={primaryButtonStyle}
        >
          {before ? "Re-ask (reset)" : "Ask Glacier"}
        </button>
        <button
          onClick={() => onFeedback(true)}
          disabled={loading || !before}
          style={successButtonStyle}
        >
          👍 Good choice
        </button>
        <button
          onClick={() => onFeedback(false)}
          disabled={loading || !before}
          style={dangerButtonStyle}
        >
          👎 Wrong model
        </button>
        <button
          onClick={() => onRecommend("after")}
          disabled={loading || !before}
          style={primaryButtonStyle}
        >
          Ask again (see impact)
        </button>
      </div>

      <input
        type="text"
        value={comment}
        onChange={(e) => setComment(e.target.value)}
        placeholder="Optional feedback comment (parsed by the RLHF rules engine)…"
        style={{ ...inputStyle, marginBottom: 16 }}
      />

      {error && (
        <div style={{ ...panelStyle, borderColor: "var(--red)", color: "var(--red)" }}>
          <strong>Error:</strong> {error}
          <p style={{ marginTop: 8, color: "var(--text-secondary)", fontSize: 12 }}>
            Make sure api-go (:8080), router-rust (:8081), and rlhf-server (:8090) are running.
            See README.md and rlhf/README.md.
          </p>
        </div>
      )}

      {lastFeedback && (
        <div
          style={{
            ...panelStyle,
            background: "var(--accent-glow)",
            borderColor: "var(--border-accent)",
            marginBottom: 16,
          }}
        >
          <strong>Glacier learned:</strong> {lastFeedback}
          <p style={{ marginTop: 4, color: "var(--text-secondary)", fontSize: 12 }}>
            The reward model has been updated. Hit{" "}
            <em>Ask again (see impact)</em> with a similar prompt to see the recommendation shift.
          </p>
        </div>
      )}

      <div style={{ display: "grid", gridTemplateColumns: before && after ? "1fr 1fr" : "1fr", gap: 16 }}>
        {before && <SnapshotPanel snapshot={before} />}
        {after && <SnapshotPanel snapshot={after} />}
      </div>

      {recommendationDelta && (
        <div
          style={{
            ...panelStyle,
            marginTop: 16,
            background: "var(--accent-glow-strong)",
            borderColor: "var(--border-accent)",
          }}
        >
          <strong>Loop closed:</strong> {recommendationDelta}
        </div>
      )}
    </div>
  );
}

// ── Inline styles — keep this file self-contained, no global CSS additions ──

const consoleStyle: React.CSSProperties = {
  background: "var(--bg-card)",
  border: "1px solid var(--border)",
  borderRadius: 12,
  padding: 24,
  boxShadow: "var(--shadow-card)",
};

const labelStyle: React.CSSProperties = {
  display: "flex",
  flexDirection: "column",
  gap: 4,
  fontSize: 13,
  color: "var(--text-secondary)",
};

const inputStyle: React.CSSProperties = {
  background: "var(--bg-elevated)",
  color: "var(--text)",
  border: "1px solid var(--border)",
  borderRadius: 6,
  padding: "8px 10px",
  fontSize: 14,
  fontFamily: "var(--font-outfit)",
};

const baseButton: React.CSSProperties = {
  padding: "10px 16px",
  borderRadius: 6,
  border: "1px solid var(--border)",
  background: "var(--bg-elevated)",
  color: "var(--text)",
  cursor: "pointer",
  fontSize: 14,
  fontFamily: "var(--font-outfit)",
  fontWeight: 500,
};

const primaryButtonStyle: React.CSSProperties = {
  ...baseButton,
  background: "var(--accent)",
  borderColor: "var(--accent)",
  color: "#0a0a18",
};

const successButtonStyle: React.CSSProperties = {
  ...baseButton,
  borderColor: "var(--green)",
  color: "var(--green)",
};

const dangerButtonStyle: React.CSSProperties = {
  ...baseButton,
  borderColor: "var(--red)",
  color: "var(--red)",
};

const panelStyle: React.CSSProperties = {
  background: "var(--bg-elevated)",
  border: "1px solid var(--border)",
  borderRadius: 8,
  padding: 16,
};

const panelHeaderStyle: React.CSSProperties = {
  display: "flex",
  justifyContent: "space-between",
  alignItems: "baseline",
  marginBottom: 8,
};

const tableStyle: React.CSSProperties = {
  width: "100%",
  borderCollapse: "collapse",
  fontFamily: "var(--font-mono)",
  fontSize: 13,
};

const thStyle: React.CSSProperties = {
  textAlign: "left",
  padding: "6px 8px",
  color: "var(--text-muted)",
  fontWeight: 500,
  borderBottom: "1px solid var(--border)",
};

const tdStyle: React.CSSProperties = {
  padding: "6px 8px",
  borderBottom: "1px solid var(--border)",
};

const rowChosenStyle: React.CSSProperties = {
  background: "var(--accent-glow)",
  color: "var(--accent)",
  fontWeight: 600,
};
