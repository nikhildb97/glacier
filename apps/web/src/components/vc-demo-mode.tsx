"use client";

import { useEffect, useState } from "react";

const storageKey = "glacier-vc-demo-mode";
const eventName = "glacier-vc-demo-mode-change";

function readMode() {
  if (typeof window === "undefined") {
    return false;
  }

  return window.localStorage.getItem(storageKey) === "enabled";
}

function writeMode(enabled: boolean) {
  window.localStorage.setItem(storageKey, enabled ? "enabled" : "disabled");
  window.dispatchEvent(new CustomEvent(eventName, { detail: enabled }));
}

export function VCDemoModeToggle() {
  const [enabled, setEnabled] = useState(false);

  useEffect(() => {
    setEnabled(readMode());
  }, []);

  const toggleMode = () => {
    const next = !enabled;
    setEnabled(next);
    writeMode(next);
  };

  return (
    <button
      aria-pressed={enabled}
      className="vc-mode-toggle"
      onClick={toggleMode}
      type="button"
    >
      VC Demo Mode
      <span>{enabled ? "On" : "Off"}</span>
    </button>
  );
}

export function VCDemoNote({ children }: { children: React.ReactNode }) {
  const [enabled, setEnabled] = useState(false);

  useEffect(() => {
    setEnabled(readMode());

    const syncMode = (event: Event) => {
      setEnabled(Boolean((event as CustomEvent<boolean>).detail));
    };
    const syncStorage = () => setEnabled(readMode());

    window.addEventListener(eventName, syncMode);
    window.addEventListener("storage", syncStorage);

    return () => {
      window.removeEventListener(eventName, syncMode);
      window.removeEventListener("storage", syncStorage);
    };
  }, []);

  if (!enabled) {
    return null;
  }

  return (
    <aside className="vc-demo-note">
      <p className="eyebrow">VC Demo Mode</p>
      <p>{children}</p>
    </aside>
  );
}
