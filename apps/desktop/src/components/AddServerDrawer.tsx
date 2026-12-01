import { useEffect, useMemo, useState } from "react";
import { HOST_COLORS, type Host, type HostGroup, type HostOptions, type SshKey } from "@azalea/shared";
import {
  ChevronDown,
  EthernetPort,
  Folder,
  KeyRound,
  Network,
  Server,
  Save,
  Trash2,
  WindowClose,
} from "./icons";
import type { HostFormValues } from "../lib/utils";
import { parsePortInput, validateHostForm } from "../lib/utils";
import { hostColorLabels } from "../lib/hostColors";
import { Button } from "./ui/Button";
import { Checkbox } from "./ui/Checkbox";
import { Drawer } from "./ui/Drawer";
import { Input } from "./ui/Input";
import { Select } from "./ui/Select";

interface AddServerDrawerProps {
  open: boolean;
  host?: Host | null;
  /** All saved hosts, to pick a jump host from. */
  hosts: Host[];
  keys: SshKey[];
  groups: HostGroup[];
  initialValues?: Partial<HostFormValues>;
  defaultGroupId?: string | null;
  onClose: () => void;
  onSubmit: (values: HostFormValues, connectAfter: boolean) => Promise<void>;
  onDelete?: () => void;
}

const defaultValues: HostFormValues = {
  name: "",
  hostname: "",
  port: 22,
  username: "root",
  auth_type: "password",
  key_id: null,
  group_id: null,
  password: "",
  mac_address: "",
  options: {},
};

/** Hosts whose jump chain passes through `id`, which must not become its jump host. */
function dependsOn(hosts: Host[], candidate: Host, id: string): boolean {
  let next: string | null | undefined = candidate.id;
  for (let i = 0; i < 6 && next; i++) {
    if (next === id) return true;
    next = hosts.find((h) => h.id === next)?.options?.jump_host_id;
  }
  return false;
}

