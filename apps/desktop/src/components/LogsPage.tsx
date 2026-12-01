import { useCallback, useEffect, useMemo, useState } from "react";
import type { Host } from "@azalea/shared";
import {
  clearActivity,
  listActivity,
  type ActivityEntry,
  type ActivityKind,
} from "../lib/api";
import { copyText } from "../lib/clipboard";
import { formatRelativeTime } from "../lib/utils";
import { getStoredLogTyped, LOG_TYPED_EVENT, setStoredLogTyped } from "../lib/terminalInput";
import { Copy, FileText, Play, Search, Server, SquareTerminal, Trash2 } from "./icons";
import { useContextMenu } from "./ui/ContextMenu";
import { ConfirmDialog } from "./ui/ConfirmDialog";
import { Select } from "./ui/Select";

const PAGE_SIZE = 200;

type Filter = "all" | "connections" | "commands" | "files";

const FILTERS: { id: Filter; label: string; kinds: ActivityKind[] }[] = [
  { id: "all", label: "All", kinds: [] },
  { id: "connections", label: "Connections", kinds: ["connect", "connect_failed", "disconnect"] },
  { id: "commands", label: "Commands", kinds: ["command"] },
  { id: "files", label: "Files", kinds: ["file"] },
];

const SOURCE_LABELS: Record<string, string> = {
  typed: "Typed",
  snippet: "Snippet",
  batch: "Batch",
  ai: "AI",
  voice: "Voice",
  mcp: "MCP",
  broadcast: "Broadcast",
  palette: "Palette",
  startup: "Startup",
};

