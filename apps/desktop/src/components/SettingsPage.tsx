import type { ReactNode } from "react";
import { startTransition, useEffect, useRef, useState } from "react";
import { Download, Search, X } from "./icons";
import { searchSettings, type SettingsEntry, type SettingsTabId } from "../lib/settingsIndex";
import { getStoredLogTyped, setStoredLogTyped } from "../lib/terminalInput";
import { getStoredHostStatus, setStoredHostStatus } from "./HostStatus";
import { getVersion } from "@tauri-apps/api/app";
import type { ThemeId } from "../lib/theme";
import { themes } from "../lib/theme";
import { layouts, type LayoutId } from "../lib/layout";
import { iconPacks, type IconPackId } from "../lib/iconPack";
import { useIconPack } from "./IconPackProvider";
import { hugeiconsPack } from "./icons/hugeiconsPack";
import { pixelartPack } from "./icons/pixelartPack";
import {
  CUSTOM_CSS_EVENT,
  CUSTOM_CSS_PLACEHOLDER,
  clearCustomCss,
  getStoredCustomCss,
  setCustomCssEnabledFlag,
  setStoredCustomCss,
} from "../lib/customCss";
import {
  clampFontSize,
  connectScreenOptions,
  getStoredHideHostAddresses,
  getStoredShowHome,
  setStoredShowHome,
  setStoredHideHostAddresses,
  type ConnectScreenMode,
  type TerminalSettings,
} from "../lib/settings";
import { Button } from "./ui/Button";
import { SettingToggle } from "./ui/SettingToggle";
import { Slider } from "./ui/Slider";
import { SyncSection } from "./SyncSection";
import { ImportSection } from "./ImportSection";
import { SshConfigExportSection } from "./SshConfigExportSection";
import { UpdateSection } from "./UpdateSection";
import { AiSettingsSection } from "./AiSettingsSection";
import { VoiceSettingsSection } from "./VoiceSettingsSection";
import { McpSettingsSection } from "./McpSettingsSection";
import { BatchSettingsSection } from "./BatchSettingsSection";
import type { AccountKind, AccountRecord, SyncStatus } from "../lib/api";
import { isTelemetryEnabled, setTelemetryEnabled } from "../lib/telemetry";
import { isMobileRuntime } from "../hooks/useIsMobile";
import {
  defaultDesktopPreferences,
  getDesktopPrefs,
  setDesktopPrefs,
  type DesktopPrefsStatus,
  type DiscordPresenceMode,
} from "../lib/desktopPrefs";

const discordPresenceOptions: { id: DiscordPresenceMode; label: string; description: string }[] = [
  { id: "off", label: "Off", description: "Nothing is shared with Discord." },
  {
    id: "basic",
    label: "Basic",
    description: "Shows that you use Azalea and for how long.",
  },
  {
    id: "activity",
    label: "Activity",
    description: "Also the number of sessions and what you are doing, like browsing files.",
  },
];

type SettingsTab = SettingsTabId;

function LayoutPreview({ id }: { id: LayoutId }) {
  const line = { background: "var(--border)" };
  const panel = { background: "var(--bg-panel)", borderColor: "var(--border-subtle)" };
  return (
    <div
      className="relative h-16 w-full overflow-hidden border-b"
      style={{ background: "var(--bg-base)", borderColor: "var(--border-subtle)" }}
      aria-hidden
    >
      {id === "command" && (
        <>
          <div
            className="absolute inset-x-0 top-0 flex h-3 items-center gap-1 border-b px-1.5"
            style={panel}
          >
            <span className="h-1 w-3 rounded-sm" style={line} />
            <span className="h-1 w-3 rounded-sm" style={line} />
            <span className="ml-1 h-1 w-5 rounded-sm" style={{ background: "var(--accent)" }} />
          </div>
          <div className="absolute inset-x-8 top-6 h-2 rounded-sm border" style={panel} />
          <div className="absolute inset-x-8 top-10 h-1 rounded-sm" style={line} />
          <div className="absolute inset-x-8 top-12 h-1 rounded-sm" style={line} />
        </>
      )}
      {id === "columns" && (
        <>
          <div className="absolute inset-y-0 left-0 w-2.5 border-r" style={panel} />
          <div className="absolute inset-y-0 left-2.5 w-9 border-r" style={panel}>
            <span className="absolute inset-x-1 top-2 h-1 rounded-sm" style={line} />
            <span
              className="absolute inset-x-1 top-4 h-1 rounded-sm"
              style={{ background: "var(--accent)" }}
            />
            <span className="absolute inset-x-1 top-6 h-1 rounded-sm" style={line} />
          </div>
          <span className="absolute left-16 top-2 h-1.5 w-10 rounded-sm" style={line} />
          <span className="absolute left-16 top-5 h-1 w-14 rounded-sm" style={line} />
        </>
      )}
      {id === "classic" && (
        <>
          <div className="absolute inset-y-0 left-0 w-9 border-r" style={panel}>
            <span className="absolute inset-x-1.5 top-2 h-1 rounded-sm" style={line} />
            <span className="absolute inset-x-1.5 top-4 h-1 rounded-sm" style={line} />
          </div>
          <div className="absolute left-11 top-2 h-4 w-8 rounded-sm border" style={panel} />
          <div className="absolute left-20 top-2 h-4 w-8 rounded-sm border" style={panel} />
          <div className="absolute left-11 top-8 h-5 w-17 rounded-sm border" style={panel} />
        </>
      )}
    </div>
  );
}

