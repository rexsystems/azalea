// One live share: the relay between the Azalea app that shares a terminal
// (the host) and the browsers watching it (viewers).
//
// End-to-end encrypted: the app encrypts every frame with a key that lives
// only in the link's #fragment, which browsers never send. The relay passes
// opaque bytes along and counts viewers. A share ends when the host stops,
// after the host has been gone 5 minutes, or after a day.
//
// Uses hibernating WebSockets, so an idle share costs nothing.

import { DurableObject } from "cloudflare:workers";

const MAX_FRAME = 1024 * 1024;
const MAX_VIEWERS = 25;
const HOST_GRACE_MS = 5 * 60 * 1000;
const MAX_AGE_MS = 24 * 60 * 60 * 1000;

function constantTimeEqual(a, b) {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a.charCodeAt(i) ^ b.charCodeAt(i);
  return diff === 0;
}

async function hashToken(token) {
  const bytes = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(token)));
  return [...bytes].map((b) => b.toString(16).padStart(2, "0")).join("");
}

export class ShareRoom extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.env = env;
  }

  async meta() {
    return (await this.ctx.storage.get("meta")) || null;
  }

  viewers() {
    return this.ctx.getWebSockets("viewer");
  }

  host() {
    return this.ctx.getWebSockets("host")[0] || null;
  }

  tellHost(kind) {
    const host = this.host();
    if (!host) return;
    try {
      host.send(JSON.stringify({ t: kind, viewers: this.viewers().length }));
    } catch {
      // The host is going away; it hears the count again when it reconnects.
    }
  }

  async end() {
    const meta = await this.meta();
    if (meta) {
      meta.ended = true;
      await this.ctx.storage.put("meta", meta);
      await this.env.DB.prepare("UPDATE shares SET ended = 1 WHERE id = ?1").bind(meta.id).run();
    }
    for (const ws of this.viewers()) {
      try {
        ws.send(JSON.stringify({ t: "ended" }));
        ws.close(1000, "share ended");
      } catch {
        // already closed
      }
    }
    const host = this.host();
    if (host) {
      try {
        host.close(1000, "share ended");
      } catch {
        // already closed
      }
    }
    await this.ctx.storage.deleteAlarm();
  }

  async fetch(request) {
    const url = new URL(request.url);
    const action = url.pathname.slice(1);

    if (action === "init") {
      const { id, owner, host_token_hash } = await request.json();
      const created = Date.now();
      await this.ctx.storage.put("meta", { id, owner, host_token_hash, created, ended: false, hostGoneSince: created });
      await this.ctx.storage.setAlarm(created + HOST_GRACE_MS);
      return new Response("ok");
    }
    if (action === "end") {
      await this.end();
      return new Response(null, { status: 204 });
    }

    const meta = await this.meta();
    if (!meta || meta.ended || Date.now() - meta.created > MAX_AGE_MS) {
      return new Response("share not found", { status: 404 });
    }

    if (action === "host") {
      const token = url.searchParams.get("token") || "";
      if (!constantTimeEqual(await hashToken(token), meta.host_token_hash)) {
        return new Response("wrong host token", { status: 403 });
      }
      if (this.host()) return new Response("the host is already connected", { status: 409 });
      const pair = new WebSocketPair();
      this.ctx.acceptWebSocket(pair[1], ["host"]);
      meta.hostGoneSince = null;
      await this.ctx.storage.put("meta", meta);
      await this.ctx.storage.setAlarm(meta.created + MAX_AGE_MS);
      pair[1].send(JSON.stringify({ t: "hello", viewers: this.viewers().length }));
      return new Response(null, { status: 101, webSocket: pair[0] });
    }

    if (action === "view") {
      if (this.viewers().length >= MAX_VIEWERS) return new Response("too many viewers", { status: 429 });
      const pair = new WebSocketPair();
      this.ctx.acceptWebSocket(pair[1], ["viewer"]);
      // The host answers with the current screen.
      this.tellHost("joined");
      return new Response(null, { status: 101, webSocket: pair[0] });
    }

    return new Response("not found", { status: 404 });
  }

  async webSocketMessage(ws, message) {
    const isHost = this.ctx.getTags(ws).includes("host");
    if (typeof message === "string") {
      if (isHost && message === "end") await this.end();
      return;
    }
    if (message.byteLength > MAX_FRAME) return;
    if (isHost) {
      // Nobody watching is fine: the frame just goes nowhere.
      for (const viewer of this.viewers()) {
        try {
          viewer.send(message);
        } catch {
          // that viewer is leaving
        }
      }
    } else {
      // Encrypted input; the host drops it unless it allowed typing.
      const host = this.host();
      if (host && message.byteLength <= 64 * 1024) {
        try {
          host.send(message);
        } catch {
          // the host is leaving
        }
      }
    }
  }

  async webSocketClose(ws) {
    await this.gone(ws);
  }

  async webSocketError(ws) {
    await this.gone(ws);
  }

  async gone(ws) {
    const isHost = this.ctx.getTags(ws).includes("host");
    if (!isHost) {
      // The closing socket may still be listed until this handler returns.
      const host = this.host();
      if (host) {
        try {
          host.send(JSON.stringify({ t: "left", viewers: this.viewers().filter((v) => v !== ws).length }));
        } catch {
          // the host is leaving
        }
      }
      return;
    }
    const meta = await this.meta();
    if (!meta || meta.ended) return;
    meta.hostGoneSince = Date.now();
    await this.ctx.storage.put("meta", meta);
    await this.ctx.storage.setAlarm(Math.min(meta.hostGoneSince + HOST_GRACE_MS, meta.created + MAX_AGE_MS));
  }

  async alarm() {
    const meta = await this.meta();
    if (!meta || meta.ended) return;
    const now = Date.now();
    const hostGone = meta.hostGoneSince !== null && now - meta.hostGoneSince >= HOST_GRACE_MS && !this.host();
    if (hostGone || now - meta.created >= MAX_AGE_MS) {
      await this.end();
      await this.ctx.storage.deleteAll();
      return;
    }
    const next = meta.hostGoneSince !== null ? meta.hostGoneSince + HOST_GRACE_MS : meta.created + MAX_AGE_MS;
    await this.ctx.storage.setAlarm(Math.min(next, meta.created + MAX_AGE_MS));
  }
}
