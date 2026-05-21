/**
 * Proxy to api-go's POST /v1/routing/recommend.
 *
 * Why proxy: Next.js routes are same-origin from the browser, so we avoid
 * adding a CORS dep to api-go for the investor demo. The /api/glacier/*
 * namespace is intentionally distinct from any future first-party Next API.
 */
import { NextResponse } from "next/server";

const API_BASE = process.env.API_BASE ?? "http://localhost:8080";

export async function POST(req: Request) {
  const body = await req.json();
  const upstream = await fetch(`${API_BASE}/v1/routing/recommend`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
    // 8s timeout via AbortController would be nice; for an MVP the upstream
    // already enforces ROUTER_TIMEOUT_MS so we let it propagate.
  });
  const text = await upstream.text();
  return new NextResponse(text, {
    status: upstream.status,
    headers: { "content-type": upstream.headers.get("content-type") ?? "application/json" },
  });
}
