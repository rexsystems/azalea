import type {
  CreateGroupInput,
  CreateHostInput,
  CreateKeyInput,
  CreatePortForwardInput,
  CreateSnippetInput,
  Host,
  HostGroup,
  ImportKeyInput,
  InstallPublicKeyResult,
  PortForward,
  PortForwardStatus,
  SftpListResult,
  Snippet,
  SshKey,
  UpdateGroupInput,
  UpdateHostInput,
} from "@azalea/shared";
import { Channel, invoke } from "@tauri-apps/api/core";
import { withTwoFactor } from "./twoFactor";

export function listGroups(): Promise<HostGroup[]> {
  return invoke("list_groups");
}

export function createGroup(input: CreateGroupInput): Promise<HostGroup> {
  return invoke("create_group", { input });
}

export function updateGroup(
  id: string,
  input: UpdateGroupInput,
): Promise<HostGroup> {
  return invoke("update_group", { id, input });
}

export function deleteGroup(id: string): Promise<void> {
  return invoke("delete_group", { id });
}

export function moveHostToGroup(
  hostId: string,
  groupId: string | null,
): Promise<void> {
  return invoke("move_host_to_group", {
    input: { host_id: hostId, group_id: groupId },
  });
}

export function listHosts(): Promise<Host[]> {
  return invoke("list_hosts");
}

export function createHost(input: CreateHostInput): Promise<Host> {
  return invoke("create_host", { input });
}

export function updateHost(id: string, input: UpdateHostInput): Promise<Host> {
  return invoke("update_host", { id, input });
}

export function deleteHost(id: string): Promise<void> {
  return invoke("delete_host", { id });
}

export function listKeys(): Promise<SshKey[]> {
  return invoke("list_keys");
}

export function generateKey(input: CreateKeyInput): Promise<SshKey> {
  return invoke("generate_key", { input });
}

export function importKey(input: ImportKeyInput): Promise<SshKey> {
  return invoke("import_key", { input });
}

export function deleteKey(id: string): Promise<void> {
  return invoke("delete_key", { id });
}

export function privateKeyPresent(id: string): Promise<boolean> {
  return invoke("private_key_present", { id });
}

export function exportPrivateKey(id: string): Promise<string> {
  return invoke("export_private_key", { id });
}

export function installPublicKey(
  keyId: string,
  hostId: string,
): Promise<InstallPublicKeyResult> {
  return invoke("install_public_key", {
    input: { key_id: keyId, host_id: hostId },
  });
}

export function prepareSsh(hostId: string): Promise<string> {
  return invoke("prepare_ssh", { hostId });
}

export type BatchStatus = "queued" | "running" | "succeeded" | "failed" | "timed_out" | "cancelled";
export type BatchEvent =
  | { kind: "started"; host_id: string }
  | { kind: "output"; host_id: string; text: string; stderr: boolean }
  | { kind: "finished"; host_id: string; status: BatchStatus; exit_code: number | null; error: string | null };

export function runBatchCommand(
  batchId: string, hostIds: string[], command: string, timeoutSeconds: number | null,
  onEvent: (event: BatchEvent) => void,
): Promise<void> {
  return new Promise((resolve, reject) => {
    const channel = new Channel<BatchEvent | { kind: "complete" }>();
    channel.onmessage = (event) => {
      if (event.kind === "complete") resolve();
      else onEvent(event);
    };
    void invoke("run_batch_command", { batchId, hostIds, command, timeoutSeconds, onEvent: channel }).catch(reject);
  });
}

export function cancelBatchCommand(batchId: string): Promise<void> {
  return invoke("cancel_batch_command", { batchId });
}

export function startSsh(
  sessionId: string,
  cols: number,
  rows: number,
): Promise<void> {
  return invoke("start_ssh", {
    input: { host_id: sessionId, cols, rows },
  });
}

export function reconnectSsh(
  sessionId: string,
  cols: number,
  rows: number,
): Promise<void> {
  return invoke("reconnect_ssh", {
    input: { session_id: sessionId, cols, rows },
  });
}

export function writeTerminal(sessionId: string, data: string): Promise<void> {
  if (isLocalSession(sessionId)) {
    return invoke("write_local_terminal", { sessionId, data });
  }
  return invoke("write_terminal", {
    input: { session_id: sessionId, data },
  });
}

export function resizeTerminal(
  sessionId: string,
  cols: number,
  rows: number,
): Promise<void> {
  if (isLocalSession(sessionId)) {
    return invoke("resize_local_terminal", {
      sessionId,
      cols,
      rows,
    });
  }
  return invoke("resize_terminal", {
    input: { session_id: sessionId, cols, rows },
  });
}

