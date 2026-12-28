/**
 * Counts how many people use Azalea: one anonymous ping a day to
 * stats.rexsystems.me with a random install ID (made on this device, not tied
 * to any account), the version, OS and CPU. No hosts, addresses, keys or
 * commands, and the IP address is not stored. Always on, unlike the optional
 * usage data in telemetry.ts; development builds don't count.
 */

import { getVersion } from "@tauri-apps/api/app";
import { isMobileRuntime } from "../hooks/useIsMobile";
import { detectArch } from "./telemetry";

const URL = "https://stats.rexsystems.me/v1/ping";
const ID_KEY = "azalea-usage-id";
const DAY_KEY = "azalea-usage-day";
/** Azalea can stay open for days, so the day is checked again now and then. */
const RECHECK_MS = 3 * 60 * 60 * 1000;

function installId(): string {
  const existing = localStorage.getItem(ID_KEY);
  if (existing && /^[0-9a-f]{32}$/.test(existing)) return existing;
  const bytes = new Uint8Array(16);
  crypto.getRandomValues(bytes);
  const id = Array.from(bytes, (b) => b.toString(16).padStart(2, "0")).join("");
  localStorage.setItem(ID_KEY, id);
  return id;
}

export function usageOs(ua: string = navigator.userAgent): string {
  const s = ua.toLowerCase();
  if (s.includes("android")) return "android";
  if (/iphone|ipad|ipod/.test(s)) return "ios";
  if (s.includes("windows")) return "windows";
  if (s.includes("mac os") || s.includes("macintosh")) return "macos";
  if (s.includes("linux")) return "linux";
  return "unknown";
}

async function pingOnce(): Promise<void> {
  const day = new Date().toISOString().slice(0, 10);
  if (localStorage.getItem(DAY_KEY) === day) return;
  const version = await getVersion().catch(() => "");
  const res = await fetch(URL, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      app: "azalea",
      install_id: installId(),
      version,
      os: usageOs(),
      arch: detectArch(),
      platform: isMobileRuntime() ? "mobile" : "desktop",
    }),
  });
  // Offline or blocked: try again at the next check.
  if (res.ok) localStorage.setItem(DAY_KEY, day);
}

/** Called once at start: pings today, then checks again every few hours. */
export function startUsageCount(): void {
  if (import.meta.env.DEV) return;
  const run = () => void pingOnce().catch(() => undefined);
  run();
  window.setInterval(run, RECHECK_MS);
}
