import type { Metadata } from "next";
import "./styles.css";

export const metadata: Metadata = {
  title: "Glacier AI | Phase 2 Demo",
  description: "A VC demo for Glacier's AI video model recommendation engine.",
};

export default function RootLayout({
  children,
}: Readonly<{
  children: React.ReactNode;
}>) {
  return (
    <html lang="en">
      <body>{children}</body>
    </html>
  );
}
