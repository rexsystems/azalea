import { createContext, useContext, useEffect, useState, type ReactNode } from "react";
import type { Host } from "@azalea/shared";
import { probeHosts, type HostProbe } from "../lib/api";
import { hostColor } from "../lib/hostColors";
import { HostOsIcon } from "./HostOsIcon";

const PROBE_EVERY_MS = 120_000;
const STATUS_KEY = "azalea-host-status";
export const HOST_STATUS_EVENT = "azalea-host-status";

/** On by default. Each check is one TCP connect to the SSH port. */
export function getStoredHostStatus(): boolean {
  try {
    return localStorage.getItem(STATUS_KEY) !== "0";
  } catch {
    return true;
  }
}

export function setStoredHostStatus(enabled: boolean) {
  try {
    localStorage.setItem(STATUS_KEY, enabled ? "1" : "0");
  } catch {
    // Not persisted, still applied for this session.
  }
  window.dispatchEvent(new Event(HOST_STATUS_EVENT));
}

const HostStatusContext = createContext<Record<string, HostProbe>>({});

/**
 * Checks which hosts answer on their SSH port while `active` (a host list is
 * on screen) and the window is visible.
 */
export function HostStatusProvider({
  hosts,
  active,
  children,
}: {
  hosts: Host[];
  active: boolean;
  children: ReactNode;
}) {
  const [probes, setProbes] = useState<Record<string, HostProbe>>({});
  const [enabled, setEnabled] = useState(getStoredHostStatus);
  const ids = hosts.map((h) => h.id).join(",");

  useEffect(() => {
    const sync = () => setEnabled(getStoredHostStatus());
    window.addEventListener(HOST_STATUS_EVENT, sync);
    return () => window.removeEventListener(HOST_STATUS_EVENT, sync);
  }, []);

  useEffect(() => {
    if (!enabled) setProbes({});
    if (!enabled || !active || !ids) return;
    let cancelled = false;
    const run = () => {
      if (document.visibilityState !== "visible") return;
      void probeHosts(ids.split(","))
        .then((results) => {
          if (cancelled) return;
          setProbes(Object.fromEntries(results.map((r) => [r.host_id, r])));
        })
        .catch(() => undefined);
    };
    run();
    const timer = window.setInterval(run, PROBE_EVERY_MS);
    document.addEventListener("visibilitychange", run);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
      document.removeEventListener("visibilitychange", run);
    };
  }, [enabled, active, ids]);

  return <HostStatusContext.Provider value={probes}>{children}</HostStatusContext.Provider>;
}

export function useHostProbe(hostId: string): HostProbe | undefined {
  return useContext(HostStatusContext)[hostId];
}

function describe(probe: HostProbe): string {
  const via = probe.via_jump ? " (jump host)" : "";
  return probe.online
    ? `Reachable${via}${probe.latency_ms !== null ? ` · ${probe.latency_ms} ms` : ""}`
    : `Not reachable${via}`;
}

/** OS icon with the reachability dot in its corner. */
export function HostAvatar({ host, size, rounded }: { host: Host; size: number; rounded: number }) {
  const probe = useHostProbe(host.id);
  const dot = Math.max(8, Math.round(size / 4));
  return (
    <span className="relative inline-flex shrink-0">
      <HostOsIcon osId={host.os_id} seed={host.id || host.name} size={size} rounded={rounded} />
      {probe && (
        <span
          role="img"
          aria-label={describe(probe)}
          title={describe(probe)}
          className="absolute -bottom-0.5 -right-0.5 rounded-full"
          style={{
            width: dot,
            height: dot,
            background: probe.online ? "var(--host-green)" : "var(--text-muted)",
            boxShadow: "0 0 0 2px var(--bg-panel)",
          }}
        />
      )}
    </span>
  );
}

/** Thin edge in the host's label color, for list rows. Renders nothing without a color. */
export function HostColorEdge({ host }: { host: Host }) {
  const color = hostColor(host);
  if (!color) return null;
  return (
    <span
      aria-hidden
      className="pointer-events-none absolute inset-y-2 left-0 w-[3px] rounded-r-sm"
      style={{ background: color }}
    />
  );
}

export function hostTagsText(host: Host): string {
  const tags = host.options?.tags ?? [];
  return tags.length ? tags.join(", ") : "";
}
