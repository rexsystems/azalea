import type { HostOptions } from "@azalea/shared";

export interface HostFormValues {
  name: string;
  hostname: string;
  port: number;
  username: string;
  auth_type: "password" | "key" | "none";
  key_id: string | null;
  group_id: string | null;
  password: string;
  mac_address: string;
  options: HostOptions;
}

/** Short connection label for host cards - never show a full IP. */
export function formatHostEndpoint(
  username: string,
  hostname: string,
  hideAddress = false,
): string {
  if (hideAddress) return username;
  return `${username}@${shortenHostForCard(hostname)}`;
}

/** "just now", "5 min ago", "3 h ago", "2 d ago", else a short date. Input is unix seconds. */
export function formatRelativeTime(unixSeconds: number, nowMs = Date.now()): string {
  const diff = Math.max(0, Math.floor(nowMs / 1000 - unixSeconds));
  if (diff < 60) return "just now";
  if (diff < 3600) return `${Math.floor(diff / 60)} min ago`;
  if (diff < 86400) return `${Math.floor(diff / 3600)} h ago`;
  if (diff < 86400 * 7) return `${Math.floor(diff / 86400)} d ago`;
  return new Date(unixSeconds * 1000).toLocaleDateString(undefined, {
    month: "short",
    day: "numeric",
  });
}

function shortenHostForCard(hostname: string): string {
  const host = hostname.trim();
  const ipv4 = host.match(/^(\d{1,3})\.(\d{1,3})\.(\d{1,3})\.(\d{1,3})$/);
  if (ipv4) return `${ipv4[1]}.${ipv4[2]}.…`;

  if (host.includes(":") && /^[0-9a-fA-F:]+$/.test(host)) {
    return `${host.slice(0, 8)}…`;
  }

  if (host.length <= 18) return host;
  const dot = host.indexOf(".");
  if (dot > 0 && dot <= 14) return `${host.slice(0, dot)}…`;
  return `${host.slice(0, 16)}…`;
}

export function parseQuickConnect(input: string): Partial<HostFormValues> {
  const trimmed = input.trim();
  if (!trimmed) return {};

  let username = "root";
  let hostname = trimmed;
  let port = 22;

  const atIndex = trimmed.lastIndexOf("@");
  if (atIndex > 0) {
    username = trimmed.slice(0, atIndex);
    hostname = trimmed.slice(atIndex + 1);
  }

  const toPort = (value: string): number | null => {
    const n = Number(value);
    return value === String(n) && Number.isInteger(n) && n >= 1 && n <= 65535 ? n : null;
  };
  const bracketed = hostname.match(/^\[([^\]]+)\](?::(.*))?$/);
  if (bracketed) {
    // [IPv6]:port
    hostname = bracketed[1];
    port = (bracketed[2] !== undefined && toPort(bracketed[2])) || 22;
  } else if ((hostname.match(/:/g) ?? []).length === 1) {
    // host:port. Two or more colons is a bare IPv6 address without a port.
    const colonIndex = hostname.lastIndexOf(":");
    const parsed = colonIndex > 0 ? toPort(hostname.slice(colonIndex + 1)) : null;
    if (parsed !== null) {
      port = parsed;
      hostname = hostname.slice(0, colonIndex);
    }
  }

  const isIp = /^[0-9.]+$/.test(hostname) || hostname.includes(":");
  return {
    username,
    hostname,
    port,
    name: isIp ? hostname : hostname.split(".")[0] || hostname,
  };
}

export function formatHostAddress(host: {
  username: string;
  hostname: string;
  port: number;
}): string {
  const portSuffix = host.port === 22 ? "" : `:${host.port}`;
  return `${host.username}@${host.hostname}${portSuffix}`;
}

export function getHostInitials(name: string): string {
  const parts = name.trim().split(/\s+/);
  if (parts.length >= 2) {
    return (parts[0][0] + parts[1][0]).toUpperCase();
  }
  return name.slice(0, 2).toUpperCase();
}

export function filenameToKeyName(path: string): string {
  const base = path.split(/[/\\]/).pop() ?? "Imported Key";
  return base;
}

export interface GroupedHosts<T extends { group_id: string | null }> {
  group: { id: string | null; name: string } | null;
  hosts: T[];
}

export function groupHostsByGroup<T extends { group_id: string | null; name: string }>(
  hosts: T[],
  groups: { id: string; name: string }[],
): GroupedHosts<T>[] {
  const result: GroupedHosts<T>[] = [];

  for (const group of groups) {
    const inGroup = hosts
      .filter((h) => h.group_id === group.id)
      .sort((a, b) => a.name.localeCompare(b.name));
    result.push({ group: { id: group.id, name: group.name }, hosts: inGroup });
  }

  const ungrouped = hosts
    .filter((h) => !h.group_id)
    .sort((a, b) => a.name.localeCompare(b.name));
  if (ungrouped.length > 0) {
    result.push({ group: null, hosts: ungrouped });
  }

  return result;
}

