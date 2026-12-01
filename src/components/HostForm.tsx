import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { hasHostPassword, setHostPassword, sshConfigHosts, sshDir, type SshConfigHost } from "../api";
import type { RemoteHost } from "../settings";

const MAX_SUGGESTIONS = 12;

/** "user@hostname:port" for a config entry, omitting what it doesn't set. */
function describe(h: SshConfigHost): string {
  const target = `${h.user ? `${h.user}@` : ""}${h.hostName ?? h.alias}${h.port ? `:${h.port}` : ""}`;
  return h.identityFile ? `${target} · ${h.identityFile.split("/").pop()}` : target;
}

/** Add or edit a remote host: address, optional SSH key, optional password
 *  (stored in the login Keychain, not in settings). */
export function HostForm({
  initial,
  existing = [],
  onSave,
  onRemove,
  onCancel,
}: {
  initial?: RemoteHost;
  /** Hosts already saved, left out of the SSH config suggestions. */
  existing?: string[];
  onSave: (host: RemoteHost) => void;
  /** Editing only: delete this host (and its saved password). */
  onRemove?: () => void;
  onCancel: () => void;
}) {
  const [host, setHost] = useState(initial?.host ?? "");
  const [keyPath, setKeyPath] = useState(initial?.keyPath ?? "");
  const [password, setPassword] = useState("");
  const [hadPassword, setHadPassword] = useState(false);
  const [configHosts, setConfigHosts] = useState<SshConfigHost[]>([]);

  useEffect(() => {
    sshConfigHosts().then(setConfigHosts).catch(() => {});
  }, []);

  useEffect(() => {
    if (initial?.host) hasHostPassword(initial.host).then(setHadPassword).catch(() => {});
  }, [initial?.host]);

  const chooseKey = async () => {
    const dir = await sshDir().catch(() => undefined);
    const picked = await open({
      multiple: false,
      directory: false,
      defaultPath: dir,
      title: "Choose an SSH private key",
    });
    if (typeof picked === "string") setKeyPath(picked);
  };

  const save = () => {
    const h = host.trim();
    if (h === "") return;
    // Only touch the Keychain when the field was used: empty + previously
    // saved means "keep", explicit "Clear" wipes it.
    if (password !== "") void setHostPassword(h, password);
    onSave({ host: h, keyPath: keyPath.trim() || undefined });
  };

  const keyName = keyPath ? keyPath.split("/").pop() : null;

  // Aliases go to ssh as-is, so OpenSSH applies their HostName, User,
  // Port and IdentityFile itself.
  const query = host.trim().toLowerCase();
  const matches = configHosts
    .filter((h) => h.alias !== host.trim() && !existing.includes(h.alias))
    .filter(
      (h) =>
        query === "" ||
        h.alias.toLowerCase().includes(query) ||
        (h.hostName ?? "").toLowerCase().includes(query),
    );
  const suggestions = matches.slice(0, MAX_SUGGESTIONS);
  const hidden = matches.length - suggestions.length;

  return (
    <div className="host-form">
      <input
        className="ssh-input"
        autoFocus
        placeholder="user@host"
        value={host}
        onChange={(e) => setHost(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter") save();
          if (e.key === "Escape") onCancel();
        }}
      />
      {suggestions.length > 0 && (
        <div className="host-suggestions">
          <span className="host-suggestions-label">From SSH config:</span>
          {suggestions.map((h) => (
            <button
              key={h.alias}
              className="host-suggestion"
              title={describe(h)}
              onClick={() => setHost(h.alias)}
            >
              {h.alias}
            </button>
          ))}
          {hidden > 0 && <span className="host-suggestions-label">+{hidden} more — type to filter</span>}
        </div>
      )}
      <div className="host-form-row">
        <button className="ssh-go" onClick={chooseKey}>
          {keyName ? `Key: ${keyName}` : "Choose SSH Key…"}
        </button>
        {keyPath && (
          <button className="host-form-clear" title="Use default keys" onClick={() => setKeyPath("")}>
            ✕
          </button>
        )}
      </div>
      <div className="host-form-row">
        <input
          className="ssh-input"
          type="password"
          placeholder={hadPassword ? "Password saved (leave blank to keep)" : "Password (optional)"}
          value={password}
          onChange={(e) => setPassword(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") save();
            if (e.key === "Escape") onCancel();
          }}
        />
        {hadPassword && (
          <button
            className="host-form-clear"
            title="Remove saved password"
            onClick={() => {
              if (initial?.host) void setHostPassword(initial.host, null);
              setHadPassword(false);
              setPassword("");
            }}
          >
            ✕
          </button>
        )}
      </div>
      <p className="host-form-hint">
        Used for password logins and encrypted key passphrases. Saved in your login Keychain.
      </p>
      <div className="host-form-actions">
        {onRemove && (
          <button className="host-form-remove" onClick={onRemove}>
            Remove Host
          </button>
        )}
        <button onClick={onCancel}>Cancel</button>
        <button className="ssh-go" disabled={host.trim() === ""} onClick={save}>
          {initial ? "Save" : "Add"}
        </button>
      </div>
    </div>
  );
}