function formatDuration(seconds: number): string {
  if (seconds < 60) return `${seconds} s`;
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${minutes} min`;
  const hours = Math.floor(minutes / 60);
  const rest = minutes % 60;
  return rest ? `${hours} h ${rest} min` : `${hours} h`;
}

function dayLabel(at: number): string {
  const date = new Date(at * 1000);
  const today = new Date();
  const yesterday = new Date();
  yesterday.setDate(today.getDate() - 1);
  if (date.toDateString() === today.toDateString()) return "Today";
  if (date.toDateString() === yesterday.toDateString()) return "Yesterday";
  return date.toLocaleDateString(undefined, {
    weekday: "long",
    day: "numeric",
    month: "long",
    year: date.getFullYear() === today.getFullYear() ? undefined : "numeric",
  });
}

function timeLabel(at: number): string {
  return new Date(at * 1000).toLocaleTimeString(undefined, { hour: "2-digit", minute: "2-digit" });
}

function summary(entry: ActivityEntry): string {
  switch (entry.kind) {
    case "connect":
      return entry.detail;
    case "connect_failed":
      return `Could not connect: ${entry.detail}`;
    case "disconnect":
      return entry.duration_secs !== null
        ? `${entry.detail} after ${formatDuration(entry.duration_secs)}`
        : entry.detail;
    default:
      return entry.detail;
  }
}

function KindIcon({ entry }: { entry: ActivityEntry }) {
  const color =
    entry.kind === "connect_failed" || entry.status?.startsWith("failed") || entry.status === "error"
      ? "var(--danger)"
      : "var(--text-muted)";
  const Icon =
    entry.kind === "command" ? SquareTerminal : entry.kind === "file" ? FileText : Server;
  return <Icon size={15} style={{ color }} aria-hidden />;
}

interface LogsPageProps {
  hosts: Host[];
  onConnect: (host: Host) => void;
}

export function LogsPage({ hosts, onConnect }: LogsPageProps) {
  const [entries, setEntries] = useState<ActivityEntry[]>([]);
  const [recent, setRecent] = useState<ActivityEntry[]>([]);
  const [filter, setFilter] = useState<Filter>("all");
  const [hostId, setHostId] = useState("");
  const [query, setQuery] = useState("");
  const [loading, setLoading] = useState(true);
  const [hasMore, setHasMore] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);
  const [logTyped, setLogTyped] = useState(getStoredLogTyped);
  const { openMenu, menuElement } = useContextMenu();

  const kinds = FILTERS.find((f) => f.id === filter)?.kinds ?? [];
  const kindsKey = kinds.join(",");

  const load = useCallback(
    async (beforeId?: number) => {
      setLoading(true);
      setError(null);
      try {
        const page = await listActivity({
          kinds: kindsKey ? (kindsKey.split(",") as ActivityKind[]) : [],
          host_id: hostId || null,
          search: query.trim() || null,
          before_id: beforeId ?? null,
          limit: PAGE_SIZE,
        });
        setEntries((prev) => (beforeId ? [...prev, ...page] : page));
        setHasMore(page.length === PAGE_SIZE);
      } catch (err) {
        setError(String(err));
      } finally {
        setLoading(false);
      }
    },
    [kindsKey, hostId, query],
  );

  const loadRecent = useCallback(() => {
    void listActivity({ kinds: ["connect", "connect_failed", "disconnect"], limit: 300 })
      .then(setRecent)
      .catch(() => undefined);
  }, []);

  useEffect(() => {
    const timer = window.setTimeout(() => void load(), query ? 200 : 0);
    return () => window.clearTimeout(timer);
  }, [load, query]);

  useEffect(() => {
    loadRecent();
    const sync = () => setLogTyped(getStoredLogTyped());
    window.addEventListener(LOG_TYPED_EVENT, sync);
    return () => window.removeEventListener(LOG_TYPED_EVENT, sync);
  }, [loadRecent]);

  /** The newest connection event per host. */
  const lastConnections = useMemo(() => {
    const seen = new Set<string>();
    const rows: ActivityEntry[] = [];
    for (const entry of recent) {
      if (!entry.host_id || seen.has(entry.host_id)) continue;
      seen.add(entry.host_id);
      rows.push(entry);
    }
    return rows.slice(0, 6);
  }, [recent]);

  const days = useMemo(() => {
    const groups: { label: string; items: ActivityEntry[] }[] = [];
    for (const entry of entries) {
      const label = dayLabel(entry.at);
      const last = groups[groups.length - 1];
      if (last?.label === label) last.items.push(entry);
      else groups.push({ label, items: [entry] });
    }
    return groups;
  }, [entries]);

  const hostById = useMemo(() => new Map(hosts.map((h) => [h.id, h])), [hosts]);

  const entryMenu = (entry: ActivityEntry) => {
    const host = entry.host_id ? hostById.get(entry.host_id) : undefined;
    return [
      {
        items: [
          {
            id: "copy",
            label: entry.kind === "command" ? "Copy command" : "Copy text",
            icon: <Copy size={16} />,
            onClick: () => void copyText(entry.detail).catch(() => undefined),
          },
          ...(host
            ? [
                {
                  id: "connect",
                  label: `Connect to ${host.name}`,
                  icon: <Play size={16} />,
                  onClick: () => onConnect(host),
                },
                {
                  id: "filter-host",
                  label: "Only this host",
                  icon: <Server size={16} />,
                  onClick: () => setHostId(host.id),
                },
              ]
            : []),
        ],
      },
    ];
  };

  const lastConnectionText = (entry: ActivityEntry) => {
    if (entry.kind === "connect_failed") return `Failed ${formatRelativeTime(entry.at)}`;
    if (entry.kind === "connect") return `Connected ${formatRelativeTime(entry.at)}`;
    const length = entry.duration_secs !== null ? ` for ${formatDuration(entry.duration_secs)}` : "";
    return `Connected${length}, ended ${formatRelativeTime(entry.at)}`;
  };

  return (
    <div className="flex h-full min-h-0 flex-col overflow-hidden" style={{ background: "var(--bg-base)" }}>
      {menuElement}
      <ConfirmDialog
        open={confirmClear}
        title="Clear all logs?"
        message="Removes every connection, command and file entry on this device. This cannot be undone."
        confirmLabel="Clear logs"
        danger
        onConfirm={() => {
          void clearActivity().then(() => {
            setEntries([]);
            setRecent([]);
          });
        }}
        onCancel={() => setConfirmClear(false)}
      />
      <div className="settings-shell flex min-h-0 flex-1 flex-col overflow-y-auto !pb-6">
        <div className="mx-auto w-full max-w-4xl">
          <div className="mb-6 flex flex-wrap items-end justify-between gap-3">
            <div className="min-w-0">
              <h2
                className="text-2xl font-semibold tracking-tight sm:text-3xl"
                style={{ color: "var(--text)", fontFamily: "var(--font-display, inherit)" }}
              >
                Logs
              </h2>
              <p className="mt-1.5 text-sm" style={{ color: "var(--text-muted)" }}>
                Connections, commands and file changes on this device. Kept for 90 days, never synced.
              </p>
            </div>
            <button
              type="button"
              onClick={() => setConfirmClear(true)}
              disabled={entries.length === 0 && recent.length === 0}
              className="hover-subtle transition-ui inline-flex items-center gap-2 rounded-xl border px-3.5 py-2.5 text-sm font-medium disabled:opacity-40"
              style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
            >
              <Trash2 size={15} />
              Clear logs
            </button>
          </div>

          {lastConnections.length > 0 && (
            <section aria-label="Last connections" className="mb-8">
              <h3 className="mb-2 px-1 text-sm font-medium" style={{ color: "var(--text-secondary)" }}>
                Last connections
              </h3>
              <ul
                className="grid overflow-hidden rounded-xl border sm:grid-cols-2"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-panel)" }}
              >
                {lastConnections.map((entry) => {
                  const host = entry.host_id ? hostById.get(entry.host_id) : undefined;
                  return (
                    <li
                      key={entry.id}
                      className="border-b sm:[&:nth-last-child(-n+2)]:border-b-0 sm:odd:border-r"
                      style={{ borderColor: "var(--border-subtle)" }}
                    >
                      <button
                        type="button"
                        disabled={!host}
                        onClick={() => host && onConnect(host)}
                        onContextMenu={(e) => openMenu(e, entryMenu(entry))}
                        title={host ? `Connect to ${host.name}` : "This host was deleted"}
                        className="hover-subtle transition-ui flex w-full min-w-0 items-center gap-3 px-4 py-3 text-left disabled:cursor-default"
                      >
                        <KindIcon entry={entry} />
                        <span className="min-w-0 flex-1">
                          <span className="block truncate text-sm font-medium" style={{ color: "var(--text)" }}>
                            {host?.name ?? entry.host_name ?? "Deleted host"}
                          </span>
                          <span
                            className="block truncate text-xs"
                            style={{
                              color: entry.kind === "connect_failed" ? "var(--danger)" : "var(--text-muted)",
                            }}
                          >
                            {lastConnectionText(entry)}
                          </span>
                        </span>
                      </button>
                    </li>
                  );
                })}
              </ul>
            </section>
          )}

          <div className="mb-4 flex flex-col gap-2.5 md:flex-row md:items-center">
            <div className="relative min-w-0 flex-1">
              <Search
                size={16}
                className="pointer-events-none absolute left-3.5 top-1/2 -translate-y-1/2"
                style={{ color: "var(--text-muted)" }}
              />
              <input
                type="search"
                value={query}
                onChange={(e) => setQuery(e.target.value)}
                onKeyDown={(e) => e.key === "Escape" && setQuery("")}
                placeholder="Search commands, files, errors"
                aria-label="Search logs"
                className="transition-ui w-full rounded-xl border py-2.5 pl-10 pr-3.5 text-sm outline-none focus:border-[var(--accent)]"
                style={{ background: "var(--bg-input)", borderColor: "var(--border-subtle)", color: "var(--text)" }}
              />
            </div>
            <div
              className="flex shrink-0 gap-1 overflow-x-auto rounded-xl border p-1"
              role="radiogroup"
              aria-label="Kind"
              style={{ borderColor: "var(--border-subtle)", background: "var(--bg-panel)" }}
            >
              {FILTERS.map((f) => {
                const selected = filter === f.id;
                return (
                  <button
                    key={f.id}
                    type="button"
                    role="radio"
                    aria-checked={selected}
                    onClick={() => setFilter(f.id)}
                    className={`transition-ui shrink-0 rounded-lg px-3 py-1.5 text-sm font-medium ${selected ? "" : "hover-subtle"}`}
                    style={{
                      background: selected ? "var(--nav-active)" : "transparent",
                      color: selected ? "var(--text)" : "var(--text-muted)",
                    }}
                  >
                    {f.label}
                  </button>
                );
              })}
            </div>
            <div className="w-full md:w-52">
              <Select
                value={hostId}
                onChange={setHostId}
                options={[
                  { value: "", label: "All hosts", icon: <Server size={15} /> },
                  ...hosts.map((h) => ({ value: h.id, label: h.name, icon: <Server size={15} /> })),
                ]}
              />
            </div>
          </div>

          {!logTyped && (
            <p className="mb-4 flex flex-wrap items-center gap-2 px-1 text-xs" style={{ color: "var(--text-muted)" }}>
              Typed commands are not being recorded.
              <button
                type="button"
                onClick={() => setStoredLogTyped(true)}
                className="font-medium underline-offset-2 hover:underline"
                style={{ color: "var(--text-secondary)" }}
              >
                Turn it on
              </button>
            </p>
          )}

          {error && (
            <p role="alert" className="mb-4 px-1 text-sm" style={{ color: "var(--danger)" }}>
              {error}
            </p>
          )}

          {!loading && entries.length === 0 ? (
            <p
              className="rounded-xl border border-dashed px-4 py-10 text-center text-sm"
              style={{ borderColor: "var(--border-subtle)", color: "var(--text-muted)" }}
            >
              {query || hostId || filter !== "all"
                ? "Nothing matches these filters."
                : "Nothing logged yet. Connect to a host and it shows up here."}
            </p>
          ) : (
            days.map((day) => (
              <section key={day.label} aria-label={day.label} className="mb-6">
                <h3 className="mb-2 px-1 text-sm font-medium" style={{ color: "var(--text-secondary)" }}>
                  {day.label}
                </h3>
                <ol
                  className="overflow-hidden rounded-xl border"
                  style={{ borderColor: "var(--border-subtle)", background: "var(--bg-panel)" }}
                >
                  {day.items.map((entry, index) => (
                    <li
                      key={entry.id}
                      onContextMenu={(e) => openMenu(e, entryMenu(entry))}
                      className="grid grid-cols-[3.25rem_1.25rem_minmax(0,1fr)] items-start gap-x-3 px-4 py-2.5 sm:grid-cols-[3.25rem_1.25rem_10rem_minmax(0,1fr)]"
                      style={index > 0 ? { borderTop: "1px solid var(--border-subtle)" } : undefined}
                    >
                      <time
                        dateTime={new Date(entry.at * 1000).toISOString()}
                        title={new Date(entry.at * 1000).toLocaleString()}
                        className="pt-px text-xs tabular-nums"
                        style={{ color: "var(--text-muted)" }}
                      >
                        {timeLabel(entry.at)}
                      </time>
                      <span className="pt-0.5">
                        <KindIcon entry={entry} />
                      </span>
                      <span
                        className="hidden truncate text-sm sm:block"
                        style={{ color: "var(--text-secondary)" }}
                        title={entry.host_name ?? undefined}
                      >
                        {entry.host_name ?? "Unknown host"}
                      </span>
                      <span className="min-w-0">
                        <span className="block truncate text-xs sm:hidden" style={{ color: "var(--text-secondary)" }}>
                          {entry.host_name ?? "Unknown host"}
                        </span>
                        <span
                          className={`block break-words text-sm ${entry.kind === "command" ? "font-mono" : ""}`}
                          style={{
                            color: entry.kind === "connect_failed" ? "var(--danger)" : "var(--text)",
                          }}
                        >
                          {summary(entry)}
                        </span>
                        {(entry.source || (entry.status && entry.status !== "ok")) && (
                          <span className="mt-0.5 block text-xs" style={{ color: "var(--text-muted)" }}>
                            {[entry.source ? (SOURCE_LABELS[entry.source] ?? entry.source) : null,
                              entry.status && entry.status !== "ok" ? entry.status : null]
                              .filter(Boolean)
                              .join(" · ")}
                          </span>
                        )}
                      </span>
                    </li>
                  ))}
                </ol>
              </section>
            ))
          )}

          {hasMore && (
            <div className="flex justify-center">
              <button
                type="button"
                disabled={loading}
                onClick={() => void load(entries[entries.length - 1]?.id)}
                className="hover-subtle transition-ui rounded-xl border px-4 py-2.5 text-sm font-medium disabled:opacity-50"
                style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
              >
                {loading ? "Loading…" : "Show older"}
              </button>
            </div>
          )}

        </div>
      </div>
    </div>
  );
}
