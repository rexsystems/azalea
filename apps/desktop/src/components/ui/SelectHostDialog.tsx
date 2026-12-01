import { useEffect, useMemo, useRef, useState } from "react";
import type { Host } from "@azalea/shared";
import { createPortal } from "react-dom";
import { useDialogFocus } from "../../hooks/useDialogFocus";
import { useHideHostAddresses } from "../../hooks/useHideHostAddresses";
import { formatHostEndpoint, formatRelativeTime } from "../../lib/utils";
import { HostAvatar } from "../HostStatus";
import { Loader2, Search, SquareTerminal } from "../icons";
import { Button } from "./Button";

export type SelectHostResult = {
  ok: boolean;
  message: string;
};

export type OpenSessionOption = {
  id: string;
  title: string;
  subtitle: string;
  local?: boolean;
};

interface SelectHostDialogProps {
  open: boolean;
  title: string;
  message?: string;
  hosts: Host[];
  /** Optional open terminals to pick instead of opening a new host session. */
  sessions?: OpenSessionOption[];
  busy?: boolean;
  result?: SelectHostResult | null;
  onSelect: (host: Host) => void;
  onSelectSession?: (sessionId: string) => void;
  onCancel: () => void;
}

type Entry =
  | { kind: "session"; key: string; session: OpenSessionOption }
  | { kind: "host"; key: string; host: Host };

/** Below this many choices the list is short enough to scan without a search field. */
const SEARCH_THRESHOLD = 6;

function includes(value: string, q: string) {
  return value.toLowerCase().includes(q);
}

