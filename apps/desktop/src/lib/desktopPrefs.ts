import { invoke } from "@tauri-apps/api/core";
import { isMobileRuntime } from "../hooks/useIsMobile";

export type DiscordPresenceMode = "off" | "basic" | "activity";

export interface DesktopPreferences {
  closeToTray: boolean;
  discordPresence: DiscordPresenceMode;
}

export interface DesktopPrefsStatus {
  preferences: DesktopPreferences;
  trayAvailable: boolean;
  /** Null on mobile. `configured` is false when the build has no Discord app ID. */
  discord: { configured: boolean; connected: boolean } | null;
}

export const defaultDesktopPreferences: DesktopPreferences = {
  closeToTray: false,
  discordPresence: "off",
};

export async function getDesktopPrefs(): Promise<DesktopPrefsStatus> {
  if (isMobileRuntime()) {
    return { preferences: defaultDesktopPreferences, trayAvailable: false, discord: null };
  }
  return invoke<DesktopPrefsStatus>("desktop_prefs_get");
}

export async function setDesktopPrefs(
  preferences: DesktopPreferences,
): Promise<DesktopPrefsStatus> {
  return invoke<DesktopPrefsStatus>("desktop_prefs_set", { preferences });
}

/**
 * What Discord may describe. Counts and flags only: never pass host names,
 * addresses, usernames or commands here.
 */
export interface PresenceActivity {
  sshSessions: number;
  localTerminals: number;
  browsingFiles: boolean;
  runningBatch: boolean;
}

export function sendPresenceActivity(activity: PresenceActivity): void {
  if (isMobileRuntime()) return;
  void invoke("discord_presence_activity", { activity }).catch(() => undefined);
}
