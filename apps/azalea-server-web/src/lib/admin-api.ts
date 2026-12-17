import { apiRequest } from "./azalea-api";
import type { AdminPlan, AdminSettings, AdminUser } from "./admin-users";

const adminFetch = apiRequest;

export function listAdminUsers() {
  return adminFetch<AdminUser[]>("/v1/admin/users");
}

export function getAdminSettings() {
  return adminFetch<AdminSettings>("/v1/admin/settings");
}

export function patchAdminSettings(
  body: Partial<AdminSettings> & { captcha_secret_key?: string },
) {
  return adminFetch<AdminSettings>("/v1/admin/settings", {
    method: "PATCH",
    body: JSON.stringify(body),
  });
}

export function createAdminUser(input: {
  email: string;
  password: string;
  role: "user" | "admin";
  plan: string;
  quota_override_bytes?: number;
}) {
  return adminFetch<AdminUser>("/v1/admin/users", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function patchAdminUser(
  id: string,
  body: {
    disabled?: boolean;
    role?: "user" | "admin";
    plan?: string;
    password?: string;
    quota_override_bytes?: number;
    reset_quota?: boolean;
    reset_two_factor?: boolean;
  },
) {
  return adminFetch<{ ok: boolean }>(`/v1/admin/users/${id}`, {
    method: "PATCH",
    body: JSON.stringify(body),
  });
}

export interface ServerAiProvider {
  id: string;
  name: string;
  provider: string;
  dialect: "openai" | "anthropic";
  base_url: string;
  models: { id: string; label: string }[];
  key_configured: boolean;
}

export interface ServerAiSettings {
  enabled: boolean;
  default_model: string;
  requests_per_minute: number;
  max_output_tokens: number;
  providers: ServerAiProvider[];
}

export function getServerAiSettings() {
  return adminFetch<ServerAiSettings>("/v1/admin/ai");
}
export function saveServerAiSettings(
  input: Omit<ServerAiSettings, "providers"> & {
    providers: (ServerAiProvider & { api_key?: string; clear_key?: boolean })[];
  },
) {
  return adminFetch<ServerAiSettings>("/v1/admin/ai", {
    method: "PUT",
    body: JSON.stringify(input),
  });
}
export function getServerProviderModels(id: string) {
  return adminFetch<{ id: string; label: string }[]>(
    `/v1/admin/ai/providers/${encodeURIComponent(id)}/models`,
  );
}

export interface ServerUpdateStatus {
  version: string;
  revision: string;
  connected: boolean;
  request_pending?: boolean;
  phase: string;
  message: string;
  available?: boolean;
  check_id?: string;
  operation_id?: string;
  last_checked?: number;
  backup_id?: string;
  backup_created_at?: number;
  rollback_available?: boolean;
  images?: {
    service: string;
    image: string;
    version: string;
    revision: string;
    current_digest: string;
    latest_digest: string;
    available: boolean;
  }[];
}

export function getServerUpdateStatus() {
  return adminFetch<ServerUpdateStatus>("/v1/admin/updates");
}

export function requestServerUpdate(
  action: "check" | "apply" | "rollback",
  selection?: string,
) {
  return adminFetch<{ id: string; queued: boolean }>(
    `/v1/admin/updates/${action}`,
    {
      method: "POST",
      body: JSON.stringify({ selection }),
    },
  );
}

export function listAdminPlans() {
  return adminFetch<AdminPlan[]>("/v1/admin/plans");
}

export function createAdminPlan(input: {
  id: string;
  name: string;
  limit_bytes: number;
}) {
  return adminFetch<AdminPlan>("/v1/admin/plans", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function patchAdminPlan(
  id: string,
  input: { name: string; limit_bytes: number },
) {
  return adminFetch<AdminPlan>(`/v1/admin/plans/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: JSON.stringify(input),
  });
}

export function deleteAdminPlan(id: string) {
  return adminFetch<{ ok: boolean }>(
    `/v1/admin/plans/${encodeURIComponent(id)}`,
    { method: "DELETE" },
  );
}
