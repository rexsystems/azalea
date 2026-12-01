import { useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useDialogFocus } from "../../hooks/useDialogFocus";
import type { AuthPromptEvent } from "../../lib/api";
import { Button } from "./Button";

interface AuthPromptDialogProps {
  prompt: AuthPromptEvent | null;
  onSubmit: (answers: string[]) => void;
  onCancel: () => void;
}

/** Server questions during sign-in: one-time codes, PAM password prompts. */
export function AuthPromptDialog({ prompt, onSubmit, onCancel }: AuthPromptDialogProps) {
  const dialogRef = useRef<HTMLDivElement>(null);
  const [answers, setAnswers] = useState<string[]>([]);
  const open = prompt !== null;
  useDialogFocus(open, dialogRef, onCancel);

  useEffect(() => {
    setAnswers(prompt ? prompt.prompts.map(() => "") : []);
  }, [prompt]);

  if (!prompt) return null;

  const title = prompt.name.trim() || `Sign in to ${prompt.host_name}`;
  const submit = () => onSubmit(answers);

  return createPortal(
    <div className="fixed inset-0 z-[210] flex items-center justify-center p-4">
      <button
        type="button"
        tabIndex={-1}
        className="absolute inset-0 bg-black/50"
        onClick={onCancel}
        aria-label="Cancel sign-in"
      />
      <div
        ref={dialogRef}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className="animate-menu-in relative w-full max-w-sm rounded-xl border p-5"
        style={{ background: "var(--bg-panel)", borderColor: "var(--border)" }}
      >
        <h3 className="text-base font-semibold" style={{ color: "var(--text)" }}>
          {title}
        </h3>
        <p className="mt-1 whitespace-pre-line break-words text-sm" style={{ color: "var(--text-muted)" }}>
          {prompt.instructions.trim() || `${prompt.host_name} asks for more before letting you in.`}
        </p>
        <form
          className="mt-4 space-y-3"
          onSubmit={(e) => {
            e.preventDefault();
            submit();
          }}
        >
          {prompt.prompts.map((field, index) => (
            <label key={index} className="flex flex-col gap-1.5">
              <span className="text-sm font-medium" style={{ color: "var(--text-secondary)" }}>
                {field.prompt.trim().replace(/:\s*$/, "") || "Answer"}
              </span>
              <input
                type={field.echo ? "text" : "password"}
                autoComplete={field.echo ? "off" : "one-time-code"}
                value={answers[index] ?? ""}
                onChange={(e) =>
                  setAnswers((prev) => prev.map((v, i) => (i === index ? e.target.value : v)))
                }
                className="transition-ui w-full rounded-lg border px-3.5 py-2.5 text-sm outline-none focus:border-[var(--accent)]"
                style={{
                  background: "var(--bg-input)",
                  borderColor: "var(--border-subtle)",
                  color: "var(--text)",
                }}
              />
            </label>
          ))}
          <div className="flex justify-end gap-2 pt-2">
            <Button type="button" variant="secondary" onClick={onCancel}>
              Cancel
            </Button>
            <Button type="submit">Continue</Button>
          </div>
        </form>
      </div>
    </div>,
    document.body,
  );
}