// ---------- Local terminal ----------

export function isLocalSession(sessionId: string): boolean {
  return sessionId.startsWith("local-");
}

export function createLocalSessionId(): string {
  return `local-${crypto.randomUUID()}`;
}

export function startLocalTerminal(
  sessionId: string,
  cols: number,
  rows: number,
): Promise<void> {
  return invoke("start_local_terminal", { sessionId, cols, rows });
}

export function closeLocalTerminal(sessionId: string): Promise<void> {
  return invoke("close_local_terminal", { sessionId });
}

export function closeAllLocalTerminals(): Promise<void> {
  return invoke("close_all_local_terminals");
}

export interface DialogFilter {
  name: string;
  extensions: string[];
}

export interface PickedTextFile {
  path: string;
  name: string;
  contents: string;
}

/// The native picker runs in the backend, so no filesystem path is ever
/// accepted from the UI.
export function pickTextFile(
  filters: DialogFilter[],
): Promise<PickedTextFile | null> {
  return invoke("pick_text_file", { filters });
}

export function saveTextFile(
  defaultName: string,
  filters: DialogFilter[],
  contents: string,
): Promise<string | null> {
  return invoke("save_text_file", { defaultName, filters, contents });
}

export function hostHasPassword(id: string): Promise<boolean> {
  return invoke("host_has_password", { id });
}

export function wakeOnLan(
  macAddress: string,
  broadcast?: string | null,
): Promise<void> {
  return invoke("wake_on_lan", {
    input: { mac_address: macAddress, broadcast: broadcast ?? null },
  });
}

export function disconnectSsh(sessionId: string): Promise<void> {
  return invoke("disconnect_ssh", { sessionId });
}

export function disconnectAllSsh(): Promise<void> {
  return invoke("disconnect_all_ssh");
}

export function sftpList(
  sessionId: string,
  path?: string,
): Promise<SftpListResult> {
  return invoke("sftp_list", {
    input: { session_id: sessionId, path: path ?? null },
  });
}

export function sftpDownload(
  sessionId: string,
  remotePath: string,
  localPath: string,
): Promise<number> {
  return invoke("sftp_download", { sessionId, remotePath, localPath });
}

export function sftpUpload(
  sessionId: string,
  localPath: string,
  remotePath: string,
  transferId: string,
): Promise<number> {
  return invoke("sftp_upload", {
    sessionId,
    localPath,
    remotePath,
    transferId,
  });
}

export function sftpCancelTransfer(transferId: string): Promise<void> {
  return invoke("sftp_cancel_transfer", { transferId });
}

export function sftpReadText(
  sessionId: string,
  remotePath: string,
): Promise<string> {
  return invoke("sftp_read_text", { sessionId, remotePath });
}

export function sftpWriteText(
  sessionId: string,
  remotePath: string,
  contents: string,
): Promise<number> {
  return invoke("sftp_write_text", { sessionId, remotePath, contents });
}

export function listSnippets(): Promise<Snippet[]> {
  return invoke("list_snippets");
}

export function createSnippet(input: CreateSnippetInput): Promise<Snippet> {
  return invoke("create_snippet", { input });
}

export function updateSnippet(
  id: string,
  input: CreateSnippetInput,
): Promise<void> {
  return invoke("update_snippet", { id, input });
}

export function deleteSnippet(id: string): Promise<void> {
  return invoke("delete_snippet", { id });
}

export function listPortForwards(hostId?: string): Promise<PortForward[]> {
  return invoke("list_port_forwards", { hostId: hostId ?? null });
}

export function createPortForward(
  input: CreatePortForwardInput,
): Promise<PortForward> {
  return invoke("create_port_forward", { input });
}

export function deletePortForward(id: string): Promise<void> {
  return invoke("delete_port_forward", { id });
}

export function startForward(
  sessionId: string,
  forwardId: string,
): Promise<PortForwardStatus> {
  return invoke("start_forward", { sessionId, forwardId });
}

export function stopForward(
  sessionId: string,
  forwardId: string,
): Promise<void> {
  return invoke("stop_forward", { sessionId, forwardId });
}

export function listActiveForwards(
  sessionId: string,
): Promise<PortForwardStatus[]> {
  return invoke("list_active_forwards", { sessionId });
}

export function trustHostKey(sessionId: string): Promise<void> {
  return invoke("trust_host_key", { input: { session_id: sessionId } });
}

export interface AuthPromptEvent {
  session_id: string;
  host_name: string;
  name: string;
  instructions: string;
  prompts: { prompt: string; echo: boolean }[];
}