interface SettingsPageProps {
  theme: ThemeId;
  onThemeChange: (id: ThemeId) => void;
  layout: LayoutId;
  onLayoutChange: (id: LayoutId) => void;
  connectScreen: ConnectScreenMode;
  onConnectScreenChange: (mode: ConnectScreenMode) => void;
  terminalSettings: TerminalSettings;
  onTerminalSettingsChange: (patch: Partial<TerminalSettings>) => void;
  backupBusy?: boolean;
  onExportBackup: () => void;
  onImportBackup: () => void;
  onImportBackupReplace: () => void;
  onImportDataRefresh?: () => Promise<void>;
  syncGetSettings: () => unknown;
  syncStatus: SyncStatus | null;
  onSyncStatusChange: (status: SyncStatus) => void;
  onSyncVaultApplied: (settings: unknown) => void;
  onSyncDataRefresh: () => Promise<void>;
  accountKind?: AccountKind | null;
  activeAccount?: AccountRecord | null;
  focusSync?: boolean;
  onFocusSyncHandled?: () => void;
  focusImport?: boolean;
  onFocusImportHandled?: () => void;
  focusAi?: boolean;
  onFocusAiHandled?: () => void;
}

const TABS: { id: SettingsTab; label: string }[] = [
  { id: "appearance", label: "Appearance" },
  { id: "connect", label: "Connect" },
  { id: "terminal", label: "Terminal" },
  { id: "ai", label: "AI" },
  { id: "voice", label: "Voice" },
  { id: "account", label: "Account" },
  { id: "import", label: "Import" },
  { id: "backup", label: "Backup" },
  { id: "privacy", label: "Privacy" },
  { id: "about", label: "About" },
];

function PanelHeader({
  title,
  description,
  action,
}: {
  title: string;
  description: string;
  action?: ReactNode;
}) {
  return (
    <div className="mb-2 flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
      <div className="min-w-0">
        <h3
          className="text-xl font-semibold tracking-tight"
          style={{ color: "var(--text)" }}
        >
          {title}
        </h3>
        <p
          className="mt-1 text-sm leading-relaxed"
          style={{ color: "var(--text-muted)" }}
        >
          {description}
        </p>
      </div>
      {action}
    </div>
  );
}

function SettingRow({
  label,
  description,
  children,
}: {
  label: string;
  description?: string;
  children: ReactNode;
}) {
  return (
    <div
      data-setting-row={label}
      className="grid scroll-mt-4 gap-3 border-b py-5 last:border-b-0 sm:grid-cols-[minmax(12rem,18rem)_minmax(0,1fr)] sm:gap-10 lg:grid-cols-[minmax(14rem,22rem)_minmax(0,1fr)]"
      style={{ borderColor: "var(--border-subtle)" }}
    >
      <div className="min-w-0">
        <div className="text-sm font-medium" style={{ color: "var(--text)" }}>
          {label}
        </div>
        {description && (
          <p
            className="mt-1 text-xs leading-relaxed"
            style={{ color: "var(--text-muted)" }}
          >
            {description}
          </p>
        )}
      </div>
      <div className="min-w-0">{children}</div>
    </div>
  );
}