export function SelectHostDialog({
  open,
  title,
  message,
  hosts,
  sessions = [],
  busy = false,
  result = null,
  onSelect,
  onSelectSession,
  onCancel,
}: SelectHostDialogProps) {
  const dialogRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const hideAddress = useHideHostAddresses();
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);

  const cancel = () => {
    if (!busy) onCancel();
  };
  useDialogFocus(open, dialogRef, cancel);

  useEffect(() => {
    if (open) {
      setQuery("");
      setActiveIndex(0);
    }
  }, [open]);

  const showSessions = sessions.length > 0 && Boolean(onSelectSession);
  const totalChoices = (showSessions ? sessions.length : 0) + hosts.length;
  const searchable = totalChoices >= SEARCH_THRESHOLD;

  const { sessionEntries, hostEntries } = useMemo(() => {
    const q = query.trim().toLowerCase();
    const sessionEntries: Entry[] = (showSessions ? sessions : [])
      .filter((s) => !q || includes(s.title, q) || includes(s.subtitle, q))
      .map((session) => ({ kind: "session", key: `s:${session.id}`, session }));
    const hostEntries: Entry[] = [...hosts]
      .filter(
        (h) =>
          !q ||
          includes(h.name, q) ||
          includes(h.hostname, q) ||
          includes(h.username, q) ||
          (h.options?.tags ?? []).some((tag) => includes(tag, q)),
      )
      .sort((a, b) => {
        const diff = (b.last_connected_at ?? 0) - (a.last_connected_at ?? 0);
        return diff !== 0 ? diff : a.name.localeCompare(b.name);
      })
      .map((host) => ({ kind: "host", key: `h:${host.id}`, host }));
    return { sessionEntries, hostEntries };
  }, [hosts, sessions, showSessions, query]);

  const entries = useMemo(
    () => [...sessionEntries, ...hostEntries],
    [sessionEntries, hostEntries],
  );

  useEffect(() => {
    setActiveIndex((i) => Math.min(i, Math.max(0, entries.length - 1)));
  }, [entries.length]);

  if (!open) return null;

  const choose = (entry: Entry | undefined) => {
    if (!entry || busy) return;
    if (entry.kind === "session") onSelectSession?.(entry.session.id);
    else onSelect(entry.host);
  };

  const moveActive = (delta: number) => {
    if (entries.length === 0) return;
    const next = (activeIndex + delta + entries.length) % entries.length;
    setActiveIndex(next);
    listRef.current
      ?.querySelector<HTMLElement>(`[data-index="${next}"]`)
      ?.scrollIntoView({ block: "nearest" });
  };

  const onListKeys = (e: React.KeyboardEvent) => {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      moveActive(1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      moveActive(-1);
    } else if (
      e.key === "Enter" &&
      ((e.target as HTMLElement).tagName === "INPUT" || e.target === listRef.current)
    ) {
      e.preventDefault();
      choose(entries[activeIndex]);
    }
  };

  const renderEntry = (entry: Entry, index: number) => {
    const active = index === activeIndex;
    const isSession = entry.kind === "session";
    const name = isSession ? entry.session.title : entry.host.name;
    const detail = isSession
      ? entry.session.local
        ? entry.session.subtitle
        : hideAddress
          ? entry.session.subtitle.split("@")[0]
          : entry.session.subtitle
      : formatHostEndpoint(entry.host.username, entry.host.hostname, hideAddress);
    const meta = isSession
      ? "Open"
      : entry.host.last_connected_at
        ? formatRelativeTime(entry.host.last_connected_at)
        : null;

    return (
      <button
        key={entry.key}
        type="button"
        data-index={index}
        tabIndex={-1}
        onMouseMove={() => {
          if (!active) setActiveIndex(index);
        }}
        onClick={() => choose(entry)}
        className="transition-ui flex w-full min-w-0 items-center gap-3 rounded-lg px-2.5 py-2 text-left"
        style={{ background: active ? "var(--bg-card-hover)" : "transparent" }}
      >
        {isSession ? (
          <span
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg border"
            style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
            aria-hidden
          >
            <SquareTerminal size={16} />
          </span>
        ) : (
          <HostAvatar host={entry.host} size={32} rounded={8} />
        )}
        <span className="min-w-0 flex-1">
          <span className="block truncate text-sm font-medium" style={{ color: "var(--text)" }}>
            {name}
          </span>
          <span className="block truncate text-xs" style={{ color: "var(--text-muted)" }}>
            {detail}
          </span>
        </span>
        {meta && (
          <span className="shrink-0 text-xs tabular-nums" style={{ color: "var(--text-muted)" }}>
            {meta}
          </span>
        )}
      </button>
    );
  };

  const sectionLabel = (label: string) => (
    <div className="px-2.5 pb-1 pt-2 text-xs font-medium" style={{ color: "var(--text-muted)" }}>
      {label}
    </div>
  );

  const heading = result ? (result.ok ? "Key installed" : "Install failed") : title;

  return createPortal(
    <div className="fixed inset-0 z-[200] flex items-center justify-center p-4">
      <button
        type="button"
        tabIndex={-1}
        className="absolute inset-0 bg-black/50"
        aria-label="Close"
        onClick={cancel}
        disabled={busy}
      />
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={heading}
        onKeyDown={onListKeys}
        className="animate-menu-in relative flex max-h-[min(36rem,85vh)] w-full max-w-md flex-col overflow-hidden rounded-xl border"
        style={{ background: "var(--bg-panel)", borderColor: "var(--border)" }}
      >
        <div className="shrink-0 px-5 pb-3 pt-5">
          <h3 className="text-base font-semibold" style={{ color: "var(--text)" }}>
            {heading}
          </h3>
          {!result && message && (
            <p className="mt-1 text-sm" style={{ color: "var(--text-muted)" }}>
              {message}
            </p>
          )}
        </div>

        {result ? (
          <>
            <p
              className="whitespace-pre-line break-words px-5 text-sm"
              style={{ color: result.ok ? "var(--text-secondary)" : "var(--danger)" }}
            >
              {result.message}
            </p>
            <div className="flex justify-end px-5 py-4">
              <Button onClick={onCancel}>OK</Button>
            </div>
          </>
        ) : busy ? (
          <>
            <div
              className="flex items-center gap-2 px-5 pb-2 text-sm"
              style={{ color: "var(--text-secondary)" }}
              role="status"
            >
              <Loader2 size={16} className="shrink-0 animate-spin" />
              Connecting and installing key…
            </div>
            <div className="flex justify-end px-5 py-4">
              <Button variant="secondary" disabled>
                Cancel
              </Button>
            </div>
          </>
        ) : (
          <>
            {searchable && (
              <div className="relative mx-5 mb-2 shrink-0">
                <Search
                  size={15}
                  className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2"
                  style={{ color: "var(--text-muted)" }}
                />
                <input
                  value={query}
                  onChange={(e) => {
                    setQuery(e.target.value);
                    setActiveIndex(0);
                  }}
                  placeholder="Search by name, user or address"
                  aria-label="Search hosts"
                  className="transition-ui w-full rounded-lg border py-2 pl-9 pr-3 text-sm outline-none focus:border-[var(--accent)]"
                  style={{
                    background: "var(--bg-input)",
                    borderColor: "var(--border-subtle)",
                    color: "var(--text)",
                  }}
                />
              </div>
            )}

            <div
              ref={listRef}
              // Focusable so arrow keys and Enter work when there is no search field.
              tabIndex={0}
              aria-label="Hosts"
              className="min-h-0 flex-1 overflow-y-auto border-y px-2.5 py-1.5 outline-none"
              style={{ borderColor: "var(--border-subtle)" }}
            >
              {totalChoices === 0 ? (
                <p className="px-2.5 py-6 text-center text-sm" style={{ color: "var(--text-muted)" }}>
                  No saved hosts yet. Add one from Hosts first.
                </p>
              ) : entries.length === 0 ? (
                <p className="px-2.5 py-6 text-center text-sm" style={{ color: "var(--text-muted)" }}>
                  Nothing matches “{query.trim()}”.
                </p>
              ) : (
                <>
                  {sessionEntries.length > 0 && (
                    <>
                      {sectionLabel("Open terminals")}
                      {sessionEntries.map((entry, i) => renderEntry(entry, i))}
                    </>
                  )}
                  {hostEntries.length > 0 && (
                    <>
                      {sessionEntries.length > 0 && sectionLabel("New session on")}
                      {hostEntries.map((entry, i) =>
                        renderEntry(entry, sessionEntries.length + i),
                      )}
                    </>
                  )}
                </>
              )}
            </div>

            <div className="flex shrink-0 items-center justify-between gap-3 px-5 py-3">
              <span className="hidden text-xs sm:inline" style={{ color: "var(--text-muted)" }}>
                {entries.length > 1 ? "↑ ↓ to move, Enter to pick" : ""}
              </span>
              <Button variant="secondary" onClick={onCancel}>
                Cancel
              </Button>
            </div>
          </>
        )}
      </div>
    </div>,
    document.body,
  );
}
