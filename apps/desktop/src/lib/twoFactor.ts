/**
 * Two-factor sign-in for self-hosted accounts. The backend answers
 * {@link TWO_FACTOR_REQUIRED} when an account needs an authenticator code; the
 * sign-in is then tried again with the code the user types.
 */

/** The backend's error when a sign-in needs an authenticator code. */
export const TWO_FACTOR_REQUIRED = "Two-factor code required.";

type Asker = (retry: boolean) => Promise<string | null>;

let asker: Asker | null = null;

/** Installed by <TwoFactorPrompt />, which shows the code dialog. */
export function setTwoFactorAsker(next: Asker | null): void {
  asker = next;
}

function message(err: unknown): string {
  return String(err).replace(/^Error:\s*/, "").trim();
}

export function needsTwoFactor(err: unknown): boolean {
  return message(err) === TWO_FACTOR_REQUIRED;
}

export function wrongTwoFactor(err: unknown): boolean {
  return /invalid two-factor code/i.test(message(err));
}

/**
 * Runs a sign-in, asking for an authenticator (or recovery) code when the
 * account has two-factor sign-in, and again when the code was wrong.
 */
export async function withTwoFactor<T>(run: (code?: string) => Promise<T>): Promise<T> {
  let code: string | undefined;
  for (;;) {
    let failure: unknown;
    try {
      return await run(code);
    } catch (err) {
      failure = err;
    }
    const retry = code !== undefined && wrongTwoFactor(failure);
    if (!(needsTwoFactor(failure) || retry) || !asker) throw failure;
    const typed = await asker(retry);
    if (!typed) throw new Error("Sign-in cancelled.");
    code = typed;
  }
}
