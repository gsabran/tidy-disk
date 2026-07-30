import { open } from "@tauri-apps/plugin-dialog";
import { useEffect, useState } from "react";
import { hasHostPassword, setHostPassword, sshDir } from "../api";
import type { RemoteHost } from "../settings";

/** Add or edit a remote host: address, optional SSH key, optional password
 *  (stored in the login Keychain, not in settings). */
export function HostForm({
  initial,
  onSave,
  onRemove,
  onCancel,
}: {
  initial?: RemoteHost;
  onSave: (host: RemoteHost) => void;
  /** Editing only: delete this host (and its saved password). */
  onRemove?: () => void;
  onCancel: () => void;
}) {
  const [host, setHost] = useState(initial?.host ?? "");
  const [keyPath, setKeyPath] = useState(initial?.keyPath ?? "");
  const [password, setPassword] = useState("");
  const [hadPassword, setHadPassword] = useState(false);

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
