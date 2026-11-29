import { memo, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { readText as readClipboardText } from "@tauri-apps/plugin-clipboard-manager";
import { openUrl } from "@tauri-apps/plugin-opener";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { WebLinksAddon } from "@xterm/addon-web-links";
import { Terminal as XTerm } from "@xterm/xterm";
import { ChevronDown, ChevronUp, X } from "./icons";
import "@xterm/xterm/css/xterm.css";
import { copyText } from "../lib/clipboard";
import type { TerminalSettings } from "../lib/settings";
import { isTerminalLinkSafe, normalizeTerminalLink } from "../lib/terminalLinks";
import * as api from "../lib/api";

const SEARCH_DECORATIONS = {
  // SearchAddon requires opaque #RRGGBB (no alpha) for match backgrounds.
  matchBackground: "#5b3a7a",
  activeMatchBackground: "#a16207",
  matchOverviewRuler: "#a855f7",
  activeMatchColorOverviewRuler: "#facc15",
  matchBorder: "#c084fc",
  activeMatchBorder: "#fde047",
};

// Nerd/Powerline families first so starship/p10k PUA icons render when installed
// (common on Linux). Unpatched monospace follows; missing names are skipped.
const TERMINAL_FONT_FAMILY = [
  "JetBrainsMono Nerd Font",
  "JetBrainsMono NF",
  "MesloLGS NF",
  "MesloLGS Nerd Font",
  "Hack Nerd Font",
  "CaskaydiaCove Nerd Font",
  "Cascadia Code NF",
  "FiraCode Nerd Font",
  "Symbols Nerd Font Mono",
  "JetBrains Mono",
  "Cascadia Mono",
  "Fira Code",
  "monospace",
]
  .map((name) => (name.includes(" ") ? `"${name}"` : name))
  .join(", ");

interface TerminalProps {
  sessionId: string;
  active: boolean;
  settings: TerminalSettings;
  bootstrapLocal?: boolean;
  /** Soft-keyboard helper keys for touch (Ctrl+C, Esc, arrows, …). */
  showMobileKeys?: boolean;
  onResize: (sessionId: string, cols: number, rows: number) => void;
  onStatusChange?: (status: string, error?: string) => void;
}

const MOBILE_KEY_BUTTONS: { label: string; data: string; title: string }[] = [
  { label: "Ctrl+C", data: "\x03", title: "Interrupt (Ctrl+C)" },
  { label: "Ctrl+D", data: "\x04", title: "EOF (Ctrl+D)" },
  { label: "Ctrl+Z", data: "\x1a", title: "Suspend (Ctrl+Z)" },
  { label: "Esc", data: "\x1b", title: "Escape" },
  { label: "Tab", data: "\t", title: "Tab" },
  { label: "↑", data: "\x1b[A", title: "Up" },
  { label: "↓", data: "\x1b[B", title: "Down" },
  { label: "←", data: "\x1b[D", title: "Left" },
  { label: "→", data: "\x1b[C", title: "Right" },
];

function encodeBytes(data: Uint8Array): string {
  let binary = "";
  for (const byte of data) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary);
}

