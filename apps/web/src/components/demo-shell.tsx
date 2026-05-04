import Link from "next/link";
import { VCDemoModeToggle } from "./vc-demo-mode";

const navItems = [
  { href: "/", label: "Glacier AI" },
  { href: "/ask-glacier", label: "Ask Glacier" },
  { href: "/model-intelligence", label: "Intelligence" },
  { href: "/leaderboard", label: "Leaderboard" },
  { href: "/model-battle", label: "Model Battle" },
  { href: "/#waitlist", label: "Waitlist" },
];

const demoFlow = [
  { href: "/", label: "1. Landing" },
  { href: "/ask-glacier", label: "2. Recommendation" },
  { href: "/model-intelligence", label: "3. Intelligence" },
  { href: "/model-battle", label: "4. Model Battle" },
  { href: "/#waitlist", label: "5. Pilot CTA" },
];

export function DemoShell({
  activePath,
  children,
}: {
  activePath: string;
  children: React.ReactNode;
}) {
  return (
    <main>
      <header className="topbar">
        <Link className="brand" href="/">
          <span className="brand-mark">G</span>
          <span>Glacier AI</span>
        </Link>
        <nav aria-label="Primary navigation">
          {navItems.map((item) => (
            <Link
              aria-current={activePath === item.href ? "page" : undefined}
              className="nav-link"
              href={item.href}
              key={item.href}
            >
              {item.label}
            </Link>
          ))}
        </nav>
        <div className="topbar-actions">
          <Link className="topbar-cta" href="/ask-glacier">
            Ask Glacier
          </Link>
          <VCDemoModeToggle />
          <span className="demo-pill">Mock demo</span>
        </div>
      </header>
      <div className="page-shell">{children}</div>
      <footer className="site-footer">
        <p>Glacier AI - Decision intelligence for AI video infrastructure.</p>
        <nav aria-label="Recommended demo flow">
          {demoFlow.map((item) => (
            <Link href={item.href} key={item.label}>
              {item.label}
            </Link>
          ))}
        </nav>
      </footer>
    </main>
  );
}
