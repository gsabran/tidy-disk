import { useCallback, useEffect, useRef, useState } from "react";
import {
  assistantProviders,
  assistantReset,
  assistantSend,
  assistantStop,
  onAssistantEvent,
} from "./api";
import type { AssistantContext, AssistantProvider, ProviderInfo } from "./types";

type ChatItem =
  | { role: "user" | "assistant"; text: string }
  | { role: "tool"; name: string; detail: string }
  | { role: "error"; text: string };

export type ChatEntry = ChatItem & { id: number };

export interface AssistantChat {
  /** Installed agents; null while detecting. */
  providers: ProviderInfo[] | null;
  provider: AssistantProvider | null;
  entries: ChatEntry[];
  busy: boolean;
  /** Send a message with a snapshot of what the UI shows. */
  send: (text: string, context: AssistantContext | null) => void;
  stop: () => void;
  /** Forget the conversation (and switch agent, if given). */
  reset: (provider?: AssistantProvider) => void;
}

let nextEntryId = 1;

/** Chat with the local coding agent. Lives at the app level so the
 *  conversation survives leaving the explorer. */
export function useAssistant(
  preferred: AssistantProvider | undefined,
  onPreferredChange: (p: AssistantProvider) => void,
): AssistantChat {
  const [providers, setProviders] = useState<ProviderInfo[] | null>(null);
  const [entries, setEntries] = useState<ChatEntry[]>([]);
  const [busy, setBusy] = useState(false);
  /** Events from conversations older than this were reset away. */
  const minSession = useRef(0);
  const lastSession = useRef(0);

  useEffect(() => {
    assistantProviders()
      .then(setProviders)
      .catch(() => setProviders([]));
  }, []);

  const installed = providers?.filter((p) => p.path) ?? [];
  const provider =
    installed.find((p) => p.id === preferred)?.id ?? installed[0]?.id ?? null;

  const push = useCallback((e: ChatItem) => {
    setEntries((cur) => [...cur, { ...e, id: nextEntryId++ }]);
  }, []);

  useEffect(() => {
    const sub = onAssistantEvent((e) => {
      if (e.session < minSession.current) return;
      lastSession.current = Math.max(lastSession.current, e.session);
      switch (e.kind) {
        case "text":
          push({ role: "assistant", text: e.text });
          break;
        case "tool":
          push({ role: "tool", name: e.name, detail: e.detail });
          break;
        case "error":
          push({ role: "error", text: e.message });
          break;
        case "idle":
          setBusy(false);
          break;
      }
    });
    return () => {
      sub.then((un) => un());
    };
  }, [push]);

  const send = useCallback(
    (text: string, context: AssistantContext | null) => {
      if (!provider || text.trim() === "") return;
      push({ role: "user", text: text.trim() });
      setBusy(true);
      assistantSend(provider, text.trim(), context)
        .then((id) => {
          lastSession.current = Math.max(lastSession.current, id);
        })
        .catch((err) => {
          push({ role: "error", text: String(err) });
          setBusy(false);
        });
    },
    [provider, push],
  );

  const stop = useCallback(() => {
    void assistantStop();
  }, []);

  const reset = useCallback(
    (next?: AssistantProvider) => {
      void assistantReset();
      minSession.current = lastSession.current + 1;
      setEntries([]);
      setBusy(false);
      if (next) onPreferredChange(next);
    },
    [onPreferredChange],
  );

  return { providers, provider, entries, busy, send, stop, reset };
}