export function parsePortInput(raw: string): number | null {
  const trimmed = raw.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const port = Number(trimmed);
  if (!Number.isInteger(port) || port < 1 || port > 65535) return null;
  return port;
}

export function isValidPort(port: number): boolean {
  return Number.isInteger(port) && port >= 1 && port <= 65535;
}

function isValidIpv4(value: string): boolean {
  const parts = value.split(".");
  if (parts.length !== 4) return false;
  return parts.every((part) => {
    if (!/^\d+$/.test(part)) return false;
    const octet = Number(part);
    return octet >= 0 && octet <= 255;
  });
}

function isValidIpv6(value: string): boolean {
  const normalized = value.startsWith("[") && value.endsWith("]") ? value.slice(1, -1) : value;
  if (!normalized.includes(":")) return false;
  if (!/^[\da-fA-F:]+$/.test(normalized)) return false;
  const groups = normalized.split("::");
  if (groups.length > 2) return false;
  return true;
}

export function isValidHostname(hostname: string): boolean {
  const value = hostname.trim();
  if (!value || value.length > 253) return false;
  if (value.includes(":")) return isValidIpv6(value);
  if (/^\d{1,3}(?:\.\d{1,3}){3}$/.test(value)) return isValidIpv4(value);
  if (value.endsWith(".")) return false;

  const labels = value.split(".");
  return labels.every((label) => {
    if (!label || label.length > 63) return false;
    return /^[a-zA-Z0-9](?:[a-zA-Z0-9-]*[a-zA-Z0-9])?$/.test(label);
  });
}

export function validateHostForm(values: HostFormValues): string | null {
  const hostname = values.hostname.trim();
  if (!hostname) return "Address is required.";
  if (!isValidHostname(hostname)) {
    return "Enter a valid IP address or hostname.";
  }

  if (!isValidPort(values.port)) {
    return "Port must be between 1 and 65535.";
  }

  const username = values.username.trim();
  if (!username) return "Username is required.";

  const mac = values.mac_address.trim();
  if (mac) {
    const hex = mac.replace(/[^0-9a-fA-F]/g, "");
    if (hex.length !== 12) {
      return "MAC address must look like AA:BB:CC:DD:EE:FF.";
    }
  }

  return null;
}

export function looksLikeUnreachableError(message: string): boolean {
  const m = message.toLowerCase();
  return (
    m.includes("timed out") ||
    m.includes("timeout") ||
    m.includes("connection refused") ||
    m.includes("network unreachable") ||
    m.includes("no route to host") ||
    m.includes("host is down") ||
    m.includes("failed to connect") ||
    m.includes("could not connect") ||
    m.includes("unreachable") ||
    m.includes("connection reset") ||
    m.includes("os error 101") ||
    m.includes("os error 110") ||
    m.includes("os error 111") ||
    m.includes("os error 113")
  );
}

export function wolBroadcastForHost(hostname: string): string | undefined {
  const value = hostname.trim();
  if (!/^\d{1,3}(?:\.\d{1,3}){3}$/.test(value)) return undefined;
  const parts = value.split(".");
  // Prefer the /24 subnet broadcast; global 255.255.255.255 is also sent by the backend.
  return `${parts[0]}.${parts[1]}.${parts[2]}.255`;
}

export function maskEmail(email: string): string {
  const trimmed = email.trim();
  const at = trimmed.indexOf("@");
  if (at <= 0 || at >= trimmed.length - 1) return "••••@••••";

  const local = trimmed.slice(0, at);
  const domain = trimmed.slice(at + 1);
  const dot = domain.lastIndexOf(".");

  const maskedLocal =
    local.length <= 1 ? "•" : `${local[0]}${"•".repeat(Math.min(4, local.length - 1))}`;

  if (dot <= 0) {
    const head = domain[0] ?? "•";
    return `${maskedLocal}@${head}${"•".repeat(Math.min(3, Math.max(domain.length - 1, 1)))}`;
  }

  const domainName = domain.slice(0, dot);
  const tld = domain.slice(dot);
  const maskedDomain =
    domainName.length <= 1
      ? "•"
      : `${domainName[0]}${"•".repeat(Math.min(3, domainName.length - 1))}`;

  return `${maskedLocal}@${maskedDomain}${tld}`;
}
