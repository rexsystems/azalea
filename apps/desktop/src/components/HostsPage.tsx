import { useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import type { Host, HostGroup } from "@azalea/shared";
import {
  Check,
  Folder,
  Pencil,
  Play,
  Plus,
  Search,
  Server,
  SquareTerminal,
  Tag,
  Trash2,
  X,
  Zap,
} from "./icons";
import { groupHostsByGroup } from "../lib/utils";
import { EmptyHostsState, GroupSection, HostRow } from "./HostTile";
import { HostDetail } from "./HostDetail";
import { useContextMenu } from "./ui/ContextMenu";
import { SelectGroupDialog } from "./ui/SelectGroupDialog";
import { SkeletonCard } from "./ui/Skeleton";

interface HostsPageProps {
  hosts: Host[];
  groups: HostGroup[];
  connectingHostId: string | null;
  loading?: boolean;
  onConnect: (host: Host) => void;
  onWakeHost: (host: Host) => void;
  onAddServer: (groupId?: string | null) => void;
  onAddGroup: () => void;
  onEditHost: (host: Host) => void;
  onDeleteHost: (host: Host) => void;
  onDeleteHosts: (hosts: Host[]) => void;
  onRunCommand: (hosts: Host[]) => void;
  onRenameGroup: (group: HostGroup) => void;
  onDeleteGroup: (group: HostGroup) => void;
  onMoveHost: (hostId: string, groupId: string | null) => void;
  searchQuery: string;
  onSearchChange: (q: string) => void;
  onQuickConnect: () => void;
  onOpenLocalTerminal: () => void;
  isMobile?: boolean;
  /** Master-detail layout: host list on the left, selected host on the right. */
  columns?: boolean;
  /** Command layout: hosts as one list, centered column. */
  list?: boolean;
  /** Shown under the host details in the Columns layout, or under the host list when Home is off. */
  workspacesSection?: ReactNode;
}

export function HostsPage({
  hosts,
  groups,
  connectingHostId,
  loading = false,
  onConnect,
  onWakeHost,
  onAddServer,
  onAddGroup,
  onEditHost,
  onDeleteHost,
  onDeleteHosts,
  onRunCommand,
  onRenameGroup,
  onDeleteGroup,
  onMoveHost,
  searchQuery,
  onSearchChange,
  onQuickConnect,
  onOpenLocalTerminal,
  isMobile = false,
  columns = false,
  list = false,
  workspacesSection,
}: HostsPageProps) {
  const { openMenu, menuElement } = useContextMenu();
  const [groupPickHost, setGroupPickHost] = useState<Host | null>(null);
  const [selectedIds, setSelectedIds] = useState<Set<string>>(new Set());

  const filteredHosts = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return hosts;
    return hosts.filter(
      (h) =>
        h.name.toLowerCase().includes(q) ||
        h.hostname.toLowerCase().includes(q) ||
        h.username.toLowerCase().includes(q) ||
        (h.options?.tags ?? []).some((tag) => tag.toLowerCase().includes(q)),
    );
  }, [hosts, searchQuery]);

  const grouped = useMemo(() => groupHostsByGroup(filteredHosts, groups), [filteredHosts, groups]);

  useEffect(() => {
    setSelectedIds((prev) => {
      if (prev.size === 0) return prev;
      const valid = new Set(hosts.map((h) => h.id));
      const next = new Set([...prev].filter((id) => valid.has(id)));
      return next.size === prev.size ? prev : next;
    });
  }, [hosts]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      const typing =
        target &&
        (target.tagName === "INPUT" || target.tagName === "TEXTAREA" || target.isContentEditable);

      if (target?.closest('[role="dialog"]')) return;

      if (e.key === "Escape" && selectedIds.size > 0) {
        setSelectedIds(new Set());
        return;
      }

      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "a" && !typing) {
        e.preventDefault();
        setSelectedIds(new Set(filteredHosts.map((h) => h.id)));
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [selectedIds.size, filteredHosts]);

  const toggleSelect = (host: Host) => {
    setSelectedIds((prev) => {
      const next = new Set(prev);
      if (next.has(host.id)) next.delete(host.id);
      else next.add(host.id);
      return next;
    });
  };

  const selectAllFiltered = () => setSelectedIds(new Set(filteredHosts.map((h) => h.id)));
  const clearSelection = () => setSelectedIds(new Set());

  const selectedHosts = useMemo(
    () => hosts.filter((h) => selectedIds.has(h.id)),
    [hosts, selectedIds],
  );

  const [focusedId, setFocusedId] = useState<string | null>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const focusedHost = useMemo(() => {
    const byId = filteredHosts.find((h) => h.id === focusedId);
    if (byId) return byId;
    return (
      [...filteredHosts].sort(
        (a, b) => (b.last_connected_at ?? 0) - (a.last_connected_at ?? 0),
      )[0] ?? null
    );
  }, [filteredHosts, focusedId]);
  const flatIds = useMemo(
    () => grouped.flatMap((entry) => entry.hosts.map((h) => h.id)),
    [grouped],
  );

  const moveFocus = (delta: number) => {
    if (flatIds.length === 0) return;
    const current = focusedHost ? flatIds.indexOf(focusedHost.id) : -1;
    const next = flatIds[Math.min(flatIds.length - 1, Math.max(0, current + delta))];
    setFocusedId(next);
    requestAnimationFrame(() =>
      listRef.current?.querySelector<HTMLElement>(`[data-host-row="${next}"]`)?.focus(),
    );
  };

  const hostMenu = (host: Host) => {
    const isSelected = selectedIds.has(host.id);
    return [
      {
        items: [
          {
            id: "connect",
            label: "Connect",
            icon: <Play size={16} />,
            onClick: () => onConnect(host),
          },
          ...(!isMobile && host.mac_address
            ? [
                {
                  id: "wake",
                  label: "Wake up",
                  icon: <Zap size={16} />,
                  onClick: () => onWakeHost(host),
                },
              ]
            : []),
          {
            id: "edit",
            label: "Edit",
            icon: <Pencil size={16} />,
            onClick: () => onEditHost(host),
          },
          {
            id: "select",
            label: isSelected ? "Deselect" : "Select",
            icon: <Check size={16} />,
            onClick: () => toggleSelect(host),
          },
          {
            id: "add-to-group",
            label: host.group_id ? "Move to group…" : "Add to group…",
            icon: <Tag size={16} />,
            onClick: () => setGroupPickHost(host),
          },
        ],
      },
      {
        items: [
          {
            id: "delete",
            label: "Delete",
            icon: <Trash2 size={16} />,
            danger: true,
            onClick: () => onDeleteHost(host),
          },
        ],
      },
    ];
  };

  const groupMenu = (group: HostGroup | null) => {
    if (!group) {
      return [
        {
          items: [
            {
              id: "add",
              label: "Add server",
              icon: <Server size={16} />,
              onClick: () => onAddServer(null),
            },
          ],
        },
      ];
    }
    return [
      {
        items: [
          {
            id: "add",
            label: "Add server",
            icon: <Server size={16} />,
            onClick: () => onAddServer(group.id),
          },
          {
            id: "run-command",
            label: "Run command on group…",
            icon: <SquareTerminal size={16} />,
            onClick: () => onRunCommand(hosts.filter((host) => host.group_id === group.id)),
          },
          {
            id: "rename",
            label: "Rename",
            icon: <Pencil size={16} />,
            onClick: () => onRenameGroup(group),
          },
        ],
      },
      {
        items: [
          {
            id: "del",
            label: "Delete group",
            icon: <Trash2 size={16} />,
            danger: true,
            onClick: () => onDeleteGroup(group),
          },
        ],
      },
    ];
  };

  return (
    <div
      className="flex h-full min-h-0 flex-col overflow-hidden"
      style={{ background: "var(--bg-base)" }}
      onContextMenu={(e) => {
        if ((e.target as HTMLElement).closest("[data-host-tile]")) return;
        openMenu(e, [
          {
            items: [
              {
                id: "add-server",
                label: "New host",
                icon: <Server size={16} />,
                onClick: () => onAddServer(),
              },
              {
                id: "add-group",
                label: "New group",
                icon: <Folder size={16} />,
                onClick: onAddGroup,
              },
            ],
          },
        ]);
      }}
    >
      {menuElement}

      <SelectGroupDialog
        open={Boolean(groupPickHost)}
        title={groupPickHost?.group_id ? "Move to group" : "Add to group"}
        message={groupPickHost ? `Choose a group for ${groupPickHost.name}.` : undefined}
        groups={groups}
        currentGroupId={groupPickHost?.group_id ?? null}
        allowUngroup={Boolean(groupPickHost?.group_id)}
        onSelect={(groupId) => {
          if (!groupPickHost) return;
          onMoveHost(groupPickHost.id, groupId);
          setGroupPickHost(null);
        }}
        onCancel={() => setGroupPickHost(null)}
      />

      {columns ? (
        <div className="flex min-h-0 flex-1">
          <aside
            className="flex w-[22rem] shrink-0 flex-col border-r"
            style={{ borderColor: "var(--border-subtle)", background: "var(--bg-panel)" }}
            aria-label="Hosts"
          >
            <div className="shrink-0 space-y-2 p-3">
              <div className="relative">
                <Search
                  size={16}
                  className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2"
                  style={{ color: "var(--text-muted)" }}
                />
                <input
                  value={searchQuery}
                  onChange={(e) => onSearchChange(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "ArrowDown") {
                      e.preventDefault();
                      moveFocus(focusedHost ? 0 : 1);
                    }
                    if (e.key !== "Enter") return;
                    if (filteredHosts.length === 1) onConnect(filteredHosts[0]);
                    else if (filteredHosts.length === 0) onQuickConnect();
                  }}
                  placeholder="Find a host or ssh user@hostname…"
                  aria-label="Find a host or connect to a new one"
                  className="transition-ui w-full rounded-lg border py-2 pl-9 pr-3 text-sm outline-none focus:border-[var(--accent)]"
                  style={{
                    background: "var(--bg-input)",
                    borderColor: "var(--border-subtle)",
                    color: "var(--text)",
                  }}
                />
              </div>
              <div className="flex gap-1.5">
                <button
                  type="button"
                  onClick={() => onAddServer()}
                  className="home-action-primary transition-ui inline-flex flex-1 items-center justify-center gap-1.5 rounded-lg px-2.5 py-1.5 text-sm font-medium"
                >
                  <Plus size={15} />
                  New host
                </button>
                <button
                  type="button"
                  onClick={onOpenLocalTerminal}
                  className="hover-subtle transition-ui inline-flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-sm"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                  title="Open a local terminal"
                >
                  <SquareTerminal size={15} />
                  Terminal
                </button>
                <button
                  type="button"
                  onClick={onAddGroup}
                  className="hover-subtle transition-ui inline-flex items-center rounded-lg border px-2 py-1.5"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                  title="New group"
                  aria-label="New group"
                >
                  <Folder size={15} />
                </button>
              </div>
            </div>

            <div
              ref={listRef}
              className="min-h-0 flex-1 overflow-y-auto px-2 pb-3"
              onKeyDown={(e) => {
                if (!(e.target as HTMLElement).closest("[data-host-row]")) return;
                if (e.key === "ArrowDown") {
                  e.preventDefault();
                  moveFocus(1);
                } else if (e.key === "ArrowUp") {
                  e.preventDefault();
                  moveFocus(-1);
                } else if (e.key === "Enter" && focusedHost) {
                  e.preventDefault();
                  onConnect(focusedHost);
                }
              }}
            >
              {loading ? (
                <div className="space-y-1.5 px-1 pt-1">
                  {Array.from({ length: 6 }, (_, i) => (
                    <SkeletonCard key={i} className="!p-3" />
                  ))}
                </div>
              ) : grouped.length === 0 ? (
                <p className="px-3 py-8 text-sm" style={{ color: "var(--text-muted)" }}>
                  {hosts.length === 0
                    ? "No hosts yet."
                    : "No matches. Press Enter to add it as a new host."}
                </p>
              ) : (
                grouped.map(({ group, hosts: sectionHosts }) => (
                  <section key={group?.id ?? "ungrouped"} className="mb-3">
                    <button
                      type="button"
                      onContextMenu={(e) =>
                        openMenu(
                          e,
                          groupMenu(group ? (groups.find((g) => g.id === group.id) ?? null) : null),
                        )
                      }
                      className="flex w-full items-baseline gap-2 px-2.5 pb-1 pt-2 text-left"
                    >
                      <span className="text-xs font-medium" style={{ color: "var(--text-muted)" }}>
                        {group?.name ?? "Ungrouped"}
                      </span>
                      <span className="text-xs tabular-nums" style={{ color: "var(--text-muted)" }}>
                        {sectionHosts.length}
                      </span>
                    </button>
                    {sectionHosts.map((host) => (
                      <HostRow
                        key={host.id}
                        host={host}
                        focused={focusedHost?.id === host.id}
                        selected={selectedIds.has(host.id)}
                        selectionActive={selectedIds.size > 0}
                        connecting={connectingHostId === host.id}
                        onFocus={(h) => setFocusedId(h.id)}
                        onConnect={onConnect}
                        onSelectToggle={toggleSelect}
                        onContextMenu={(e, h) => openMenu(e, hostMenu(h))}
                      />
                    ))}
                  </section>
                ))
              )}
            </div>

            {selectedIds.size > 0 && (
              <div
                className="flex shrink-0 items-center justify-between gap-2 border-t px-3 py-2 text-sm"
                style={{ borderColor: "var(--border-subtle)" }}
              >
                <span style={{ color: "var(--text-muted)" }}>{selectedIds.size} selected</span>
                <span className="flex gap-1">
                  <button
                    type="button"
                    onClick={() => onRunCommand(selectedHosts)}
                    className="hover-subtle rounded-md px-2 py-1 font-medium"
                    style={{ color: "var(--text)" }}
                  >
                    Run command
                  </button>
                  <button
                    type="button"
                    onClick={() => onDeleteHosts(selectedHosts)}
                    className="hover-subtle rounded-md px-2 py-1 font-medium"
                    style={{ color: "var(--danger)" }}
                  >
                    Delete
                  </button>
                  <button
                    type="button"
                    onClick={clearSelection}
                    className="hover-subtle rounded-md px-2 py-1"
                    style={{ color: "var(--text-secondary)" }}
                  >
                    Clear
                  </button>
                </span>
              </div>
            )}
          </aside>

          <section className="min-w-0 flex-1 overflow-y-auto px-8 py-7">
            <div className="mx-auto max-w-2xl">
              {focusedHost ? (
                <HostDetail
                  host={focusedHost}
                  hosts={hosts}
                  group={groups.find((g) => g.id === focusedHost.group_id) ?? null}
                  connecting={connectingHostId === focusedHost.id}
                  onConnect={onConnect}
                  onEdit={onEditHost}
                  onRunCommand={onRunCommand}
                  onWake={onWakeHost}
                  onMore={(e, h) => openMenu(e, hostMenu(h))}
                />
              ) : (
                !loading && <EmptyHostsState onAddServer={() => onAddServer()} />
              )}
              {workspacesSection && <div className="mt-10">{workspacesSection}</div>}
            </div>
          </section>
        </div>
      ) : (
        <div className="settings-shell flex min-h-0 flex-1 flex-col !pb-0">
          <div
            className={`flex min-h-0 flex-1 flex-col ${list ? "mx-auto w-full max-w-4xl" : ""}`}
          >
          <div className="mb-5 flex shrink-0 flex-wrap items-end justify-between gap-3">
            <div className="min-w-0">
              <h2
                className="text-2xl font-semibold tracking-tight sm:text-3xl"
                style={{ color: "var(--text)", fontFamily: "var(--font-display, inherit)" }}
              >
                Hosts
              </h2>
              <p className="mt-1.5 text-sm" style={{ color: "var(--text-muted)" }}>
                {hosts.length === 0
                  ? "Hosts, groups, and local sessions"
                  : `${hosts.length} host${hosts.length === 1 ? "" : "s"}${
                      groups.length > 0
                        ? ` · ${groups.length} group${groups.length === 1 ? "" : "s"}`
                        : ""
                    }`}
              </p>
            </div>
            {!isMobile && (
              <button
                type="button"
                onClick={onAddGroup}
                className="hover-subtle inline-flex items-center gap-2 rounded-xl border px-3 py-2.5 text-sm font-medium"
                style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
              >
                <Folder size={15} />
                New group
              </button>
            )}
          </div>

          <div className="mb-5 flex shrink-0 flex-col gap-2.5 sm:flex-row sm:items-center">
            <div className="relative min-w-0 flex-1">
              <Search
                size={17}
                className="pointer-events-none absolute left-3.5 top-1/2 -translate-y-1/2"
                style={{ color: "var(--text-muted)" }}
              />
              <input
                value={searchQuery}
                onChange={(e) => onSearchChange(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") onQuickConnect();
                }}
                placeholder={isMobile ? "Search hosts…" : "Find a host or ssh user@hostname…"}
                className="transition-ui w-full rounded-xl border py-2.5 pl-10 pr-3.5 text-sm outline-none focus:border-[var(--accent)]"
                style={{
                  background: "var(--bg-input)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text)",
                }}
              />
            </div>

            <div className={`flex shrink-0 gap-2 ${isMobile ? "w-full" : ""}`}>
              {!isMobile && (
                <button
                  type="button"
                  onClick={onOpenLocalTerminal}
                  className="hover-subtle transition-ui inline-flex shrink-0 items-center gap-2 rounded-xl border px-4 py-2.5 text-sm font-medium"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                  title="Open a local terminal"
                >
                  <SquareTerminal size={16} />
                  Terminal
                </button>
              )}
              <button
                type="button"
                onClick={() => onAddServer()}
                className={`home-action-primary transition-ui inline-flex items-center justify-center gap-2 rounded-xl px-4 py-2.5 text-sm font-medium ${
                  isMobile ? "flex-1" : "shrink-0"
                }`}
              >
                <Plus size={16} />
                New host
              </button>
            </div>
          </div>

          {selectedIds.size > 0 && (
            <div className="mb-3 flex shrink-0 flex-wrap items-center justify-between gap-2 px-0.5">
              <span className="text-sm" style={{ color: "var(--text-muted)" }}>
                {selectedIds.size} selected
                {filteredHosts.length > selectedIds.size && (
                  <button
                    type="button"
                    onClick={selectAllFiltered}
                    className="ml-2 underline-offset-2 hover:underline"
                    style={{ color: "var(--text-secondary)" }}
                  >
                    Select all {filteredHosts.length}
                  </button>
                )}
              </span>
              <div className="flex flex-wrap gap-1.5">
                <button
                  type="button"
                  onClick={() => onRunCommand(selectedHosts)}
                  className="hover-subtle inline-flex min-h-11 items-center gap-1.5 rounded-lg px-3 py-2 text-sm font-medium focus-visible:outline-2 focus-visible:outline-[var(--accent)]"
                  style={{ color: "var(--text)" }}
                >
                  <SquareTerminal size={15} />
                  Run command
                </button>
                <button
                  type="button"
                  onClick={clearSelection}
                  className="hover-subtle inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-xs font-medium"
                  style={{ color: "var(--text-secondary)" }}
                >
                  <X size={13} />
                  Clear
                </button>
                <button
                  type="button"
                  onClick={() => {
                    onDeleteHosts(selectedHosts);
                  }}
                  className="hover-subtle inline-flex items-center gap-1.5 rounded-lg px-2.5 py-1.5 text-xs font-medium"
                  style={{ color: "var(--danger)" }}
                >
                  <Trash2 size={13} />
                  Delete
                </button>
              </div>
            </div>
          )}

          <div className="min-h-0 flex-1 overflow-y-auto pb-4">
            {loading ? (
              <div className="grid gap-3 sm:grid-cols-2 xl:grid-cols-3">
                {Array.from({ length: 6 }, (_, i) => (
                  <SkeletonCard key={i} />
                ))}
              </div>
            ) : hosts.length === 0 && groups.length === 0 ? (
              <EmptyHostsState onAddServer={() => onAddServer()} />
            ) : grouped.length === 0 ? (
              <p className="py-12 text-center text-sm" style={{ color: "var(--text-muted)" }}>
                No matches
              </p>
            ) : (
              grouped.map(({ group, hosts: sectionHosts }) => (
                <div key={group?.id ?? "ungrouped"}>
                  <GroupSection
                    group={group ? (groups.find((g) => g.id === group.id) ?? null) : null}
                    hosts={sectionHosts}
                    connectingHostId={connectingHostId}
                    selectedHostIds={selectedIds}
                    onConnect={onConnect}
                    onEditHost={onEditHost}
                    onSelectToggle={toggleSelect}
                    onGroupContextMenu={(e, g) => openMenu(e, groupMenu(g))}
                    onHostContextMenu={(e, host) => openMenu(e, hostMenu(host))}
                    compact={isMobile}
                    list={list}
                  />
                </div>
              ))
            )}
            {workspacesSection && <div className="mt-10">{workspacesSection}</div>}
          </div>
          </div>
        </div>
      )}
    </div>
  );
}