function decodeBase64(data: string): Uint8Array {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

function prepareTextForTerminal(text: string): string {
  return text.replace(/\r?\n/g, "\r");
}

async function readClipboardTextForPaste(): Promise<string> {
  try {
    const text = await readClipboardText();
    if (text) return text;
  } catch {
    // fall through
  }

  try {
    return await navigator.clipboard.readText();
  } catch {
    return "";
  }
}

async function pasteFromClipboard(term: XTerm, sessionId: string) {
  term.focus();

  const text = await readClipboardTextForPaste();
  if (!text) return;

  try {
    term.paste(text);
  } catch {
    const prepared = prepareTextForTerminal(text);
    await api
      .writeTerminal(sessionId, encodeBytes(new TextEncoder().encode(prepared)))
      .catch(() => undefined);
  }
}

/** Overlay scrollbar: native webkit thumbs stick in Tauri/WebView after click. */
function bindOverlayScrollbar(container: HTMLElement, term: XTerm): () => void {
  const track = document.createElement("div");
  track.className = "terminal-scroll";
  track.dataset.visible = "false";
  const thumb = document.createElement("div");
  thumb.className = "terminal-scroll-thumb";
  track.appendChild(thumb);
  if (getComputedStyle(container).position === "static") {
    container.style.position = "relative";
  }
  container.appendChild(track);

  let viewport: HTMLElement | null = null;
  let dragging = false;
  let dragOffsetY = 0;
  let raf = 0;

  const findViewport = () => {
    if (viewport?.isConnected) return viewport;
    const el = container.querySelector(".xterm-viewport");
    viewport = el instanceof HTMLElement ? el : null;
    return viewport;
  };

  const sync = () => {
    const vp = findViewport();
    if (!vp) {
      track.dataset.visible = "false";
      return;
    }
    const { scrollTop, scrollHeight, clientHeight } = vp;
    if (scrollHeight <= clientHeight + 1) {
      track.dataset.visible = "false";
      return;
    }
    track.dataset.visible = "true";
    const trackH = track.clientHeight || 1;
    const thumbH = Math.max(24, (clientHeight / scrollHeight) * trackH);
    const maxTop = Math.max(0, trackH - thumbH);
    const top = maxTop === 0 ? 0 : (scrollTop / Math.max(1, scrollHeight - clientHeight)) * maxTop;
    thumb.style.height = `${thumbH}px`;
    thumb.style.transform = `translateY(${top}px)`;
  };

  const scheduleSync = () => {
    if (raf) return;
    raf = requestAnimationFrame(() => {
      raf = 0;
      sync();
    });
  };

  const onScroll = () => {
    if (!dragging) scheduleSync();
  };

  const attachViewport = () => {
    const vp = findViewport();
    if (!vp || vp.dataset.azaleaScrollBound === "1") return;
    vp.dataset.azaleaScrollBound = "1";
    vp.addEventListener("scroll", onScroll, { passive: true });
    scheduleSync();
  };

  const scrollFromClientY = (clientY: number, grabOffset: number) => {
    const vp = findViewport();
    if (!vp) return;
    const trackRect = track.getBoundingClientRect();
    const thumbH = thumb.offsetHeight;
    const maxTop = Math.max(0, trackRect.height - thumbH);
    const y = clientY - trackRect.top - grabOffset;
    const clamped = Math.min(maxTop, Math.max(0, y));
    const maxScroll = Math.max(0, vp.scrollHeight - vp.clientHeight);
    vp.scrollTop = maxTop === 0 ? 0 : (clamped / maxTop) * maxScroll;
    thumb.style.transform = `translateY(${clamped}px)`;
  };

  const onPointerDown = (e: PointerEvent) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    dragging = true;
    track.dataset.dragging = "true";
    thumb.setPointerCapture(e.pointerId);
    dragOffsetY = e.clientY - thumb.getBoundingClientRect().top;
  };

  const onPointerMove = (e: PointerEvent) => {
    if (!dragging) return;
    e.preventDefault();
    scrollFromClientY(e.clientY, dragOffsetY);
  };

  const endDrag = (e: PointerEvent) => {
    if (!dragging) return;
    dragging = false;
    track.dataset.dragging = "false";
    try {
      if (thumb.hasPointerCapture(e.pointerId)) {
        thumb.releasePointerCapture(e.pointerId);
      }
    } catch {
      // already released
    }
    scheduleSync();
  };

  const onTrackPointerDown = (e: PointerEvent) => {
    if (e.button !== 0 || e.target === thumb) return;
    e.preventDefault();
    e.stopPropagation();
    const thumbH = thumb.offsetHeight;
    scrollFromClientY(e.clientY, thumbH / 2);
    dragging = true;
    track.dataset.dragging = "true";
    thumb.setPointerCapture(e.pointerId);
    dragOffsetY = thumbH / 2;
  };

  thumb.addEventListener("pointerdown", onPointerDown);
  thumb.addEventListener("pointermove", onPointerMove);
  thumb.addEventListener("pointerup", endDrag);
  thumb.addEventListener("pointercancel", endDrag);
  track.addEventListener("pointerdown", onTrackPointerDown);

  const ro = new ResizeObserver(scheduleSync);
  ro.observe(container);

  const mo = new MutationObserver(attachViewport);
  mo.observe(container, { childList: true, subtree: true });
  attachViewport();

  const renderDisposable = term.onRender(() => scheduleSync());
  const scrollDisposable = term.onScroll(() => scheduleSync());

  return () => {
    if (raf) cancelAnimationFrame(raf);
    renderDisposable.dispose();
    scrollDisposable.dispose();
    mo.disconnect();
    ro.disconnect();
    if (viewport) {
      viewport.removeEventListener("scroll", onScroll);
      delete viewport.dataset.azaleaScrollBound;
    }
    thumb.removeEventListener("pointerdown", onPointerDown);
    thumb.removeEventListener("pointermove", onPointerMove);
    thumb.removeEventListener("pointerup", endDrag);
    thumb.removeEventListener("pointercancel", endDrag);
    track.removeEventListener("pointerdown", onTrackPointerDown);
    track.remove();
  };
}

