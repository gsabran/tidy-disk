import { Fragment, ReactNode, useEffect, useRef, useState } from "react";
import type { AssistantChat } from "../assistant";
import type { AssistantContext } from "../types";

const SUGGESTIONS = [
  "What's taking the most space?",
  "Find caches I can safely delete",
  "Find old build artifacts (node_modules, target, DerivedData)",
];

const TOOL_LABELS: Record<string, string> = {
  scan: "Scanned",
  stage_for_deletion: "Moved to Trash",
  unstage: "Removed from Trash",
  list_staged: "Checked the Trash",
};

/** Minimal inline markdown: `code` and **bold**. */
function renderInline(text: string): ReactNode {
  return text.split(/(`[^`\n]+`|\*\*[^*\n]+\*\*)/g).map((part, i) => {
    if (part.startsWith("`") && part.endsWith("`") && part.length > 1)
      return <code key={i}>{part.slice(1, -1)}</code>;
    if (part.startsWith("**") && part.endsWith("**") && part.length > 3)
      return <strong key={i}>{part.slice(2, -2)}</strong>;
    return <Fragment key={i}>{part}</Fragment>;
  });
}

/** Floating button that opens the chat. Hidden when no agent is installed. */
export function AssistantFab({ chat, onOpen }: { chat: AssistantChat; onOpen: () => void }) {
  if (!chat.provider) return null;
  return (
    <button className="assistant-fab" title="Ask AI to free up space" onClick={onOpen}>
      <svg viewBox="0 0 24 24" width="18" height="18">
        <path
          d="M12 3l1.8 4.7L18.5 9.5l-4.7 1.8L12 16l-1.8-4.7L5.5 9.5l4.7-1.8zM18.5 15l.9 2.1 2.1.9-2.1.9-.9 2.1-.9-2.1-2.1-.9 2.1-.9z"
          fill="currentColor"
        />
      </svg>
      {chat.busy && <span className="assistant-fab-dot" />}
    </button>
  );
}

/** Chat drawer over the sidebar: talk with the local agent, which scans
 *  and stages items in the Trash. */
export function AssistantPanel({
  chat,
  getContext,
  onClose,
}: {
  chat: AssistantChat;
  /** Snapshot of what the explorer shows, attached to each message. */
  getContext: () => AssistantContext | null;
  onClose: () => void;
}) {
  const [draft, setDraft] = useState("");
  const listRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLTextAreaElement>(null);
  const installed = chat.providers?.filter((p) => p.path) ?? [];

  useEffect(() => {
    listRef.current?.scrollTo({ top: listRef.current.scrollHeight });
  }, [chat.entries, chat.busy]);

  useEffect(() => inputRef.current?.focus(), []);

  const submit = (text = draft) => {
    if (chat.busy || text.trim() === "") return;
    chat.send(text, getContext());
    setDraft("");
  };

  return (
    <aside className="assistant-panel">
      <div className="assistant-header">
        <span className="sidebar-title">Assistant</span>
        {installed.length > 1 ? (
          <select
            className="assistant-provider"
            value={chat.provider ?? ""}
            title="Switching agents starts a new conversation"
            onChange={(e) => chat.reset(e.target.value as typeof installed[number]["id"])}
          >
            {installed.map((p) => (
              <option key={p.id} value={p.id}>
                {p.label}
              </option>
            ))}
          </select>
        ) : (
          <span className="assistant-provider-label">{installed[0]?.label}</span>
        )}
        <button
          className="assistant-icon-btn"
          title="New conversation"
          disabled={chat.entries.length === 0}
          onClick={() => chat.reset()}
        >
          <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden>
            <path
              d="M3.2 8.6A4.9 4.9 0 1 0 4.6 4.6M3 2.6v3h3"
              fill="none"
              stroke="currentColor"
              strokeWidth="1.5"
              strokeLinecap="round"
              strokeLinejoin="round"
            />
          </svg>
        </button>
        <button className="assistant-icon-btn" title="Close" onClick={onClose}>
          <svg viewBox="0 0 16 16" width="12" height="12" aria-hidden>
            <path d="M3.5 3.5l9 9M12.5 3.5l-9 9" stroke="currentColor" strokeWidth="1.6" strokeLinecap="round" />
          </svg>
        </button>
      </div>

      <div className="assistant-messages" ref={listRef}>
        {chat.entries.length === 0 && (
          <div className="assistant-empty">
            <p>
              Ask {installed.find((p) => p.id === chat.provider)?.label ?? "the assistant"} to find
              space you can reclaim. It can scan and move items to the Trash, but only you can
              empty it.
            </p>
            {SUGGESTIONS.map((s) => (
              <button key={s} className="assistant-suggestion" onClick={() => submit(s)}>
                {s}
              </button>
            ))}
          </div>
        )}
        {chat.entries.map((e) => {
          switch (e.role) {
            case "user":
              return (
                <div key={e.id} className="assistant-msg user">
                  {e.text}
                </div>
              );
            case "assistant":
              return (
                <div key={e.id} className="assistant-msg agent">
                  {renderInline(e.text)}
                </div>
              );
            case "tool":
              return (
                <div key={e.id} className="assistant-tool" title={e.detail}>
                  <span className="assistant-tool-name">{TOOL_LABELS[e.name] ?? e.name}</span>
                  <span className="assistant-tool-detail">
                    {e.detail || (e.name === "scan" ? "the open scan" : "")}
                  </span>
                </div>
              );
            case "error":
              return (
                <div key={e.id} className="assistant-error">
                  {e.text}
                </div>
              );
          }
        })}
        {chat.busy && (
          <div className="assistant-thinking">
            <span />
            <span />
            <span />
          </div>
        )}
      </div>

      <div className="assistant-input">
        <textarea
          ref={inputRef}
          rows={2}
          placeholder="Ask about your disk…"
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
              e.preventDefault();
              submit();
            } else if (e.key === "Escape") {
              onClose();
            }
          }}
        />
        {chat.busy ? (
          <button className="assistant-send stop" onClick={chat.stop}>
            Stop
          </button>
        ) : (
          <button className="assistant-send" disabled={draft.trim() === ""} onClick={() => submit()}>
            Send
          </button>
        )}
      </div>
    </aside>
  );
}
