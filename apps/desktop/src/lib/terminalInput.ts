import type { Terminal as XTerm } from "@xterm/xterm";
import * as api from "./api";

function encode(data: string): string {
  let binary = "";
  for (const byte of new TextEncoder().encode(data)) binary += String.fromCharCode(byte);
  return btoa(binary);
}

// ---------- Broadcast input ----------

export const BROADCAST_EVENT = "azalea-broadcast";
let broadcastTargets: ReadonlySet<string> = new Set();

/** Sessions that receive every keystroke typed into any of them. */
export function setBroadcastTargets(ids: Iterable<string>) {
  broadcastTargets = new Set(ids);
  window.dispatchEvent(new Event(BROADCAST_EVENT));
}

export function getBroadcastTargets(): ReadonlySet<string> {
  return broadcastTargets;
}

/** Writes typed input to the session, and to the others when broadcasting. */
export function sendTerminalInput(sessionId: string, data: string) {
  const encoded = encode(data);
  void api.writeTerminal(sessionId, encoded).catch(() => undefined);
  if (!broadcastTargets.has(sessionId)) return;
  for (const target of broadcastTargets) {
    if (target !== sessionId) void api.writeTerminal(target, encoded).catch(() => undefined);
  }
}

// ---------- Typed command log ----------

const LOG_TYPED_KEY = "azalea-log-typed-commands";
export const LOG_TYPED_EVENT = "azalea-log-typed-commands";

export function getStoredLogTyped(): boolean {
  try {
    return localStorage.getItem(LOG_TYPED_KEY) !== "0";
  } catch {
    return true;
  }
}

export function setStoredLogTyped(enabled: boolean) {
  try {
    localStorage.setItem(LOG_TYPED_KEY, enabled ? "1" : "0");
  } catch {
    // Not persisted, still applied for this session.
  }
  window.dispatchEvent(new Event(LOG_TYPED_EVENT));
}

/** The logical line under the cursor, joining soft-wrapped rows. */
function cursorLine(term: XTerm): string {
  const buffer = term.buffer.active;
  let row = buffer.baseY + buffer.cursorY;
  const parts: string[] = [];
  let line = buffer.getLine(row);
  while (line) {
    parts.unshift(line.translateToString(true));
    if (!line.isWrapped || row === 0) break;
    row -= 1;
    line = buffer.getLine(row);
  }
  return parts.join("");
}

/**
 * Pulls finished commands out of what the terminal shows. The prompt is
 * captured at the first keystroke; at Enter, whatever the shell echoed after
 * it is the command. Input that is not echoed (passwords) leaves the line
 * unchanged, so nothing is recorded. Full-screen apps are ignored.
 */
export function createCommandRecorder(term: XTerm, onCommand: (command: string) => void) {
  let prompt: string | null = null;

  return (data: string) => {
    if (term.buffer.active.type === "alternate") {
      prompt = null;
      return;
    }
    if (data === "\x03" || data === "\x04") {
      prompt = null;
      return;
    }
    const enter = data.includes("\r");
    if (prompt === null) {
      if (enter) return;
      const buffer = term.buffer.active;
      const line = buffer.getLine(buffer.baseY + buffer.cursorY)?.translateToString(false) ?? "";
      prompt = line.slice(0, buffer.cursorX);
      return;
    }
    if (!enter) return;
    const line = cursorLine(term);
    const captured = prompt;
    prompt = null;
    if (!line.startsWith(captured)) return;
    const command = line.slice(captured.length).trim();
    if (command) onCommand(command);
  };
}