function bindRightClickPaste(
  term: XTerm,
  container: HTMLElement,
  sessionId: string,
  getSettings: () => TerminalSettings,
) {
  let lastPasteAt = 0;

  const runPaste = () => {
    const now = Date.now();
    if (now - lastPasteAt < 200) return;
    lastPasteAt = now;
    void pasteFromClipboard(term, sessionId);
  };

  const blockContextMenu = (e: MouseEvent) => {
    if (!getSettings().rightClickToPaste) return;
    e.preventDefault();
    e.stopPropagation();
    e.stopImmediatePropagation();
  };

  const onMouseDown = (e: MouseEvent) => {
    if (!getSettings().rightClickToPaste || e.button !== 2) return;
    e.preventDefault();
    e.stopPropagation();
    runPaste();
  };

  const onContextMenu = (e: MouseEvent) => {
    if (!getSettings().rightClickToPaste) return;
    blockContextMenu(e);
    runPaste();
  };

  const targets = new Set<HTMLElement>([container]);
  if (term.element instanceof HTMLElement) targets.add(term.element);
  const textarea = term.element?.querySelector("textarea");
  if (textarea instanceof HTMLElement) targets.add(textarea);

  for (const target of targets) {
    target.addEventListener("mousedown", onMouseDown, true);
    target.addEventListener("contextmenu", onContextMenu, true);
  }

  return () => {
    for (const target of targets) {
      target.removeEventListener("mousedown", onMouseDown, true);
      target.removeEventListener("contextmenu", onContextMenu, true);
    }
  };
}

function terminalBgColor(): string {
  return (
    getComputedStyle(document.documentElement).getPropertyValue("--terminal-bg").trim() || "#14171d"
  );
}