/** Answers a 2FA / keyboard-interactive prompt; `null` cancels the sign-in. */
export function respondAuthPrompt(sessionId: string, answers: string[] | null): Promise<void> {
  return invoke("respond_auth_prompt", { sessionId, answers });
}

export interface HostProbe {
  host_id: string;
  online: boolean;
  latency_ms: number | null;
  /** The result is for the first jump host. */
  via_jump: boolean;
}

export function probeHosts(hostIds: string[]): Promise<HostProbe[]> {
  return invoke("probe_hosts", { hostIds });
}

export type ActivityKind = "connect" | "connect_failed" | "disconnect" | "command" | "file";

export interface ActivityEntry {
  id: number;
  at: number;
  kind: ActivityKind;
  host_id: string | null;
  host_name: string | null;
  session_id: string | null;
  source: string | null;
  detail: string;
  status: string | null;
  duration_secs: number | null;
}

export interface ActivityQuery {
  kinds?: ActivityKind[];
  host_id?: string | null;
  search?: string | null;
  before_id?: number | null;
  limit?: number;
}

export function listActivity(query: ActivityQuery = {}): Promise<ActivityEntry[]> {
  return invoke("list_activity", { query });
}

export function clearActivity(): Promise<void> {
  return invoke("clear_activity");
}

export type CommandSource = "typed" | "snippet" | "ai" | "voice" | "broadcast" | "palette";

export function logSessionCommand(
  sessionId: string,
  command: string,
  source: CommandSource,
): Promise<void> {
  return invoke("log_session_command", { sessionId, command, source });
}

export function respondHostKey(
  sessionId: string,
  accept: boolean,
): Promise<void> {
  return invoke("respond_host_key", { sessionId, accept });
}

// ---------- Sync (self-host + personal cloud) ----------

export interface SyncStatus {
  configured: boolean;
  logged_in: boolean;
  auth_disconnected: boolean;
  email: string | null;
  unlocked: boolean;
  vault_exists: boolean | null;
  remote_version: number | null;
  last_synced_version: number;
  plan: string;
  plan_name?: string;
  role?: string | null;
  storage_limit_bytes: number;
  cloud_used_bytes: number;
  local_estimated_bytes: number | null;
  storage_blocked: boolean;
}

export type SyncOutcome =
  | { status: "needs_setup" }
  | { status: "locked" }
  | { status: "in_sync"; version: number }
  | { status: "pushed"; version: number }
  | { status: "pulled"; version: number; settings: unknown }
  | { status: "conflict"; remote_version: number };

export interface ItemDiff {
  added: string[];
  removed: string[];
  modified: string[];
}

export interface VaultDiff {
  hosts: ItemDiff;
  keys: ItemDiff;
  groups: ItemDiff;
}

export type SyncPreview =
  | { status: "needs_setup" }
  | { status: "locked" }
  | { status: "in_sync"; version: number }
  | { status: "push"; remote_version: number; local: VaultDiff }
  | { status: "pull"; remote_version: number; remote: VaultDiff }
  | {
      status: "conflict";
      remote_version: number;
      local: VaultDiff;
      remote: VaultDiff;
    };

export function syncStatus(): Promise<SyncStatus> {
  return invoke("sync_status");
}

/**
 * Opens the system browser to sign in on the Azalea website, then receives the
 * session back on a one-shot loopback server. Resolves once signed in.
 */
let browserLoginGeneration = 0;
let browserLoginPending = false;
export function isBrowserLoginPending(): boolean {
  return browserLoginPending;
}
export async function syncBrowserLogin(): Promise<void> {
  const generation = ++browserLoginGeneration;
  browserLoginPending = true;
  window.dispatchEvent(
    new CustomEvent("azalea-browser-login", { detail: true }),
  );
  try {
    await invoke("sync_browser_login");
  } finally {
    if (generation === browserLoginGeneration) {
      browserLoginPending = false;
      window.dispatchEvent(
        new CustomEvent("azalea-browser-login", { detail: false }),
      );
    }
  }
}

export function syncCancelBrowserLogin(): Promise<void> {
  return invoke("sync_cancel_browser_login");
}

export function syncSubmitBrowserLoginCode(code: string): Promise<void> {
  return invoke("sync_submit_browser_login_code", { code });
}

export function syncPasswordLogin(
  email: string,
  password: string,
): Promise<void> {
  return withTwoFactor((totp_code) =>
    invoke("sync_password_login", {
      input: { email, password, totp_code: totp_code ?? null },
    }),
  );
}