export function SettingsPage({
  theme,
  onThemeChange,
  layout,
  onLayoutChange,
  connectScreen,
  onConnectScreenChange,
  terminalSettings,
  onTerminalSettingsChange,
  backupBusy = false,
  onExportBackup,
  onImportBackup,
  onImportBackupReplace,
  onImportDataRefresh,
  syncGetSettings,
  syncStatus,
  onSyncStatusChange,
  onSyncVaultApplied,
  onSyncDataRefresh,
  accountKind = null,
  activeAccount = null,
  focusSync = false,
  onFocusSyncHandled,
  focusImport = false,
  onFocusImportHandled,
  focusAi = false,
  onFocusAiHandled,
}: SettingsPageProps) {
  const { iconPack, changeIconPack } = useIconPack();
  const [tab, setTab] = useState<SettingsTab>("appearance");
  const [importVisited, setImportVisited] = useState(false);
  const [accountVisited, setAccountVisited] = useState(false);
  const [aiVisited, setAiVisited] = useState(false);
  const [voiceVisited, setVoiceVisited] = useState(false);
  const [appVersion, setAppVersion] = useState("…");
  const [telemetryOn, setTelemetryOn] = useState(() => isTelemetryEnabled());
  const [hideHostAddresses, setHideHostAddresses] = useState(() =>
    getStoredHideHostAddresses(),
  );
  const [showHome, setShowHome] = useState(() => getStoredShowHome());
  const [logTyped, setLogTyped] = useState(() => getStoredLogTyped());
  const [hostStatus, setHostStatus] = useState(() => getStoredHostStatus());
  const [customCssEnabled, setCustomCssEnabled] = useState(
    () => getStoredCustomCss().enabled,
  );
  const [customCssDraft, setCustomCssDraft] = useState(
    () => getStoredCustomCss().css,
  );
  const [customCssSaved, setCustomCssSaved] = useState(false);
  const [desktopPrefs, setDesktopPrefsState] =
    useState<DesktopPrefsStatus | null>(null);
  const contentScrollRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    void getVersion()
      .then(setAppVersion)
      .catch(() => setAppVersion("-"));
  }, []);

  useEffect(() => {
    if (isMobileRuntime()) return;
    void getDesktopPrefs()
      .then(setDesktopPrefsState)
      .catch(() =>
        setDesktopPrefsState({
          preferences: defaultDesktopPreferences,
          trayAvailable: false,
          discord: null,
        }),
      );
  }, []);

  const discordMode = desktopPrefs?.preferences.discordPresence ?? "off";
  useEffect(() => {
    // Discord connects in the background, so refresh the status while it is visible.
    if (tab !== "privacy" || discordMode === "off" || isMobileRuntime()) return;
    const timer = window.setInterval(() => {
      void getDesktopPrefs()
        .then(setDesktopPrefsState)
        .catch(() => undefined);
    }, 5000);
    return () => window.clearInterval(timer);
  }, [tab, discordMode]);

  useEffect(() => {
    contentScrollRef.current?.scrollTo({ top: 0 });
  }, [tab]);

  useEffect(() => {
    if (tab !== "appearance") return;
    const stored = getStoredCustomCss();
    setCustomCssEnabled(stored.enabled);
    setCustomCssDraft(stored.css);
    setCustomCssSaved(false);
  }, [tab]);

  useEffect(() => {
    const sync = (event: Event) => {
      const detail = (event as CustomEvent<{ enabled: boolean; css: string }>)
        .detail;
      if (!detail) return;
      setCustomCssEnabled(detail.enabled);
      setCustomCssDraft(detail.css);
    };
    window.addEventListener(CUSTOM_CSS_EVENT, sync);
    return () => window.removeEventListener(CUSTOM_CSS_EVENT, sync);
  }, []);

  useEffect(() => {
    if (tab === "import") setImportVisited(true);
    if (tab === "account") setAccountVisited(true);
    if (tab === "ai") setAiVisited(true);
    if (tab === "voice") setVoiceVisited(true);
  }, [tab]);

  const selectTab = (next: SettingsTab) => {
    startTransition(() => setTab(next));
  };

  useEffect(() => {
    if (!focusSync) return;
    selectTab("account");
    onFocusSyncHandled?.();
  }, [focusSync, onFocusSyncHandled]);

  useEffect(() => {
    if (!focusImport) return;
    selectTab("import");
    onFocusImportHandled?.();
  }, [focusImport, onFocusImportHandled]);

  useEffect(() => {
    if (!focusAi) return;
    selectTab("ai");
    onFocusAiHandled?.();
  }, [focusAi, onFocusAiHandled]);

  const visibleTabs = TABS.filter(
    (item) => !(item.id === "voice" && isMobileRuntime()),
  );

  const [query, setQuery] = useState("");
  const searching = query.trim().length > 0;
  const results = searching ? searchSettings(query, { mobile: isMobileRuntime() }) : [];
  const tabLabel = (id: SettingsTab) => TABS.find((item) => item.id === id)?.label ?? id;

  const openResult = (entry: SettingsEntry) => {
    setQuery("");
    selectTab(entry.tab);
    const row = entry.row;
    // The tab renders in a transition, so wait for the row to appear.
    let frames = 0;
    const reveal = () => {
      const target = row
        ? [...document.querySelectorAll<HTMLElement>("[data-setting-row]")].find(
            (el) => el.dataset.settingRow === row && el.getClientRects().length > 0,
          )
        : null;
      if (!target) {
        if (row && frames++ < 30) requestAnimationFrame(reveal);
        else contentScrollRef.current?.scrollTo({ top: 0 });
        return;
      }
      target.scrollIntoView({ block: "start", behavior: "smooth" });
      const tint = getComputedStyle(document.documentElement)
        .getPropertyValue("--accent-muted")
        .trim();
      target.animate?.(
        [{ backgroundColor: tint || "transparent" }, { backgroundColor: "transparent" }],
        { duration: 1600, easing: "ease-out" },
      );
    };
    requestAnimationFrame(reveal);
  };

  return (
    <div
      className="flex min-h-0 flex-1 flex-col overflow-hidden"
      style={{ background: "var(--bg-base)" }}
    >
      <div
        ref={contentScrollRef}
        className="settings-shell min-h-0 flex-1 overflow-y-auto overscroll-contain"
      >
        <div className="mx-auto w-full max-w-5xl">
        <div className="mb-6 flex flex-col gap-3 sm:flex-row sm:items-end sm:justify-between">
          <h2
            className="text-2xl font-semibold tracking-tight sm:text-3xl"
            style={{
              color: "var(--text)",
              fontFamily: "var(--font-display, inherit)",
            }}
          >
            Settings
          </h2>
          <div className="relative w-full sm:w-72">
            <Search
              size={15}
              className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2"
              style={{ color: "var(--text-muted)" }}
            />
            <input
              type="search"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && results[0]) {
                  e.preventDefault();
                  openResult(results[0]);
                }
                if (e.key === "Escape") setQuery("");
              }}
              placeholder="Search settings"
              aria-label="Search settings"
              className="transition-ui w-full rounded-lg border py-2 pl-9 pr-8 text-sm outline-none focus:border-[var(--accent)] [&::-webkit-search-cancel-button]:hidden"
              style={{
                background: "var(--bg-input)",
                borderColor: "var(--border-subtle)",
                color: "var(--text)",
              }}
            />
            {searching && (
              <button
                type="button"
                onClick={() => setQuery("")}
                aria-label="Clear search"
                className="hover-subtle absolute right-1.5 top-1/2 flex h-6 w-6 -translate-y-1/2 items-center justify-center rounded-md"
                style={{ color: "var(--text-muted)" }}
              >
                <X size={14} />
              </button>
            )}
          </div>
        </div>

        {searching && (
          <section aria-label="Search results" className="mb-6">
            {results.length === 0 ? (
              <p className="py-10 text-center text-sm" style={{ color: "var(--text-muted)" }}>
                No setting matches “{query.trim()}”.
              </p>
            ) : (
              <ul
                className="overflow-hidden rounded-xl border"
                style={{ borderColor: "var(--border-subtle)", background: "var(--bg-panel)" }}
              >
                {results.map((entry, index) => (
                  <li
                    key={`${entry.tab}:${entry.title}`}
                    style={index > 0 ? { borderTop: "1px solid var(--border-subtle)" } : undefined}
                  >
                    <button
                      type="button"
                      onClick={() => openResult(entry)}
                      className="hover-subtle transition-ui flex w-full min-w-0 items-center gap-4 px-4 py-3 text-left"
                    >
                      <span className="min-w-0 flex-1">
                        <span
                          className="block truncate text-sm font-medium"
                          style={{ color: "var(--text)" }}
                        >
                          {entry.title}
                        </span>
                        <span
                          className="block truncate text-xs"
                          style={{ color: "var(--text-muted)" }}
                        >
                          {entry.description}
                        </span>
                      </span>
                      <span className="shrink-0 text-xs" style={{ color: "var(--text-muted)" }}>
                        {tabLabel(entry.tab)}
                      </span>
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        )}

        <div
          className={`flex-col gap-5 md:flex-row md:items-start md:gap-10 ${searching ? "hidden" : "flex"}`}
        >
        <div
          className="settings-tabs flex gap-1 overflow-x-auto pb-1 md:sticky md:top-0 md:w-44 md:shrink-0 md:flex-col md:overflow-visible md:pb-0"
          role="tablist"
          aria-label="Settings sections"
        >
          {visibleTabs.map((item) => {
            const active = tab === item.id;
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={active}
                onClick={() => selectTab(item.id)}
                className={`transition-ui shrink-0 rounded-lg px-3 py-2 text-left text-sm font-medium ${
                  active ? "" : "hover-subtle"
                }`}
                style={{
                  background: active ? "var(--nav-active)" : "transparent",
                  color: active ? "var(--text)" : "var(--text-muted)",
                }}
              >
                {item.label}
              </button>
            );
          })}
        </div>

        <div className="min-w-0 flex-1">
          <div>
            {tab === "appearance" && (
              <>
                <PanelHeader
                  title="Appearance"
                  description="Theme, icons, desktop, and optional custom CSS."
                />
                {!isMobileRuntime() && desktopPrefs && (
                  <SettingRow
                    label="Desktop"
                    description="What happens when you close the main window."
                  >
                    <div className="space-y-2">
                      <SettingToggle
                        label="Close to system tray"
                        description="Hide Azalea in the tray instead of quitting. Open it again from the tray icon, or Quit Azalea there."
                        checked={desktopPrefs.preferences.closeToTray}
                        onChange={(closeToTray) => {
                          void setDesktopPrefs({ ...desktopPrefs.preferences, closeToTray })
                            .then(setDesktopPrefsState)
                            .catch(() => undefined);
                        }}
                      />
                      {!desktopPrefs.trayAvailable && (
                        <p
                          className="text-xs"
                          style={{ color: "var(--text-muted)" }}
                        >
                          The system tray is unavailable in this desktop
                          session. Closing the window will quit Azalea.
                        </p>
                      )}
                    </div>
                  </SettingRow>
                )}
                <SettingRow
                  label="Home"
                  description="The start page with recent hosts, quick connect and workspaces."
                >
                  <SettingToggle
                    label="Show Home"
                    description="When off, Azalea opens on Hosts and Home is removed from the navigation. Workspaces move to the bottom of Hosts."
                    checked={showHome}
                    onChange={(on) => {
                      setStoredShowHome(on);
                      setShowHome(on);
                    }}
                  />
                </SettingRow>
                {!isMobileRuntime() && (
                  <SettingRow
                    label="Layout"
                    description="How navigation and hosts are arranged on desktop. Phones always use the bottom bar."
                  >
                    <div
                      className="grid gap-3 sm:grid-cols-3"
                      role="radiogroup"
                      aria-label="Layout"
                    >
                      {layouts.map((l) => {
                        const selected = layout === l.id;
                        return (
                          <button
                            key={l.id}
                            type="button"
                            role="radio"
                            aria-checked={selected}
                            onClick={() => onLayoutChange(l.id)}
                            className="hover-subtle transition-ui overflow-hidden rounded-xl border text-left"
                            style={{
                              background: selected ? "var(--accent-muted)" : "var(--bg-card)",
                              borderColor: selected ? "var(--accent)" : "var(--border-subtle)",
                            }}
                          >
                            <LayoutPreview id={l.id} />
                            <div className="px-3 py-2.5">
                              <div className="text-sm font-medium" style={{ color: "var(--text)" }}>
                                {l.name}
                              </div>
                              <div
                                className="mt-0.5 text-xs"
                                style={{ color: "var(--text-muted)" }}
                              >
                                {l.description}
                              </div>
                            </div>
                          </button>
                        );
                      })}
                    </div>
                  </SettingRow>
                )}
                <SettingRow
                  label="Theme"
                  description="Color scheme for the whole UI."
                >
                  <div className="grid grid-cols-2 gap-3 sm:grid-cols-3 xl:grid-cols-4">
                    {themes.map((t) => {
                      const selected = theme === t.id;
                      return (
                        <button
                          key={t.id}
                          type="button"
                          onClick={() => onThemeChange(t.id)}
                          className="hover-subtle transition-ui overflow-hidden rounded-2xl border text-left"
                          style={{
                            background: selected
                              ? "var(--accent-muted)"
                              : "var(--bg-card)",
                            borderColor: selected
                              ? "var(--accent)"
                              : "var(--border-subtle)",
                          }}
                        >
                          <div
                            className="relative h-16 w-full sm:h-[4.25rem]"
                            style={{
                              background: t.preview,
                            }}
                          >
                            {t.experimental && (
                              <span
                                className="absolute left-2 top-2 rounded-md px-1.5 py-0.5 text-[10px] font-medium"
                                style={{
                                  background:
                                    "color-mix(in srgb, var(--bg-base) 75%, transparent)",
                                  color: "var(--text)",
                                }}
                              >
                                Experimental
                              </span>
                            )}
                            {selected && (
                              <span
                                className="absolute right-2 top-2 rounded-md px-1.5 py-0.5 text-[10px] font-medium"
                                style={{
                                  background:
                                    "color-mix(in srgb, var(--bg-base) 75%, transparent)",
                                  color: "var(--text)",
                                }}
                              >
                                Active
                              </span>
                            )}
                          </div>
                          <div
                            className="px-3 py-2.5 text-sm font-medium"
                            style={{ color: "var(--text)" }}
                          >
                            {t.name}
                          </div>
                        </button>
                      );
                    })}
                  </div>
                </SettingRow>

                <SettingRow
                  label="Icons"
                  description="Hugeicons by default. Pixel Icons is experimental."
                >
                  <div className="grid gap-3 sm:grid-cols-2">
                    {iconPacks.map((pack) => {
                      const selected = iconPack === pack.id;
                      const Preview =
                        pack.id === "pixelart" ? pixelartPack : hugeiconsPack;
                      return (
                        <button
                          key={pack.id}
                          type="button"
                          onClick={() => changeIconPack(pack.id as IconPackId)}
                          className="hover-subtle transition-ui rounded-xl border px-3.5 py-3.5 text-left"
                          style={{
                            background: selected
                              ? "var(--accent-muted)"
                              : "var(--bg-card)",
                            borderColor: selected
                              ? "var(--accent)"
                              : "var(--border-subtle)",
                          }}
                        >
                          <div
                            className="mb-2.5 flex items-center gap-2.5"
                            style={{ color: "var(--text)" }}
                          >
                            <Preview.Home size={18} />
                            <Preview.Server size={18} />
                            <Preview.KeyRound size={18} />
                            <Preview.Settings size={18} />
                          </div>
                          <div
                            className="text-sm font-medium"
                            style={{ color: "var(--text)" }}
                          >
                            {pack.name}
                          </div>
                          <div
                            className="mt-1 text-xs"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {pack.description}
                          </div>
                        </button>
                      );
                    })}
                  </div>
                </SettingRow>

                <SettingRow
                  label="Custom CSS"
                  description="Extra CSS on the active theme. You can override variables such as --bg-base and --accent."
                >
                  <div className="grid gap-3">
                    <SettingToggle
                      label="Enable custom CSS"
                      description="Applies the CSS below. Edit, then Apply CSS to save."
                      checked={customCssEnabled}
                      onChange={(checked) => {
                        setCustomCssEnabled(checked);
                        setCustomCssEnabledFlag(checked);
                        setCustomCssSaved(false);
                      }}
                    />
                    <textarea
                      value={customCssDraft}
                      onChange={(e) => {
                        setCustomCssDraft(e.target.value);
                        setCustomCssSaved(false);
                      }}
                      spellCheck={false}
                      placeholder={CUSTOM_CSS_PLACEHOLDER}
                      rows={12}
                      className="select-text w-full resize-y rounded-xl border px-3.5 py-3 font-mono text-xs leading-relaxed outline-none"
                      style={{
                        background: "var(--bg-input)",
                        borderColor: "var(--border-subtle)",
                        color: "var(--text)",
                        minHeight: "12rem",
                      }}
                    />
                    <div className="flex flex-wrap items-center gap-2">
                      <Button
                        type="button"
                        onClick={() => {
                          setStoredCustomCss({
                            enabled: customCssEnabled,
                            css: customCssDraft,
                          });
                          setCustomCssSaved(true);
                        }}
                      >
                        Apply CSS
                      </Button>
                      <Button
                        type="button"
                        variant="ghost"
                        onClick={() => {
                          clearCustomCss();
                          setCustomCssDraft("");
                          setCustomCssEnabled(false);
                          setCustomCssSaved(false);
                        }}
                      >
                        Clear
                      </Button>
                      {customCssSaved ? (
                        <span
                          className="text-xs"
                          style={{ color: "var(--text-muted)" }}
                        >
                          Applied
                        </span>
                      ) : null}
                    </div>
                  </div>
                </SettingRow>
              </>
            )}

            {tab === "connect" && (
              <>
                <PanelHeader
                  title="Connect experience"
                  description="What you see while an SSH session starts."
                />
                <SettingRow
                  label="Session open"
                  description="Animated connect screen, or go straight to the terminal."
                >
                  <div className="grid gap-3">
                    {connectScreenOptions.map((opt) => {
                      const selected = connectScreen === opt.id;
                      return (
                        <button
                          key={opt.id}
                          type="button"
                          onClick={() => onConnectScreenChange(opt.id)}
                          className="hover-subtle transition-ui rounded-xl border px-3.5 py-3.5 text-left"
                          style={{
                            background: selected
                              ? "var(--accent-muted)"
                              : "var(--bg-card)",
                            borderColor: selected
                              ? "var(--accent)"
                              : "var(--border-subtle)",
                          }}
                        >
                          <div
                            className="text-sm font-medium"
                            style={{ color: "var(--text)" }}
                          >
                            {opt.label}
                          </div>
                          <div
                            className="mt-1.5 text-xs leading-relaxed"
                            style={{ color: "var(--text-muted)" }}
                          >
                            {opt.description}
                          </div>
                        </button>
                      );
                    })}
                  </div>
                </SettingRow>
                <SettingRow
                  label="Online status"
                  description="A dot on Home and Hosts shows which servers answer on their SSH port."
                >
                  <SettingToggle
                    label="Check if hosts are online"
                    description="While Home or Hosts is open, Azalea opens a plain TCP connection to each SSH port every two minutes. No login is attempted, but the server logs each check, and very strict fail2ban rules may count them."
                    checked={hostStatus}
                    onChange={(on) => {
                      setStoredHostStatus(on);
                      setHostStatus(on);
                    }}
                  />
                </SettingRow>
              </>
            )}

            {tab === "terminal" && (
              <>
                <PanelHeader
                  title="Terminal"
                  description="Clipboard, font size, and batch command limits."
                />
                <SettingRow label="Clipboard">
                  <div className="space-y-2">
                    <SettingToggle
                      label="Select to copy"
                      description="Copies selected text to the clipboard."
                      checked={terminalSettings.selectToCopy}
                      onChange={(v) =>
                        onTerminalSettingsChange({ selectToCopy: v })
                      }
                    />
                    <SettingToggle
                      label="Right-click to paste"
                      description="Pastes from the clipboard on right-click."
                      checked={terminalSettings.rightClickToPaste}
                      onChange={(v) =>
                        onTerminalSettingsChange({ rightClickToPaste: v })
                      }
                    />
                  </div>
                </SettingRow>
                <SettingRow
                  label="Font size"
                  description="Terminal text size in pixels."
                >
                  <Slider
                    min={12}
                    max={26}
                    step={1}
                    value={terminalSettings.fontSize}
                    formatValue={(v) => `${v}px`}
                    onChange={(fontSize) =>
                      onTerminalSettingsChange({
                        fontSize: clampFontSize(fontSize),
                      })
                    }
                  />
                </SettingRow>
                <SettingRow label="Batch commands" description="Defaults for commands sent to multiple hosts.">
                  <BatchSettingsSection />
                </SettingRow>
              </>
            )}

            {(tab === "account" || accountVisited) && (
              <div
                className={tab === "account" ? undefined : "hidden"}
                aria-hidden={tab !== "account"}
              >
                <PanelHeader
                  title="Account"
                  description={
                    accountKind === "offline"
                      ? "Local profile. Hosts and keys stay on this device."
                      : accountKind === "selfhost"
                        ? "Your instance, vault status, and master passphrase."
                        : accountKind === "gdrive" ||
                            accountKind === "onedrive" ||
                            accountKind === "dropbox"
                          ? "Personal cloud vault. Master passphrase stays on this device."
                          : "Sign-in and encrypted vault sync."
                  }
                />
                <SyncSection
                  embedded
                  status={syncStatus}
                  onStatusChange={onSyncStatusChange}
                  getSettings={syncGetSettings}
                  onVaultApplied={onSyncVaultApplied}
                  onDataRefresh={onSyncDataRefresh}
                  accountKind={accountKind}
                  account={activeAccount}
                />
              </div>
            )}

            {(tab === "import" || importVisited) && (
              <div
                className={tab === "import" ? undefined : "hidden"}
                aria-hidden={tab !== "import"}
              >
                <PanelHeader
                  title="Import"
                  description="Import from ~/.ssh, restore an Azalea backup or config file, or share your hosts with VS Code."
                />
                <ImportSection
                  busy={backupBusy}
                  onImportBackup={onImportBackup}
                  onImportBackupReplace={onImportBackupReplace}
                  onDataChanged={onImportDataRefresh ?? (async () => undefined)}
                />
                {!isMobileRuntime() && (
                  <div className="mt-6">
                    <SshConfigExportSection />
                  </div>
                )}
              </div>
            )}

            {tab === "backup" && (
              <>
                <PanelHeader
                  title="Backup & restore"
                  description="Exports hosts, keys, passwords, groups, and settings as an unencrypted archive. Store it somewhere safe."
                />
                <SettingRow label="Local backup">
                  <div className="space-y-2">
                    <Button
                      className="w-full"
                      disabled={backupBusy}
                      onClick={onExportBackup}
                    >
                      <Download size={16} />
                      Export Azalea backup
                    </Button>
                    <p
                      className="text-xs"
                      style={{ color: "var(--text-muted)" }}
                    >
                      Import a backup or OpenSSH files from the Import tab.
                    </p>
                  </div>
                </SettingRow>
              </>
            )}

            {(tab === "ai" || aiVisited) && (
              <div
                className={tab === "ai" ? undefined : "hidden"}
                aria-hidden={tab !== "ai"}
              >
                <PanelHeader
                  title="AI"
                  description="Your API keys, your provider. Off by default."
                />
                <SettingRow
                  label="Terminal AI"
                  description="Ask and Agent in the active terminal session."
                >
                  <AiSettingsSection />
                </SettingRow>
                {!isMobileRuntime() && (
                  <SettingRow
                    label="AI tools (MCP)"
                    description="Let an AI tool on this computer connect to your hosts and keys."
                  >
                    <McpSettingsSection />
                  </SettingRow>
                )}
              </div>
            )}

            {(tab === "voice" || voiceVisited) && (
              <div
                className={tab === "voice" ? undefined : "hidden"}
                aria-hidden={tab !== "voice"}
              >
                <PanelHeader
                  title="Voice assistant"
                  description="Local speech recognition and spoken replies. Off by default."
                />
                <SettingRow label="Setup">
                  <VoiceSettingsSection />
                </SettingRow>
              </div>
            )}

            {tab === "privacy" && (
              <>
                <PanelHeader
                  title="Privacy"
                  description="Asked once at startup. You can change these anytime."
                />
                <SettingRow label="Diagnostics">
                  <div className="space-y-2">
                    <SettingToggle
                      label="Share anonymous usage & crash reports"
                      description="Daily install ping and crash reports. No hostnames, emails, keys, or commands."
                      checked={telemetryOn}
                      onChange={(on) => {
                        setTelemetryEnabled(on);
                        setTelemetryOn(on);
                      }}
                    />
                  </div>
                </SettingRow>
                <SettingRow label="Hosts">
                  <div className="space-y-2">
                    <SettingToggle
                      label="Hide addresses on host cards"
                      description="Home and Hosts show the username only. Hostname and IP stay in Edit and connect."
                      checked={hideHostAddresses}
                      onChange={(on) => {
                        setStoredHideHostAddresses(on);
                        setHideHostAddresses(on);
                        window.dispatchEvent(
                          new Event("azalea-hide-host-addresses"),
                        );
                      }}
                    />
                  </div>
                </SettingRow>
                <SettingRow
                  label="Activity log"
                  description="The Logs page lists connections, commands and file changes. It stays on this device, is never synced and is kept for 90 days."
                >
                  <SettingToggle
                    label="Record typed commands"
                    description="Saves each command you type once the shell shows it. Input that is not shown on screen, like passwords at a sudo prompt, is never recorded."
                    checked={logTyped}
                    onChange={(on) => {
                      setStoredLogTyped(on);
                      setLogTyped(on);
                    }}
                  />
                </SettingRow>
                {!isMobileRuntime() && desktopPrefs?.discord && (
                  <SettingRow
                    label="Discord"
                    description="Rich Presence on your Discord profile. Host names, addresses, usernames and commands are never shared."
                  >
                    <div
                      className="grid gap-3 sm:grid-cols-3"
                      role="radiogroup"
                      aria-label="Discord Rich Presence"
                    >
                      {discordPresenceOptions.map((opt) => {
                        const selected = discordMode === opt.id;
                        const configured = desktopPrefs.discord?.configured ?? false;
                        return (
                          <button
                            key={opt.id}
                            type="button"
                            role="radio"
                            aria-checked={selected}
                            disabled={!configured && opt.id !== "off"}
                            onClick={() => {
                              void setDesktopPrefs({
                                ...desktopPrefs.preferences,
                                discordPresence: opt.id,
                              })
                                .then(setDesktopPrefsState)
                                .catch(() => undefined);
                            }}
                            className="hover-subtle transition-ui rounded-xl border px-3.5 py-3 text-left disabled:cursor-not-allowed disabled:opacity-50"
                            style={{
                              background: selected ? "var(--accent-muted)" : "var(--bg-card)",
                              borderColor: selected ? "var(--accent)" : "var(--border-subtle)",
                            }}
                          >
                            <div className="text-sm font-medium" style={{ color: "var(--text)" }}>
                              {opt.label}
                            </div>
                            <div
                              className="mt-1 text-xs leading-relaxed"
                              style={{ color: "var(--text-muted)" }}
                            >
                              {opt.description}
                            </div>
                          </button>
                        );
                      })}
                    </div>
                    {(!desktopPrefs.discord.configured || discordMode !== "off") && (
                      <p className="mt-2 text-xs" role="status" style={{ color: "var(--text-muted)" }}>
                        {!desktopPrefs.discord.configured
                          ? "Not available in this build: it was compiled without a Discord application ID."
                          : desktopPrefs.discord.connected
                            ? "Connected to Discord."
                            : "Waiting for Discord. Open the Discord desktop app and Azalea connects within 15 seconds."}
                      </p>
                    )}
                  </SettingRow>
                )}
              </>
            )}

            {tab === "about" && (
              <>
                <PanelHeader
                  title="About"
                  description="Version and updates."
                />
                <SettingRow label="Application">
                  <div
                    className="rounded-xl border px-3.5 py-3"
                    style={{
                      background: "var(--bg-card)",
                      borderColor: "var(--border-subtle)",
                    }}
                  >
                    <div
                      className="text-sm font-medium"
                      style={{ color: "var(--text)" }}
                    >
                      Azalea
                    </div>
                    <div
                      className="mt-1 text-xs tabular-nums"
                      style={{ color: "var(--text-secondary)" }}
                    >
                      Version {appVersion}
                      <span style={{ color: "var(--text-muted)" }}> · </span>
                      Build {__AZALEA_BUILD__}
                    </div>
                    <div
                      className="mt-0.5 text-xs"
                      style={{ color: "var(--text-muted)" }}
                    >
                      RexSystems
                    </div>
                  </div>
                </SettingRow>
                <SettingRow
                  label="Updates"
                  description="Check for and install the latest desktop release."
                >
                  <UpdateSection embedded />
                </SettingRow>
              </>
            )}
          </div>
        </div>
        </div>
        </div>
      </div>
    </div>
  );
}
