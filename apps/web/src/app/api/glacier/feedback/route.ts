/** Proxy to api-go's POST /v1/routing/feedback. See ../recommend/route.ts. */
import { NextResponse } from "next/server";

const API_BASE = process.env.API_BASE ?? "http://localhost:8080";

export async function POST(req: Request) {
  const body = await req.json();
  const upstream = await fetch(`${API_BASE}/v1/routing/feedback`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  const text = await upstream.text();
  return new NextResponse(text, {
    status: upstream.status,
    headers: { "content-type": upstream.headers.get("content-type") ?? "application/json" },
  });
}