function xtermPalette() {
  const theme = document.documentElement.dataset.theme ?? "noir";
  if (theme === "noir") {
    return {
      background: terminalBgColor(),
      foreground: "#f5f5f5",
      cursor: "#ffffff",
      selectionBackground: "#ffffff33",
      black: "#0a0a0a",
      red: "#f87171",
      green: "#4ade80",
      yellow: "#facc15",
      blue: "#93c5fd",
      magenta: "#d8b4fe",
      cyan: "#67e8f9",
      white: "#f5f5f5",
      brightBlack: "#737373",
      brightRed: "#fca5a5",
      brightGreen: "#86efac",
      brightYellow: "#fde047",
      brightBlue: "#bfdbfe",
      brightMagenta: "#e9d5ff",
      brightCyan: "#a5f3fc",
      brightWhite: "#ffffff",
    };
  }

  if (theme === "dark") {
    return {
      background: terminalBgColor(),
      foreground: "#f5f5f7",
      cursor: "#0a84ff",
      selectionBackground: "#0a84ff40",
      black: "#1c1c1e",
      red: "#ff453a",
      green: "#30d158",
      yellow: "#ffd60a",
      blue: "#0a84ff",
      magenta: "#bf5af2",
      cyan: "#64d2ff",
      white: "#f5f5f7",
      brightBlack: "#8e8e93",
      brightRed: "#ff6961",
      brightGreen: "#63e67b",
      brightYellow: "#ffde3a",
      brightBlue: "#409cff",
      brightMagenta: "#d48fff",
      brightCyan: "#8adfff",
      brightWhite: "#ffffff",
    };
  }

  if (theme === "ember") {
    return {
      background: terminalBgColor(),
      foreground: "#faf3eb",
      cursor: "#e8913a",
      selectionBackground: "#e8913a40",
      black: "#1c1411",
      red: "#f87171",
      green: "#86efac",
      yellow: "#fbbf24",
      blue: "#93c5fd",
      magenta: "#f0abfc",
      cyan: "#67e8f9",
      white: "#faf3eb",
      brightBlack: "#9a7b66",
      brightRed: "#fca5a5",
      brightGreen: "#bbf7d0",
      brightYellow: "#fde68a",
      brightBlue: "#bfdbfe",
      brightMagenta: "#f5d0fe",
      brightCyan: "#a5f3fc",
      brightWhite: "#ffffff",
    };
  }

  if (theme === "forest") {
    return {
      background: terminalBgColor(),
      foreground: "#ecfdf3",
      cursor: "#22c55e",
      selectionBackground: "#22c55e40",
      black: "#121a15",
      red: "#f87171",
      green: "#4ade80",
      yellow: "#facc15",
      blue: "#93c5fd",
      magenta: "#c084fc",
      cyan: "#2dd4bf",
      white: "#ecfdf3",
      brightBlack: "#6b9b7c",
      brightRed: "#fca5a5",
      brightGreen: "#86efac",
      brightYellow: "#fde047",
      brightBlue: "#bfdbfe",
      brightMagenta: "#d8b4fe",
      brightCyan: "#5eead4",
      brightWhite: "#ffffff",
    };
  }

  if (theme === "rose") {
    return {
      background: terminalBgColor(),
      foreground: "#fff1f5",
      cursor: "#fb7185",
      selectionBackground: "#fb718540",
      black: "#1c1014",
      red: "#fb7185",
      green: "#4ade80",
      yellow: "#fbbf24",
      blue: "#93c5fd",
      magenta: "#f472b6",
      cyan: "#67e8f9",
      white: "#fff1f5",
      brightBlack: "#9f6b76",
      brightRed: "#fda4af",
      brightGreen: "#86efac",
      brightYellow: "#fde68a",
      brightBlue: "#bfdbfe",
      brightMagenta: "#f9a8d4",
      brightCyan: "#a5f3fc",
      brightWhite: "#ffffff",
    };
  }

  if (theme === "white") {
    return {
      background: terminalBgColor(),
      foreground: "#000000",
      cursor: "#000000",
      selectionBackground: "#00000022",
      black: "#000000",
      red: "#dc2626",
      green: "#16a34a",
      yellow: "#ca8a04",
      blue: "#2563eb",
      magenta: "#9333ea",
      cyan: "#0891b2",
      white: "#404040",
      brightBlack: "#737373",
      brightRed: "#ef4444",
      brightGreen: "#22c55e",
      brightYellow: "#eab308",
      brightBlue: "#3b82f6",
      brightMagenta: "#a855f7",
      brightCyan: "#06b6d4",
      brightWhite: "#111111",
    };
  }

  if (theme === "snow") {
    return {
      background: terminalBgColor(),
      foreground: "#0b1f3a",
      cursor: "#1d4ed8",
      selectionBackground: "#1d4ed833",
      black: "#0b1f3a",
      red: "#dc2626",
      green: "#15803d",
      yellow: "#a16207",
      blue: "#1d4ed8",
      magenta: "#7e22ce",
      cyan: "#0e7490",
      white: "#35527a",
      brightBlack: "#6b86a8",
      brightRed: "#ef4444",
      brightGreen: "#22c55e",
      brightYellow: "#eab308",
      brightBlue: "#3b82f6",
      brightMagenta: "#a855f7",
      brightCyan: "#06b6d4",
      brightWhite: "#0b1f3a",
    };
  }

  if (theme === "pearl") {
    return {
      background: terminalBgColor(),
      foreground: "#2a1f18",
      cursor: "#0f766e",
      selectionBackground: "#0f766e33",
      black: "#2a1f18",
      red: "#b91c1c",
      green: "#15803d",
      yellow: "#a16207",
      blue: "#1d4ed8",
      magenta: "#9d174d",
      cyan: "#0f766e",
      white: "#6a5346",
      brightBlack: "#9a8172",
      brightRed: "#ef4444",
      brightGreen: "#22c55e",
      brightYellow: "#eab308",
      brightBlue: "#3b82f6",
      brightMagenta: "#db2777",
      brightCyan: "#14b8a6",
      brightWhite: "#2a1f18",
    };
  }

  return {
    background: terminalBgColor(),
    foreground: "#eceef1",
    cursor: "#5b9bf5",
    selectionBackground: "#5b9bf540",
    black: "#1e222a",
    red: "#f87171",
    green: "#4ade80",
    yellow: "#facc15",
    blue: "#60a5fa",
    magenta: "#c084fc",
    cyan: "#22d3ee",
    white: "#eceef1",
    brightBlack: "#6b7280",
    brightRed: "#fca5a5",
    brightGreen: "#86efac",
    brightYellow: "#fde047",
    brightBlue: "#93c5fd",
    brightMagenta: "#d8b4fe",
    brightCyan: "#67e8f9",
    brightWhite: "#ffffff",
  };
}

