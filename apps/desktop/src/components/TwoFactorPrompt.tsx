import { useEffect, useRef, useState } from "react";
import { setTwoFactorAsker } from "../lib/twoFactor";
import { PromptDialog } from "./ui/PromptDialog";

/** The dialog that asks for an authenticator code during sign-in. Mount once. */
export function TwoFactorPrompt() {
  const [request, setRequest] = useState<{ retry: boolean } | null>(null);
  const resolver = useRef<((code: string | null) => void) | null>(null);

  useEffect(() => {
    setTwoFactorAsker(
      (retry) =>
        new Promise<string | null>((resolve) => {
          resolver.current?.(null);
          resolver.current = resolve;
          setRequest({ retry });
        }),
    );
    return () => setTwoFactorAsker(null);
  }, []);

  const finish = (code: string | null) => {
    resolver.current?.(code);
    resolver.current = null;
    setRequest(null);
  };

  return (
    <PromptDialog
      open={request !== null}
      title="Two-factor code"
      message={
        request?.retry
          ? "That code didn't work. Try the newest code from your authenticator app, or a recovery code."
          : "Enter the code from your authenticator app, or one of your recovery codes."
      }
      placeholder="123456"
      confirmLabel="Sign in"
      onConfirm={(value) => finish(value)}
      onCancel={() => finish(null)}
    />
  );
}