export function AddServerDrawer({
  open,
  host,
  hosts,
  keys,
  groups,
  initialValues,
  defaultGroupId,
  onClose,
  onSubmit,
  onDelete,
}: AddServerDrawerProps) {
  const [values, setValues] = useState<HostFormValues>(defaultValues);
  const [showAdvanced, setShowAdvanced] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [nameTouched, setNameTouched] = useState(false);
  const [tagDraft, setTagDraft] = useState("");

  const setOption = <K extends keyof HostOptions>(key: K, value: HostOptions[K]) =>
    setValues((prev) => ({ ...prev, options: { ...prev.options, [key]: value } }));

  const tags = values.options.tags ?? [];
  const addTags = (raw: string) => {
    const next = [...tags];
    for (const part of raw.split(",")) {
      const tag = part.trim().slice(0, 32);
      if (tag && !next.some((t) => t.toLowerCase() === tag.toLowerCase())) next.push(tag);
    }
    setOption("tags", next.slice(0, 12));
    setTagDraft("");
  };

  const jumpCandidates = useMemo(
    () => hosts.filter((h) => !host || !dependsOn(hosts, h, host.id)),
    [hosts, host],
  );

  useEffect(() => {
    if (!open) return;

    if (host) {
      setValues({
        name: host.name,
        hostname: host.hostname,
        port: host.port,
        username: host.username,
        auth_type: host.auth_type,
        key_id: host.key_id,
        group_id: host.group_id,
        password: "",
        mac_address: host.mac_address ?? "",
        options: host.options ?? {},
      });
    } else {
      setValues({
        ...defaultValues,
        ...initialValues,
        group_id: defaultGroupId ?? initialValues?.group_id ?? null,
      });
    }
    setError(null);
    setTagDraft("");
    setShowAdvanced(Boolean(host?.options?.jump_host_id || host?.options?.startup_command || host?.options?.use_agent || host?.options?.forward_agent));
    setNameTouched(false);
  }, [host, open, initialValues, defaultGroupId]);

  useEffect(() => {
    if (!host && !nameTouched && values.hostname && !values.name) {
      setValues((prev) => ({
        ...prev,
        name: values.hostname.split(".")[0] || values.hostname,
      }));
    }
  }, [values.hostname, values.name, host, nameTouched]);

  const isEdit = Boolean(host);

  const handleSubmit = async (connectAfter: boolean) => {
    const validationError = validateHostForm(values);
    if (validationError) {
      setError(validationError);
      return;
    }

    const keyId = values.key_id?.trim() || null;
    const hasPasswordInput = Boolean(values.password.trim());
    const authType: HostFormValues["auth_type"] = keyId
      ? "key"
      : hasPasswordInput
        ? "password"
        : "none";

    const finalValues: HostFormValues = {
      ...values,
      auth_type: authType,
      key_id: keyId,
      hostname: values.hostname.trim(),
      username: values.username.trim(),
      name: values.name.trim() || values.hostname.trim().split(".")[0] || values.hostname.trim(),
      options: {
        ...values.options,
        tags: tagDraft.trim() ? [...tags, ...tagDraft.split(",").map((t) => t.trim()).filter(Boolean)] : tags,
      },
    };

    try {
      setSaving(true);
      setError(null);
      await onSubmit(finalValues, connectAfter);
      onClose();
    } catch (err) {
      setError(String(err));
    } finally {
      setSaving(false);
    }
  };

  return (
    <Drawer
      open={open}
      title={isEdit ? "Edit server" : "Add server"}
      subtitle={isEdit ? "Update connection details" : "Save for one-click access"}
      onClose={onClose}
      footer={
        <>
          <Button variant="secondary" className="flex-1" onClick={onClose}>
            Cancel
          </Button>
          {!isEdit && (
            <Button
              variant="primary"
              className="flex-1 !gap-2.5"
              disabled={saving}
              onClick={() => void handleSubmit(true)}
            >
              <EthernetPort size={20} strokeWidth={2.25} />
              Save & Connect
            </Button>
          )}
          <Button
            className="flex-1"
            disabled={saving}
            onClick={() => void handleSubmit(false)}
          >
            <Save size={16} />
            {saving ? "Saving..." : isEdit ? "Save" : "Save only"}
          </Button>
        </>
      }
    >
      <div className="space-y-5">
        <h3 className="text-sm font-medium" style={{ color: "var(--text-secondary)" }}>
          Connection
        </h3>
        <Input
          label="Display name"
          hint="Shown in your host list"
          placeholder="My server"
          value={values.name}
          onChange={(e) => {
            setNameTouched(true);
            setValues((prev) => ({ ...prev, name: e.target.value }));
          }}
        />

        <div className="grid grid-cols-[1fr_80px] gap-3">
          <Input
            label="Address"
            placeholder="192.168.1.10 or server.example.com"
            value={values.hostname}
            onChange={(e) =>
              setValues((prev) => ({ ...prev, hostname: e.target.value }))
            }
          />
          <Input
            label="Port"
            type="text"
            inputMode="numeric"
            pattern="[0-9]*"
            placeholder="22"
            value={String(values.port)}
            onChange={(e) => {
              const next = parsePortInput(e.target.value);
              setValues((prev) => ({
                ...prev,
                port: next ?? prev.port,
              }));
            }}
          />
        </div>

        <Input
          label="Username"
          value={values.username}
          onChange={(e) =>
            setValues((prev) => ({ ...prev, username: e.target.value }))
          }
        />

        {groups.length > 0 && (
          <Select
            label="Group"
            icon={<Folder size={15} />}
            value={values.group_id ?? ""}
            onChange={(groupId) =>
              setValues((prev) => ({
                ...prev,
                group_id: groupId || null,
              }))
            }
            options={[
              { value: "", label: "No group", icon: <WindowClose size={15} /> },
              ...groups.map((g) => ({
                value: g.id,
                label: g.name,
                icon: <Folder size={15} />,
              })),
            ]}
          />
        )}

        <div className="flex flex-col gap-1.5">
          <span className="text-sm font-medium" style={{ color: "var(--text-secondary)" }}>
            Label color
          </span>
          <div className="flex flex-wrap gap-2" role="radiogroup" aria-label="Label color">
            <button
              type="button"
              role="radio"
              aria-checked={!values.options.color}
              onClick={() => setOption("color", null)}
              className="hover-subtle transition-ui rounded-lg border px-2.5 py-1.5 text-xs"
              style={{
                borderColor: !values.options.color ? "var(--accent)" : "var(--border-subtle)",
                color: "var(--text-secondary)",
              }}
            >
              None
            </button>
            {HOST_COLORS.map((color) => {
              const selected = values.options.color === color;
              return (
                <button
                  key={color}
                  type="button"
                  role="radio"
                  aria-checked={selected}
                  aria-label={hostColorLabels[color]}
                  title={hostColorLabels[color]}
                  onClick={() => setOption("color", color)}
                  className="transition-ui flex h-8 w-8 items-center justify-center rounded-lg border"
                  style={{ borderColor: selected ? "var(--text)" : "var(--border-subtle)" }}
                >
                  <span
                    className="h-4 w-4 rounded-full"
                    style={{ background: `var(--host-${color})` }}
                  />
                </button>
              );
            })}
          </div>
          <span className="text-xs" style={{ color: "var(--text-muted)" }}>
            Marks the host and its terminal tabs, for example red for production.
          </span>
        </div>

        <div className="flex flex-col gap-1.5">
          <span className="text-sm font-medium" style={{ color: "var(--text-secondary)" }}>
            Tags
          </span>
          <div
            className="flex flex-wrap items-center gap-1.5 rounded-lg border px-2 py-2"
            style={{ background: "var(--bg-input)", borderColor: "var(--border-subtle)" }}
          >
            {tags.map((tag) => (
              <span
                key={tag}
                className="inline-flex items-center gap-1 rounded-md border px-2 py-0.5 text-xs"
                style={{ borderColor: "var(--border-subtle)", color: "var(--text-secondary)" }}
              >
                {tag}
                <button
                  type="button"
                  aria-label={`Remove tag ${tag}`}
                  onClick={() => setOption("tags", tags.filter((t) => t !== tag))}
                  style={{ color: "var(--text-muted)" }}
                >
                  <WindowClose size={12} />
                </button>
              </span>
            ))}
            <input
              value={tagDraft}
              onChange={(e) => {
                if (e.target.value.includes(",")) addTags(e.target.value);
                else setTagDraft(e.target.value);
              }}
              onKeyDown={(e) => {
                if (e.key === "Enter" && tagDraft.trim()) {
                  e.preventDefault();
                  addTags(tagDraft);
                }
                if (e.key === "Backspace" && !tagDraft && tags.length) {
                  setOption("tags", tags.slice(0, -1));
                }
              }}
              onBlur={() => tagDraft.trim() && addTags(tagDraft)}
              placeholder={tags.length ? "" : "web, prod, eu-west"}
              aria-label="Add a tag"
              className="min-w-[6rem] flex-1 bg-transparent px-1 py-0.5 text-sm outline-none placeholder:opacity-50"
              style={{ color: "var(--text)" }}
            />
          </div>
          <span className="text-xs" style={{ color: "var(--text-muted)" }}>
            Press Enter or comma to add. Search finds hosts by tag.
          </span>
        </div>

        <label className="flex flex-col gap-1.5">
          <span className="text-sm font-medium" style={{ color: "var(--text-secondary)" }}>
            Notes
          </span>
          <textarea
            value={values.options.notes ?? ""}
            onChange={(e) => setOption("notes", e.target.value)}
            rows={3}
            maxLength={4000}
            placeholder="Anything worth remembering about this server"
            className="transition-ui w-full resize-y rounded-lg border px-3.5 py-3 text-sm outline-none placeholder:opacity-50 focus:border-[var(--accent)]"
            style={{
              background: "var(--bg-input)",
              borderColor: "var(--border-subtle)",
              color: "var(--text)",
            }}
          />
        </label>

        <h3
          className="border-t pt-5 text-sm font-medium"
          style={{ color: "var(--text-secondary)", borderColor: "var(--border-subtle)" }}
        >
          Authentication
        </h3>
        <Input
          label="Password"
          type="password"
          placeholder={isEdit ? "Leave blank to keep current" : "Optional"}
          hint={isEdit ? undefined : "Optional; you can use an SSH key instead"}
          value={values.password}
          onChange={(e) =>
            setValues((prev) => ({ ...prev, password: e.target.value }))
          }
        />

        {keys.length === 0 ? (
          <div
            className="rounded-lg border px-3.5 py-3 text-sm"
            style={{
              borderColor: "var(--border-subtle)",
              color: "var(--text-muted)",
              background: "var(--bg-card)",
            }}
          >
            <span className="mb-1 block font-medium" style={{ color: "var(--text-secondary)" }}>
              SSH key
            </span>
            No SSH keys yet. Save this host and pick a key when connecting.
          </div>
        ) : (
          <Select
            label="SSH key"
            value={values.key_id ?? ""}
            placeholder="Optional - choose when connecting"
            onChange={(keyId) =>
              setValues((prev) => ({
                ...prev,
                key_id: keyId || null,
              }))
            }
            options={[
              {
                value: "",
                label: "None - choose when connecting",
                icon: <WindowClose size={15} />,
              },
              ...keys.map((key) => ({
                value: key.id,
                label: key.name,
                icon: <KeyRound size={15} />,
              })),
            ]}
          />
        )}

        <button
          type="button"
          onClick={() => setShowAdvanced((v) => !v)}
          className="transition-ui flex items-center gap-1 text-sm"
          style={{ color: "var(--text-muted)" }}
        >
          <ChevronDown
            size={16}
            className={`transition-transform ${showAdvanced ? "rotate-180" : ""}`}
          />
          Advanced
        </button>

        {showAdvanced && (
          <div className="space-y-5">
            <Select
              label="Jump host"
              icon={<Network size={15} />}
              value={values.options.jump_host_id ?? ""}
              onChange={(id) => setOption("jump_host_id", id || null)}
              options={[
                { value: "", label: "Connect directly", icon: <WindowClose size={15} /> },
                ...jumpCandidates.map((h) => ({
                  value: h.id,
                  label: h.name,
                  icon: <Server size={15} />,
                })),
              ]}
            />
            <p className="-mt-3 text-xs" style={{ color: "var(--text-muted)" }}>
              Reach this server through a bastion, like ProxyJump. The jump host signs in with its own saved credentials.
            </p>

            <Checkbox
              label="Use the SSH agent"
              description="Offer keys from ssh-agent, 1Password, Bitwarden or Pageant. Always tried when the host has no key or password."
              checked={Boolean(values.options.use_agent)}
              onChange={(on) => setOption("use_agent", on)}
            />
            <Checkbox
              label="Forward agent"
              description="Lets this server use your keys, for example for git pull. Only turn it on for servers you trust: anyone with root there can use your keys while you are connected."
              checked={Boolean(values.options.forward_agent)}
              onChange={(on) => setOption("forward_agent", on)}
            />

            <Input
              label="Startup command"
              hint="Typed into the shell once it is ready, for example tmux attach or cd /srv/app"
              placeholder="Optional"
              value={values.options.startup_command ?? ""}
              onChange={(e) => setOption("startup_command", e.target.value)}
            />

            <Input
              label="MAC address"
              hint="For Wake-on-LAN when the server is offline"
              placeholder="AA:BB:CC:DD:EE:FF"
              value={values.mac_address}
              onChange={(e) =>
                setValues((prev) => ({ ...prev, mac_address: e.target.value }))
              }
            />
          </div>
        )}

        {groups.length === 0 && (
          <p className="text-xs" style={{ color: "var(--text-muted)" }}>
            Groups keep a long host list tidy. Create one from the Hosts page.
          </p>
        )}

        {error && (
          <p
            role="alert"
            className="rounded-lg border px-3.5 py-2.5 text-sm"
            style={{
              color: "var(--danger)",
              borderColor: "color-mix(in srgb, var(--danger) 40%, transparent)",
              background: "color-mix(in srgb, var(--danger) 10%, transparent)",
            }}
          >
            {error}
          </p>
        )}

        {isEdit && onDelete && (
          <div
            className="border-t pt-5"
            style={{ borderColor: "var(--border-subtle)" }}
          >
            <Button
              variant="danger"
              className="w-full"
              disabled={saving}
              onClick={onDelete}
            >
              <Trash2 size={16} />
              Delete server
            </Button>
          </div>
        )}
      </div>
    </Drawer>
  );
}
