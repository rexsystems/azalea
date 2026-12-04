/**
 * Only web and mail links may leave the terminal: a hostile remote shell can print
 * OSC 8 links to `file://`, `javascript:` or `data:` and wait for a click.
 */
export function isTerminalLinkSafe(uri: string): boolean {
  if (typeof uri !== "string" || !uri) return false;
  const trimmed = uri.trim();
  if (trimmed.length > 4096) return false;
  return /^(https?:\/\/[^\s/]|mailto:\S)/i.test(trimmed);
}

const OSC52_MAX_BYTES = 1024 * 1024;

/**
 * Text a program asked to copy with OSC 52 (`Pc;base64`), or null.
 * Clipboard reads (`?`) are refused so a remote host can never pull the local clipboard.
 */
export function parseOsc52(data: string): string | null {
  const sep = data.indexOf(";");
  if (sep === -1) return null;
  const payload = data.slice(sep + 1).replace(/\s/g, "");
  if (!payload || payload === "?") return null;
  if (payload.length > (OSC52_MAX_BYTES * 4) / 3 + 4) return null;
  try {
    const binary = atob(payload);
    const bytes = Uint8Array.from(binary, (c) => c.charCodeAt(0));
    const text = new TextDecoder().decode(bytes);
    return text || null;
  } catch {
    return null;
  }
}
