"use client";

import { useEffect, useState } from "react";
import {
  disableTwoFactor,
  enableTwoFactor,
  getTwoFactorStatus,
  regenerateRecoveryCodes,
  startTwoFactorSetup,
  type TwoFactorSetup,
  type TwoFactorStatus,
} from "@/lib/azalea-api";

type Step =
  | { kind: "idle" }
  | { kind: "password" }
  | { kind: "scan"; setup: TwoFactorSetup }
  | { kind: "codes"; codes: string[] }
  | { kind: "manage"; action: "disable" | "regenerate" };

const panel = {
  borderColor: "var(--border-subtle)",
  background: "var(--bg-panel)",
};
const muted = { color: "var(--text-muted)" };

/** Account → Two-factor sign-in: turn it on with an authenticator app,
 *  see how many recovery codes are left, make new ones, or turn it off. */
export function TwoFactorSection() {
  const [status, setStatus] = useState<TwoFactorStatus | null>(null);
  const [step, setStep] = useState<Step>({ kind: "idle" });
  const [password, setPassword] = useState("");
  const [code, setCode] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  const reload = async () => {
    try {
      setStatus(await getTwoFactorStatus());
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  useEffect(() => {
    void reload();
  }, []);

  const reset = (next: Step = { kind: "idle" }) => {
    setStep(next);
    setPassword("");
    setCode("");
    setError(null);
    setCopied(false);
  };

  const run = async (fn: () => Promise<void>) => {
    setBusy(true);
    setError(null);
    try {
      await fn();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const copyCodes = async (codes: string[]) => {
    try {
      await navigator.clipboard.writeText(codes.join("\n"));
      setCopied(true);
    } catch {
      setCopied(false);
    }
  };

  const downloadCodes = (codes: string[]) => {
    const blob = new Blob(
      [
        `Azalea recovery codes\nEach code signs you in once if you lose your authenticator app.\n\n${codes.join("\n")}\n`,
      ],
      { type: "text/plain" },
    );
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "azalea-recovery-codes.txt";
    a.click();
    URL.revokeObjectURL(url);
  };

  if (!status) {
    return error ? (
      <p className="mt-4 text-sm" style={{ color: "var(--danger)" }}>
        {error}
      </p>
    ) : null;
  }

  return (
    <section className="mt-6 rounded-xl border p-4" style={panel}>
      <div className="flex items-start justify-between gap-3">
        <div>
          <h2 className="text-sm font-semibold">Two-factor sign-in</h2>
          <p className="mt-1 text-xs" style={muted}>
            {status.enabled
              ? `On. ${status.recovery_codes_left} recovery code${status.recovery_codes_left === 1 ? "" : "s"} left.`
              : "Ask for a code from an authenticator app when you sign in."}
          </p>
        </div>
        <span
          className="text-xs font-medium"
          style={{ color: status.enabled ? "var(--accent)" : "var(--text-muted)" }}
        >
          {status.enabled ? "On" : "Off"}
        </span>
      </div>

      {step.kind === "idle" && !status.enabled && (
        <button
          className="btn btn-primary mt-4 w-full"
          onClick={() => reset({ kind: "password" })}
        >
          Turn on
        </button>
      )}

      {step.kind === "idle" && status.enabled && (
        <div className="mt-4 flex gap-2">
          <button
            className="btn btn-ghost flex-1"
            onClick={() => reset({ kind: "manage", action: "regenerate" })}
          >
            New recovery codes
          </button>
          <button
            className="btn btn-ghost flex-1"
            onClick={() => reset({ kind: "manage", action: "disable" })}
          >
            Turn off
          </button>
        </div>
      )}

      {step.kind === "password" && (
        <form
          className="mt-4 space-y-3"
          onSubmit={(e) => {
            e.preventDefault();
            void run(async () => {
              const setup = await startTwoFactorSetup(password);
              setPassword("");
              setStep({ kind: "scan", setup });
            });
          }}
        >
          <p className="text-xs" style={muted}>
            Enter your password to continue.
          </p>
          <input
            className="field"
            type="password"
            autoComplete="current-password"
            placeholder="Password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoFocus
            required
          />
          <div className="flex gap-2">
            <button type="button" className="btn btn-ghost flex-1" onClick={() => reset()}>
              Cancel
            </button>
            <button
              type="submit"
              className="btn btn-primary flex-1"
              disabled={busy || password.length === 0}
            >
              {busy ? "Please wait..." : "Continue"}
            </button>
          </div>
        </form>
      )}

      {step.kind === "scan" && (
        <form
          className="mt-4 space-y-3"
          onSubmit={(e) => {
            e.preventDefault();
            void run(async () => {
              const result = await enableTwoFactor(code);
              setCode("");
              setStep({ kind: "codes", codes: result.recovery_codes });
              await reload();
            });
          }}
        >
          <p className="text-xs" style={muted}>
            Scan this with an authenticator app (Google Authenticator, Aegis,
            1Password, Bitwarden...), then type the 6-digit code it shows.
          </p>
          {step.setup.qr_svg && (
            // eslint-disable-next-line @next/next/no-img-element
            <img
              src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(step.setup.qr_svg)}`}
              alt="QR code for your authenticator app"
              width={200}
              height={200}
              className="mx-auto rounded-lg"
            />
          )}
          <p className="text-xs" style={muted}>
            Can&apos;t scan? Enter this key by hand:
          </p>
          <code
            className="block break-all rounded-lg border px-3 py-2 text-xs"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            {step.setup.secret.replace(/(.{4})/g, "$1 ").trim()}
          </code>
          <input
            className="field"
            type="text"
            inputMode="numeric"
            autoComplete="one-time-code"
            placeholder="6-digit code"
            value={code}
            onChange={(e) => setCode(e.target.value)}
            maxLength={7}
            autoFocus
            required
          />
          <div className="flex gap-2">
            <button type="button" className="btn btn-ghost flex-1" onClick={() => reset()}>
              Cancel
            </button>
            <button
              type="submit"
              className="btn btn-primary flex-1"
              disabled={busy || code.replace(/\s/g, "").length !== 6}
            >
              {busy ? "Checking..." : "Turn on"}
            </button>
          </div>
        </form>
      )}

      {step.kind === "codes" && (
        <div className="mt-4 space-y-3">
          <p className="text-xs" style={muted}>
            Save these recovery codes somewhere safe. Each one signs you in
            once if you lose your phone. They are shown only now.
          </p>
          <ul
            className="grid grid-cols-2 gap-1 rounded-lg border p-3 font-mono text-sm"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            {step.codes.map((c) => (
              <li key={c}>{c}</li>
            ))}
          </ul>
          <div className="flex gap-2">
            <button className="btn btn-ghost flex-1" onClick={() => void copyCodes(step.codes)}>
              {copied ? "Copied" : "Copy"}
            </button>
            <button className="btn btn-ghost flex-1" onClick={() => downloadCodes(step.codes)}>
              Download
            </button>
          </div>
          <button className="btn btn-primary w-full" onClick={() => reset()}>
            I saved them
          </button>
        </div>
      )}

      {step.kind === "manage" && (
        <form
          className="mt-4 space-y-3"
          onSubmit={(e) => {
            e.preventDefault();
            void run(async () => {
              if (step.action === "disable") {
                await disableTwoFactor(password, code);
                reset();
              } else {
                const result = await regenerateRecoveryCodes(password, code);
                reset({ kind: "codes", codes: result.recovery_codes });
              }
              await reload();
            });
          }}
        >
          <p className="text-xs" style={muted}>
            {step.action === "disable"
              ? "Turning it off means your password alone signs you in."
              : "New codes replace all the old ones."}{" "}
            Confirm with your password and a code from your app (or a recovery
            code).
          </p>
          <input
            className="field"
            type="password"
            autoComplete="current-password"
            placeholder="Password"
            value={password}
            onChange={(e) => setPassword(e.target.value)}
            autoFocus
            required
          />
          <input
            className="field"
            type="text"
            autoComplete="one-time-code"
            placeholder="Code"
            value={code}
            onChange={(e) => setCode(e.target.value)}
            maxLength={32}
            required
          />
          <div className="flex gap-2">
            <button type="button" className="btn btn-ghost flex-1" onClick={() => reset()}>
              Cancel
            </button>
            <button
              type="submit"
              className="btn btn-primary flex-1"
              disabled={busy || password.length === 0 || code.trim().length < 6}
            >
              {busy
                ? "Please wait..."
                : step.action === "disable"
                  ? "Turn off"
                  : "Make new codes"}
            </button>
          </div>
        </form>
      )}

      {error && (
        <p className="mt-3 text-xs" style={{ color: "var(--danger)" }}>
          {error}
        </p>
      )}
    </section>
  );
}