export interface SelfHostProbe {
  ok: boolean;
  instance_name: string;
  version: string | null;
  has_web_ui: boolean;
  web_url: string | null;
  api_base_url?: string;
}

export function probeSelfhost(input: {
  baseUrl: string;
  webUrl?: string | null;
}): Promise<SelfHostProbe> {
  return invoke("probe_selfhost", {
    input: {
      base_url: input.baseUrl,
      web_url: input.webUrl ?? null,
    },
  });
}

export function syncLogout(): Promise<void> {
  return invoke("sync_logout");
}

export function syncSetupPassphrase(
  passphrase: string,
  settings: unknown,
): Promise<string> {
  return invoke("sync_setup_passphrase", { passphrase, settings });
}

export function syncUnlock(input: {
  passphrase?: string;
  recoveryKey?: string;
}): Promise<number> {
  return invoke("sync_unlock", {
    input: {
      passphrase: input.passphrase ?? null,
      recovery_key: input.recoveryKey ?? null,
    },
  });
}

export function syncPreview(settings: unknown): Promise<SyncPreview> {
  return invoke("sync_preview", { settings });
}

export function syncNow(
  settings: unknown,
  resolution?: "keep_local" | "keep_cloud",
): Promise<SyncOutcome> {
  return invoke("sync_now", { settings, resolution: resolution ?? null });
}

export type AccountKind =
  | "selfhost"
  | "offline"
  | "gdrive"
  | "onedrive"
  | "dropbox";

export function isPersonalCloudKind(
  kind: AccountKind | null | undefined,
): boolean {
  return kind === "gdrive" || kind === "onedrive" || kind === "dropbox";
}

export function isSyncAccountKind(
  kind: AccountKind | null | undefined,
): boolean {
  return kind != null && kind !== "offline";
}

export interface AccountRecord {
  id: string;
  kind: AccountKind;
  label: string;
  base_url: string | null;
  email: string | null;
  web_url: string | null;
}

export function listAccounts(): Promise<AccountRecord[]> {
  return invoke("list_accounts");
}

export function activeAccount(): Promise<AccountRecord | null> {
  return invoke("active_account");
}

export function accountsOnboarded(): Promise<boolean> {
  return invoke("accounts_onboarded");
}

export function setAccountsOnboarded(onboarded: boolean): Promise<void> {
  return invoke("set_accounts_onboarded", { onboarded });
}

export function addAccount(input: {
  kind: AccountKind;
  label: string;
  base_url?: string | null;
  web_url?: string | null;
}): Promise<AccountRecord> {
  return invoke("add_account", {
    input: {
      kind: input.kind,
      label: input.label,
      base_url: input.base_url ?? null,
      web_url: input.web_url ?? null,
    },
  });
}

export interface ConnectSelfhostResult {
  account: AccountRecord;
  vault_exists: boolean | null;
  email: string;
}

/** Login first; only creates/switches the profile after auth succeeds. */
export function connectSelfhost(input: {
  label: string;
  base_url: string;
  web_url?: string | null;
  email: string;
  password: string;
}): Promise<ConnectSelfhostResult> {
  return withTwoFactor((totp_code) =>
    invoke("connect_selfhost", {
      input: {
        label: input.label,
        base_url: input.base_url,
        web_url: input.web_url ?? null,
        email: input.email,
        password: input.password,
        totp_code: totp_code ?? null,
      },
    }),
  );
}

export interface ConnectPersonalCloudResult {
  account: AccountRecord;
  vault_exists: boolean | null;
  email: string | null;
}

/** OAuth to Google Drive / OneDrive / Dropbox, then create the profile. */
export function connectPersonalCloud(
  provider: "gdrive" | "onedrive" | "dropbox",
): Promise<ConnectPersonalCloudResult> {
  return invoke("connect_personal_cloud", {
    input: { provider },
  });
}

/** Re-run OAuth for the active personal cloud profile. */
export function reauthPersonalCloud(): Promise<void> {
  return invoke("reauth_personal_cloud");
}

export function renameAccount(
  id: string,
  label: string,
): Promise<AccountRecord> {
  return invoke("rename_account", { id, label });
}

export function switchAccount(id: string): Promise<AccountRecord> {
  return invoke("switch_account", { id });
}

export function removeAccount(id: string): Promise<AccountRecord> {
  return invoke("remove_account", { id });
}

export interface CopyAccountDataResult {
  hosts_imported: number;
  keys_imported: number;
  groups_imported: number;
  settings?: unknown;
}

