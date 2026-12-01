import type { ReactNode } from "react";
import type { Host, HostGroup } from "@azalea/shared";
import { useHideHostAddresses } from "../hooks/useHideHostAddresses";
import { hostColor, hostColorLabels, isHostColor } from "../lib/hostColors";
import { formatRelativeTime } from "../lib/utils";
import { HostAvatar } from "./HostStatus";
import { Pencil, Play, SquareTerminal, Zap } from "./icons";

interface HostDetailProps {
  host: Host;
  /** All hosts, to name the jump host. */
  hosts?: Host[];
  group: HostGroup | null;
  connecting: boolean;
  onConnect: (host: Host) => void;
  onEdit: (host: Host) => void;
  onRunCommand: (hosts: Host[]) => void;
  onWake: (host: Host) => void;
  /** Extra actions (Delete, Move to group) opened from the context menu. */
  onMore: (e: React.MouseEvent, host: Host) => void;
}

const authLabel: Record<Host["auth_type"], string> = {
  password: "Password",
  key: "SSH key",
  none: "None",
};

function Fact({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div
      className="grid grid-cols-[8rem_1fr] gap-4 border-b py-2.5 text-sm"
      style={{ borderColor: "var(--border-subtle)" }}
    >
      <dt style={{ color: "var(--text-muted)" }}>{label}</dt>
      <dd className="min-w-0 break-words" style={{ color: "var(--text)" }}>
        {children}
      </dd>
    </div>
  );
}

export function HostDetail({
  host,
  hosts = [],
  group,
  connecting,
  onConnect,
  onEdit,
  onRunCommand,
  onWake,
  onMore,
}: HostDetailProps) {
  const hideAddress = useHideHostAddresses();
  const options = host.options ?? {};
  const lastConnected = host.last_connected_at
    ? `${formatRelativeTime(host.last_connected_at)} · ${new Date(
        host.last_connected_at * 1000,
      ).toLocaleString()}`
    : "Never connected";

  return (
    <article aria-label={`Details for ${host.name}`}>
      <header className="flex items-center gap-4">
        <HostAvatar host={host} size={56} rounded={14} />
        <div className="min-w-0">
          <h2
            className="truncate text-2xl font-semibold tracking-tight"
            style={{ color: "var(--text)", fontFamily: "var(--font-display, inherit)" }}
          >
            {host.name}
          </h2>
          <p className="truncate font-mono text-sm" style={{ color: "var(--text-muted)" }}>
            {hideAddress ? host.username : `${host.username}@${host.hostname}`}
          </p>
        </div>
      </header>

      <div className="mt-5 flex flex-wrap items-center gap-2">
        <button
          type="button"
          disabled={connecting}
          onClick={() => onConnect(host)}
          className="home-action-primary transition-ui inline-flex items-center gap-2 rounded-xl px-4 py-2.5 text-sm font-medium disabled:opacity-50"
        >
          <Play size={15} />
          {connecting ? "Connecting…" : "Connect"}
        </button>
        <button
          type="button"
          onClick={() => onRunCommand([host])}
          className="hover-subtle transition-ui inline-flex items-center gap-2 rounded-xl border px-3.5 py-2.5 text-sm font-medium"
          style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
        >
          <SquareTerminal size={15} />
          Run command
        </button>
        <button
          type="button"
          onClick={() => onEdit(host)}
          className="hover-subtle transition-ui inline-flex items-center gap-2 rounded-xl border px-3.5 py-2.5 text-sm font-medium"
          style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
        >
          <Pencil size={15} />
          Edit
        </button>
        {host.mac_address && (
          <button
            type="button"
            onClick={() => onWake(host)}
            className="hover-subtle transition-ui inline-flex items-center gap-2 rounded-xl border px-3.5 py-2.5 text-sm font-medium"
            style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
          >
            <Zap size={15} />
            Wake up
          </button>
        )}
        <button
          type="button"
          onClick={(e) => onMore(e, host)}
          className="hover-subtle transition-ui rounded-xl px-3 py-2.5 text-sm font-medium"
          style={{ color: "var(--text-muted)" }}
          aria-haspopup="menu"
        >
          More
        </button>
      </div>

      <dl className="mt-6 border-t" style={{ borderColor: "var(--border-subtle)" }}>
        <Fact label="Address">
          <span className="font-mono">{hideAddress ? "Hidden" : host.hostname}</span>
        </Fact>
        <Fact label="Port">
          <span className="font-mono tabular-nums">{host.port}</span>
        </Fact>
        <Fact label="User">
          <span className="font-mono">{host.username}</span>
        </Fact>
        <Fact label="Authentication">{authLabel[host.auth_type]}</Fact>
        <Fact label="Group">{group?.name ?? "None"}</Fact>
        <Fact label="Last connected">{lastConnected}</Fact>
        {host.mac_address && (
          <Fact label="Wake-on-LAN">
            <span className="font-mono">{host.mac_address}</span>
          </Fact>
        )}
        {options.jump_host_id && (
          <Fact label="Jump host">
            {hosts.find((h) => h.id === options.jump_host_id)?.name ?? "Missing host"}
          </Fact>
        )}
        {(options.use_agent || options.forward_agent) && (
          <Fact label="SSH agent">
            {[options.use_agent && "Offers agent keys", options.forward_agent && "Forwarded"]
              .filter(Boolean)
              .join(" · ")}
          </Fact>
        )}
        {options.startup_command && (
          <Fact label="Startup command">
            <span className="font-mono">{options.startup_command}</span>
          </Fact>
        )}
        {isHostColor(options.color) && (
          <Fact label="Label">
            <span className="inline-flex items-center gap-2">
              <span
                aria-hidden
                className="h-2.5 w-2.5 rounded-full"
                style={{ background: hostColor(host) ?? undefined }}
              />
              {hostColorLabels[options.color]}
            </span>
          </Fact>
        )}
        {(options.tags?.length ?? 0) > 0 && (
          <Fact label="Tags">
            <span className="flex flex-wrap gap-1.5">
              {options.tags?.map((tag) => (
                <span
                  key={tag}
                  className="rounded-md border px-2 py-0.5 text-xs"
                  style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
                >
                  {tag}
                </span>
              ))}
            </span>
          </Fact>
        )}
      </dl>
      {options.notes && (
        <section className="mt-6" aria-label="Notes">
          <h3 className="mb-2 text-sm font-medium" style={{ color: "var(--text-secondary)" }}>
            Notes
          </h3>
          <p className="whitespace-pre-wrap break-words text-sm" style={{ color: "var(--text)" }}>
            {options.notes}
          </p>
        </section>
      )}
    </article>
  );
}
