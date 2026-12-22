/**
 * R2 object layout for Azalea updater artifacts.
 *
 *   latest.json                         ← stable channel, at the bucket root
 *   nightly.json                        ← nightly channel, at the bucket root
 *   builds/v0.1.2-build.72/<artifact>   ← one folder per stamped release
 *   apt/, rpm/                          ← Linux repositories (linux-repo.yml)
 *
 * Folder names match git tags (no `+`) so paths stay URL-safe.
 */

/** The Linux repositories: upload-linux-repo.sh prunes these itself. */
const REPO_FOLDERS = ["apt/", "rpm/"];

/** `0.1.2+72` or `v0.1.2-build.72` → `builds/v0.1.2-build.72` */
export function buildPrefixFromVersion(version) {
  const raw = String(version || "").trim();
  if (!raw) return "builds/unknown";

  const tagged = raw.match(/^v?\d+\.\d+\.\d+-build\.\d+$/i);
  if (tagged) {
    const tag = raw.startsWith("v") || raw.startsWith("V") ? raw : `v${raw}`;
    return `builds/${tag}`;
  }

  const stamped = raw.match(/^(\d+\.\d+\.\d+)\+(\d+)$/);
  if (stamped) return `builds/v${stamped[1]}-build.${stamped[2]}`;

  const plain = raw.match(/^v?(\d+\.\d+\.\d+)$/);
  if (plain) return `builds/v${plain[1]}`;

  return `builds/${raw.replace(/[^a-zA-Z0-9._+-]+/g, "-")}`;
}

/** Encode `+` in path segments for download URLs. */
export function encodeArtifactPath(objectKey) {
  return String(objectKey)
    .split("/")
    .map((part) => part.replace(/\+/g, "%2B"))
    .join("/");
}

export function artifactPublicUrl(baseUrl, objectKey) {
  const base = String(baseUrl || "").replace(/\/$/, "");
  return `${base}/${encodeArtifactPath(objectKey)}`;
}

export function keyFromUrl(url) {
  try {
    const u = new URL(url);
    return decodeURIComponent(u.pathname.replace(/^\//, ""));
  } catch {
    return "";
  }
}

/**
 * Splits the bucket into what the live manifests need and what can go.
 * `manifests` are the parsed latest.json and nightly.json (null if absent).
 */
export function planPrune(objects, manifests) {
  const keep = new Set(["latest.json", "nightly.json"]);
  const folders = [...REPO_FOLDERS];
  for (const manifest of manifests) {
    if (!manifest?.version) continue;
    folders.push(`${buildPrefixFromVersion(manifest.version)}/`);
    for (const platform of Object.values(manifest.platforms || {})) {
      const key = keyFromUrl(platform?.url || "");
      if (!key) continue;
      keep.add(key);
      keep.add(`${key}.sig`);
    }
  }
  const remove = [];
  for (const object of objects) {
    if (folders.some((folder) => object.key.startsWith(folder))) {
      keep.add(object.key);
    } else if (!keep.has(object.key)) {
      remove.push(object);
    }
  }
  return { keep, remove };
}