/** Copy hosts/keys/groups from another profile into the active one. */
export function copyAccountData(
  fromId: string,
  replace = false,
): Promise<CopyAccountDataResult> {
  return invoke("copy_account_data", {
    input: { from_id: fromId, replace },
  });
}

export interface SshDirKeyCandidate {
  path: string;
  name: string;
  key_type: string | null;
  fingerprint: string | null;
  encrypted: boolean;
  already_imported: boolean;
}

export interface SshDirHostCandidate {
  name: string;
  hostname: string;
  port: number;
  username: string;
  identity_file: string | null;
  already_imported: boolean;
}

export interface SshDirScanResult {
  ssh_dir: string;
  exists: boolean;
  keys: SshDirKeyCandidate[];
  hosts: SshDirHostCandidate[];
}

export interface ImportSshDirResult {
  keys_imported: number;
  keys_skipped: number;
  keys_failed: string[];
  hosts_imported: number;
  hosts_skipped: number;
}

export function scanSshDir(): Promise<SshDirScanResult> {
  return invoke("scan_ssh_dir");
}

export function importSshDir(input: {
  key_paths: string[];
  hosts: SshDirHostCandidate[];
  passphrase?: string | null;
}): Promise<ImportSshDirResult> {
  return invoke("import_ssh_dir", {
    input: {
      key_paths: input.key_paths,
      hosts: input.hosts,
      passphrase: input.passphrase ?? null,
    },
  });
}

export function aiSetApiKey(providerId: string, apiKey: string): Promise<void> {
  return invoke("ai_set_api_key", { providerId, apiKey });
}

export function aiClearApiKey(providerId: string): Promise<void> {
  return invoke("ai_clear_api_key", { providerId });
}

export function aiApiKeyPresent(providerId: string): Promise<boolean> {
  return invoke("ai_api_key_present", { providerId });
}

export interface AiChatMessage {
  role: "system" | "user" | "assistant" | string;
  content: string;
}

export interface AiChatResult {
  content: string;
}

export function aiChat(input: {
  providerId: string;
  dialect: string;
  baseUrl: string;
  model: string;
  messages: AiChatMessage[];
}): Promise<AiChatResult> {
  return invoke("ai_chat", {
    input: {
      providerId: input.providerId,
      dialect: input.dialect,
      baseUrl: input.baseUrl,
      model: input.model,
      messages: input.messages,
    },
  });
}

export function aiChatStream(
  requestId: string,
  input: {
    providerId: string;
    dialect: string;
    baseUrl: string;
    model: string;
    messages: AiChatMessage[];
  },
  handlers: {
    onDelta: (text: string) => void;
    onDone: () => void;
    onError: (text: string) => void;
  },
): Promise<void> {
  let settled = false;
  const onEvent = new Channel<AiStreamEvent>();
  onEvent.onmessage = (payload) => {
    if (settled) return;
    if (payload.kind === "delta" && payload.text) {
      handlers.onDelta(payload.text);
      return;
    }
    if (payload.kind === "error") {
      if (settled) return;
      settled = true;
      handlers.onError(payload.text || "Stream failed");
      return;
    }
    if (payload.kind === "done") {
      if (settled) return;
      settled = true;
      handlers.onDone();
    }
  };

  return invoke("ai_chat_stream", {
    requestId,
    input: {
      providerId: input.providerId,
      dialect: input.dialect,
      baseUrl: input.baseUrl,
      model: input.model,
      messages: input.messages,
    },
    onEvent,
  }).then(() => {
    if (!settled) {
      settled = true;
      handlers.onDone();
    }
  });
}

export function aiChatCancel(requestId: string): Promise<void> {
  return invoke("ai_chat_cancel", { requestId });
}

export interface AiServerConfig {
  accountId: string;
  enabled: boolean;
  defaultModel: string;
  models: {
    id: string;
    label: string;
    dialect: "openai" | "anthropic";
    upstream_model: string;
  }[];
}

export function aiServerConfig(): Promise<AiServerConfig> {
  return invoke("ai_server_config");
}

export function aiWebSearch(
  requestId: string,
  provider: string,
  query: string,
  baseUrl = "",
): Promise<import("./ai").AiWebSource[]> {
  return invoke("ai_web_search", { requestId, provider, query, baseUrl });
}

export interface AiModelInfo {
  id: string;
  label: string;
}

export function aiListModels(
  providerId: string,
  baseUrl: string,
): Promise<AiModelInfo[]> {
  return invoke("ai_list_models", { providerId, baseUrl });
}

export type AiStreamEvent = {
  requestId: string;
  kind: "delta" | "done" | "error" | string;
  text?: string | null;
};
