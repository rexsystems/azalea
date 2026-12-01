import { HOST_COLORS, type Host, type HostColor } from "@azalea/shared";

export const hostColorLabels: Record<HostColor, string> = {
  red: "Red",
  orange: "Orange",
  yellow: "Yellow",
  green: "Green",
  blue: "Blue",
  purple: "Purple",
};

export function isHostColor(value: unknown): value is HostColor {
  return typeof value === "string" && (HOST_COLORS as readonly string[]).includes(value);
}

/** CSS color for a host's label, or null when it has none. */
export function hostColor(host: Pick<Host, "options"> | null | undefined): string | null {
  const color = host?.options?.color;
  return isHostColor(color) ? `var(--host-${color})` : null;
}