function syncTerminalFit(term: XTerm, fitAddon: FitAddon) {
  // After dispose (or before open), element is gone — FitAddon would still
  // reach `_renderService.dimensions` and throw when `_renderer` is empty.
  if (!term.element?.parentElement) return;

  const container = term.element.parentElement;
  const rect = container.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return;

  // RenderService.dimensions reads `_renderer.value.dimensions`; skip until
  // the renderer exists (hidden tabs / mid-dispose races on WebKit).
  const renderService = (
    term as unknown as { _core?: { _renderService?: { dimensions?: unknown } } }
  )._core?._renderService;
  if (!renderService?.dimensions) return;

  try {
    fitAddon.fit();
  } catch {
    // xterm not fully initialized yet (hidden container, etc.)
  }
}

async function waitForTerminalLayout(term: XTerm, fitAddon: FitAddon, container: HTMLElement) {
  for (let attempt = 0; attempt < 30; attempt += 1) {
    const rect = container.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      syncTerminalFit(term, fitAddon);
      if (term.cols > 0 && term.rows > 0) return;
    }
    await new Promise<void>((resolve) => {
      requestAnimationFrame(() => resolve());
    });
  }

  syncTerminalFit(term, fitAddon);
}

/**
 * Resize settles this long after the last ResizeObserver tick before we refit
 * and tell the PTY. Every SIGWINCH makes the remote shell (bash/zsh readline,
 * tmux, vim…) redraw; a storm of intermediate sizes while a window or split is
 * dragged means redraws computed for one width land on a terminal already
 * reflowed to another, which leaves stray spaces / half-drawn prompts and can
 * push the cursor line out of view.
 */
const RESIZE_DEBOUNCE_MS = 60;
/** Upper bound so a slow continuous drag still updates periodically. */
const RESIZE_MAX_WAIT_MS = 250;

type PtySize = { cols: number; rows: number };

/**
 * Fit xterm to its container and keep the prompt visible: if the user was
 * scrolled to the bottom before the resize, stay pinned to the bottom after
 * (xterm can otherwise leave the viewport one or more rows short of the
 * cursor line until the next output arrives).
 */
function fitPreservingBottom(term: XTerm, fitAddon: FitAddon) {
  if (!term.element?.parentElement) return;
  const buffer = term.buffer.active;
  const wasAtBottom = buffer.viewportY >= buffer.baseY;
  const prevCols = term.cols;
  const prevRows = term.rows;

  syncTerminalFit(term, fitAddon);

  if (wasAtBottom && (term.cols !== prevCols || term.rows !== prevRows)) {
    term.scrollToBottom();
  }
}

/** Send the current xterm size to the backend PTY, skipping no-op repeats. */
async function pushPtySize(
  term: XTerm,
  sessionId: string,
  lastSent: { current: PtySize },
  force = false,
) {
  const { cols, rows } = term;
  if (cols <= 0 || rows <= 0) return;
  if (!force && lastSent.current.cols === cols && lastSent.current.rows === rows) return;

  lastSent.current = { cols, rows };
  try {
    await api.resizeTerminal(sessionId, cols, rows);
  } catch {
    // Session may have exited / not attached yet; allow a retry next time.
    lastSent.current = { cols: 0, rows: 0 };
  }
}

async function attachBackend(
  term: XTerm,
  fitAddon: FitAddon,
  sessionId: string,
  container: HTMLElement,
  lastSent: { current: PtySize },
) {
  await waitForTerminalLayout(term, fitAddon, container);
  fitPreservingBottom(term, fitAddon);
  // Always (re)send on attach: the backend may have been started or
  // reconnected with a different size than what the UI now shows.
  await pushPtySize(term, sessionId, lastSent, true);
}

function terminalPropsEqual(prev: TerminalProps, next: TerminalProps) {
  return (
    prev.sessionId === next.sessionId &&
    prev.active === next.active &&
    prev.bootstrapLocal === next.bootstrapLocal &&
    prev.showMobileKeys === next.showMobileKeys &&
    prev.settings === next.settings
  );
}

