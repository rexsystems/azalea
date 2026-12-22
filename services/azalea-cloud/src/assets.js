// Static files the pages need (xterm.js for the share viewer, the QR code
// script for two-factor setup). They are read from this repository on
// GitHub at a fixed commit, checked against a SHA-256 kept here, and cached.
// The Worker stays small, and nothing it serves can change without a new
// hash in this file.

const COMMIT = "94f3e737e0f09ea00a0b17c23aaf0404d1339cb6";
const RAW = `https://raw.githubusercontent.com/rexsystems/azalea/${COMMIT}/`;

const FILES = {
  "xterm.js": {
    path: "services/azalea-server/src/routes/share_page/xterm.js",
    sha256: "134367c7cee6ce5b51e94e03759755b9f6718fb7082eaaa099576c4eb0e0652c",
  },
  "xterm.css": {
    path: "services/azalea-server/src/routes/share_page/xterm.css",
    sha256: "ba8e6985669488981ccf40c0cefe3aba80722cb6c92de7ad628b0bd717faf2b6",
  },
  "viewer.html": {
    path: "services/azalea-server/src/routes/share_page/index.html",
    sha256: "2cb16feb96169343782a8f7ceb70a54621a177acb91f2973c71500274d3c1f25",
  },
  "qrcode.js": {
    path: "services/azalea-cloud/src/vendor/qrcode.js",
    sha256: "1f1be0b3256c1adbb481c147bd18fba43fd8e9b8566403631099bd92706b2e3f",
  },
  "account.html": {
    path: "services/azalea-cloud/public/account.html",
    sha256: "e20dc44c629782205e380aa3a7efd3fbbbe539f393298fca06f9c15afa04df2a",
  },
  "authorize.html": {
    path: "services/azalea-cloud/public/authorize.html",
    sha256: "fbc6d398cb90ed97d286038724309dbea6fd2ac376c6dc118487e47d74d8da9a",
  },
  "forgot-password.html": {
    path: "services/azalea-cloud/public/forgot-password.html",
    sha256: "15fcdc778a38bef63a2647d9e3e7de5f3e71c29cbbb52406afd55d0ce38e8ef6",
  },
  "index.html": {
    path: "services/azalea-cloud/public/index.html",
    sha256: "42d1031c92a7fb160b20167a67ee0c78affc279124e0d889f4e47936847c47b1",
  },
  "login.html": {
    path: "services/azalea-cloud/public/login.html",
    sha256: "f6a0268074be3b0c30751fa09e3fe3fa7b882e539b0115474e5233c033396d8f",
  },
  "signup.html": {
    path: "services/azalea-cloud/public/signup.html",
    sha256: "ae1010316131ec13becb1efd1a4361f52844fd5caa065901e8c91320e7e4db99",
  },
};

const memory = new Map();

async function sha256Hex(bytes) {
  const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
  return [...digest].map((b) => b.toString(16).padStart(2, "0")).join("");
}

/** The file's text, verified against its pinned hash. */
export async function pinnedAsset(name) {
  const file = FILES[name];
  if (!file) throw new Error(`unknown asset ${name}`);
  if (memory.has(name)) return memory.get(name);
  const cacheKey = new Request(`https://azalea-cloud-assets.invalid/${file.sha256}`);
  const cache = caches.default;
  let res = await cache.match(cacheKey);
  let bytes;
  if (res) {
    bytes = new Uint8Array(await res.arrayBuffer());
  } else {
    const fetched = await fetch(RAW + file.path, { cf: { cacheTtl: 86400 } });
    if (!fetched.ok) throw new Error(`asset ${name}: HTTP ${fetched.status}`);
    bytes = new Uint8Array(await fetched.arrayBuffer());
  }
  if ((await sha256Hex(bytes)) !== file.sha256) throw new Error(`asset ${name}: hash mismatch`);
  if (!res) {
    await cache.put(cacheKey, new Response(bytes, { headers: { "cache-control": "public, max-age=604800" } }));
  }
  const text = new TextDecoder().decode(bytes);
  memory.set(name, text);
  return text;
}