export const TerminalView = memo(function TerminalView({
  sessionId,
  active,
  settings,
  bootstrapLocal = false,
  showMobileKeys = false,
  onStatusChange,
}: TerminalProps) {
  const containerRef = useRef<HTMLDivElement>(null);
  const termRef = useRef<XTerm | null>(null);
  const fitRef = useRef<FitAddon | null>(null);
  const searchRef = useRef<SearchAddon | null>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [searchQuery, setSearchQuery] = useState("");
  const settingsRef = useRef(settings);
  const onStatusChangeRef = useRef(onStatusChange);
  const activeRef = useRef(active);
  const bootstrapLocalRef = useRef(bootstrapLocal);
  const sizedRef = useRef(false);
  const bootstrappedRef = useRef(false);
  const ptySizeRef = useRef<PtySize>({ cols: 0, rows: 0 });

  settingsRef.current = settings;
  onStatusChangeRef.current = onStatusChange;
  activeRef.current = active;
  bootstrapLocalRef.current = bootstrapLocal;

  useEffect(() => {
    if (!containerRef.current) return;
    const container = containerRef.current;

    const term = new XTerm({
      cursorBlink: true,
      scrollback: 8000,
      fontFamily: TERMINAL_FONT_FAMILY,
      fontSize: settingsRef.current.fontSize,
      lineHeight: 1.15,
      letterSpacing: 0,
      allowTransparency: false,
      // SearchAddon uses registerDecoration / markers (xterm proposed API).
      allowProposedApi: true,
      rightClickSelectsWord: !settingsRef.current.rightClickToPaste,
      theme: xtermPalette(),
    });

    const fitAddon = new FitAddon();
    term.loadAddon(fitAddon);
    const searchAddon = new SearchAddon();
    term.loadAddon(searchAddon);
    searchRef.current = searchAddon;
    term.loadAddon(
      new WebLinksAddon((_event, uri) => {
        // Hard-restrict what a remote shell can open in the user's browser via
        // OSC / hyperlinks. Only https:// URLs (and mailto:) reach the opener
        // plugin - never `file://`, `javascript:`, `data:`, `ssh://`, or any
        // other scheme that a hostile shell could weaponize.
        if (!isTerminalLinkSafe(uri)) return;
        void openUrl(normalizeTerminalLink(uri)).catch(() => undefined);
      }),
    );
    term.attachCustomKeyEventHandler((event) => {
      if (event.type !== "keydown") return true;
      const key = event.key.toLowerCase();
      if (event.ctrlKey && !event.shiftKey && key === "f") {
        setSearchOpen(true);
        requestAnimationFrame(() => searchInputRef.current?.focus());
        return false;
      }
      // App-level shortcuts: let them bubble instead of going to the shell.
      if (event.ctrlKey && key === "tab") return false;
      if (event.ctrlKey && event.shiftKey && (key === "w" || key === "t")) return false;
      return true;
    });
    term.open(container);

    termRef.current = term;
    fitRef.current = fitAddon;

    const copySelection = () => {
      if (!settingsRef.current.selectToCopy || !term.hasSelection()) return;
      const text = term.getSelection();
      if (text) void copyText(text);
    };

    // Copy after the selection is finalized. Window-level mouseup matters because
    // releasing outside the terminal (common on long selects) never hits the container.
    let dragSelecting = false;
    const resetDrag = () => {
      dragSelecting = false;
    };
    const onSelectMouseDown = (e: MouseEvent) => {
      if (e.button !== 0) return;
      // Overlay scrollbar / track: never start select-to-copy drag.
      if ((e.target as Element | null)?.closest?.(".terminal-scroll")) return;
      dragSelecting = true;
    };
    const onSelectMouseUp = (e: MouseEvent) => {
      if (e.button !== 0) return;
      if (!dragSelecting) return;
      dragSelecting = false;
      requestAnimationFrame(() => {
        requestAnimationFrame(copySelection);
      });
    };
    const selectionDisposable = term.onSelectionChange(() => {
      // Keyboard / shift selection (no active drag).
      if (dragSelecting) return;
      copySelection();
    });

    const unbindRightClickPaste = bindRightClickPaste(
      term,
      container,
      sessionId,
      () => settingsRef.current,
    );
    const unbindScrollbar = bindOverlayScrollbar(container, term);

    container.addEventListener("mousedown", onSelectMouseDown);
    window.addEventListener("mouseup", onSelectMouseUp);
    window.addEventListener("blur", resetDrag);
    document.addEventListener("visibilitychange", resetDrag);

    // Coalesce resize bursts: refit xterm and resize the PTY together, once
    // the size settles, so the local grid and the remote shell agree.
    let resizeTimer: ReturnType<typeof setTimeout> | undefined;
    let resizePendingSince = 0;
    const flushResize = () => {
      resizeTimer = undefined;
      resizePendingSince = 0;
      if (!activeRef.current) return;
      fitPreservingBottom(term, fitAddon);
      void pushPtySize(term, sessionId, ptySizeRef);
    };
    const resizeObserver = new ResizeObserver(() => {
      if (!activeRef.current) return;
      const now = performance.now();
      if (!resizePendingSince) resizePendingSince = now;
      if (resizeTimer) clearTimeout(resizeTimer);
      const waited = now - resizePendingSince;
      const delay = Math.max(0, Math.min(RESIZE_DEBOUNCE_MS, RESIZE_MAX_WAIT_MS - waited));
      resizeTimer = setTimeout(flushResize, delay);
    });
    resizeObserver.observe(container);

    const dataDisposable = term.onData((data) => {
      void api
        .writeTerminal(sessionId, encodeBytes(new TextEncoder().encode(data)))
        .catch(() => undefined);
    });

    let unlistenOutput: (() => void) | undefined;
    let unlistenStatus: (() => void) | undefined;
    let cancelled = false;

    void (async () => {
      unlistenOutput = await listen<{ session_id: string; data: string }>(
        "terminal-output",
        (event) => {
          if (event.payload.session_id !== sessionId) return;
          term.write(decodeBase64(event.payload.data), () => undefined);
        },
      );

      unlistenStatus = await listen<{ session_id: string; status: string; error?: string }>(
        "terminal-status",
        (event) => {
          if (event.payload.session_id !== sessionId) return;
          onStatusChangeRef.current?.(event.payload.status, event.payload.error);
          if (event.payload.status === "disconnected" || event.payload.status === "error") {
            // Mid-session reconnect UI lives in ReconnectOverlay; avoid spamming the buffer.
            return;
          }
        },
      );

      if (cancelled) return;

      await waitForTerminalLayout(term, fitAddon, container);

      if (bootstrapLocalRef.current && !bootstrappedRef.current) {
        bootstrappedRef.current = true;
        try {
          const cols = term.cols > 0 ? term.cols : 120;
          const rows = term.rows > 0 ? term.rows : 30;
          await api.startLocalTerminal(sessionId, cols, rows);
        } catch (err) {
          onStatusChangeRef.current?.("error", String(err));
          return;
        }
      }

      if (!sizedRef.current) {
        sizedRef.current = true;
        await attachBackend(term, fitAddon, sessionId, container, ptySizeRef);
      }
    })();

    return () => {
      cancelled = true;
      if (resizeTimer) clearTimeout(resizeTimer);
      dataDisposable.dispose();
      selectionDisposable.dispose();
      unlistenOutput?.();
      unlistenStatus?.();
      container.removeEventListener("mousedown", onSelectMouseDown);
      window.removeEventListener("mouseup", onSelectMouseUp);
      window.removeEventListener("blur", resetDrag);
      document.removeEventListener("visibilitychange", resetDrag);
      unbindRightClickPaste();
      unbindScrollbar();
      resizeObserver.disconnect();
      term.dispose();
      termRef.current = null;
      fitRef.current = null;
      searchRef.current = null;
      sizedRef.current = false;
      bootstrappedRef.current = false;
      ptySizeRef.current = { cols: 0, rows: 0 };
    };
  }, [sessionId]);

  useEffect(() => {
    const term = termRef.current;
    if (!term) return;
    term.options.rightClickSelectsWord = !settings.rightClickToPaste;
  }, [settings.rightClickToPaste]);

  // When select-to-copy is turned on, copy any existing selection immediately.
  useEffect(() => {
    if (!settings.selectToCopy) return;
    const term = termRef.current;
    if (!term?.hasSelection()) return;
    const text = term.getSelection();
    if (text) void copyText(text);
  }, [settings.selectToCopy]);

  useEffect(() => {
    const term = termRef.current;
    const fitAddon = fitRef.current;
    if (!term || !fitAddon) return;

    if (term.options.fontSize !== settings.fontSize) {
      term.options.fontSize = settings.fontSize;
      fitPreservingBottom(term, fitAddon);
      if (active) {
        void pushPtySize(term, sessionId, ptySizeRef);
      }
    }
  }, [settings.fontSize, sessionId, active]);

  useEffect(() => {
    const term = termRef.current;
    const fitAddon = fitRef.current;
    const container = containerRef.current;
    if (!term || !fitAddon || !container || !active) return;

    void attachBackend(term, fitAddon, sessionId, container, ptySizeRef).then(() => {
      if (termRef.current !== term) return;
      fitPreservingBottom(term, fitAddon);
      void pushPtySize(term, sessionId, ptySizeRef);
      term.focus();
    });
  }, [active, sessionId]);

  const runSearch = (query: string, direction: "next" | "previous", incremental = false) => {
    const search = searchRef.current;
    if (!search) return;
    if (!query) {
      try {
        search.clearDecorations();
      } catch {
        // Terminal may already be disposed.
      }
      return;
    }
    const options = {
      incremental,
      decorations: SEARCH_DECORATIONS,
    };
    try {
      if (direction === "next") search.findNext(query, options);
      else search.findPrevious(query, options);
    } catch {
      // Ignore search failures on a mid-dispose terminal.
    }
  };

  const closeSearch = () => {
    setSearchOpen(false);
    setSearchQuery("");
    searchRef.current?.clearDecorations();
    termRef.current?.focus();
  };

  const sendRaw = (data: string) => {
    void api
      .writeTerminal(sessionId, encodeBytes(new TextEncoder().encode(data)))
      .catch(() => undefined);
    termRef.current?.focus();
  };

  return (
    <div className={`relative flex h-full w-full flex-col ${active ? "" : "hidden"}`}>
      <div className="relative min-h-0 min-w-0 flex-1">
        {searchOpen && (
          <div
            className="absolute right-3 top-2 z-10 flex items-center gap-1 rounded-lg border px-2 py-1.5 shadow-lg"
            style={{
              background: "var(--bg-panel)",
              borderColor: "var(--border-subtle)",
            }}
          >
            <input
              ref={searchInputRef}
              value={searchQuery}
              onChange={(e) => {
                setSearchQuery(e.target.value);
                runSearch(e.target.value, "next", true);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter") runSearch(searchQuery, e.shiftKey ? "previous" : "next");
                if (e.key === "Escape") closeSearch();
              }}
              placeholder="Search..."
              className="w-44 bg-transparent text-sm outline-none"
              style={{ color: "var(--text)" }}
            />
            <button
              onClick={() => runSearch(searchQuery, "previous")}
              className="hover-subtle rounded p-1"
              style={{ color: "var(--text-muted)" }}
              title="Previous (Shift+Enter)"
            >
              <ChevronUp size={14} />
            </button>
            <button
              onClick={() => runSearch(searchQuery, "next")}
              className="hover-subtle rounded p-1"
              style={{ color: "var(--text-muted)" }}
              title="Next (Enter)"
            >
              <ChevronDown size={14} />
            </button>
            <button
              onClick={closeSearch}
              className="hover-subtle rounded p-1"
              style={{ color: "var(--text-muted)" }}
              title="Close (Esc)"
            >
              <X size={14} />
            </button>
          </div>
        )}
        <div
          ref={containerRef}
          className="flex h-full w-full items-start overflow-hidden"
          style={{ background: "var(--terminal-bg)" }}
          onContextMenu={(e) => {
            if (settings.rightClickToPaste) e.preventDefault();
          }}
        />
      </div>
      {showMobileKeys && (
        <div
          className="terminal-mobile-keys shrink-0 overflow-x-auto border-t"
          style={{
            background: "var(--bg-panel)",
            borderColor: "var(--border-subtle)",
            paddingBottom: "max(6px, env(safe-area-inset-bottom))",
          }}
          role="toolbar"
          aria-label="Terminal keys"
        >
          <div className="flex min-w-min gap-2 px-2 py-2">
            {MOBILE_KEY_BUTTONS.map((key) => (
              <button
                key={key.label}
                type="button"
                title={key.title}
                aria-label={key.title}
                className="terminal-mobile-key shrink-0 rounded border px-3 text-xs font-medium"
                style={{
                  minHeight: 44,
                  minWidth: 44,
                  color: "var(--text)",
                  background: "var(--bg)",
                  borderColor: "var(--border-subtle)",
                }}
                onClick={() => sendRaw(key.data)}
              >
                {key.label}
              </button>
            ))}
          </div>
        </div>
      )}
    </div>
  );
}, terminalPropsEqual);
