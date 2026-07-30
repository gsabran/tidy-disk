import { useEffect, useRef, useState } from "react";

/** Floating search control: a magnifier button that expands into an input
 *  on hover/click, collapsing again when empty and unfocused. */
export function SearchFab({
  query,
  onQuery,
}: {
  query: string;
  onQuery: (q: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const expanded = open || query.length > 0;

  useEffect(() => {
    if (open) inputRef.current?.focus();
  }, [open]);

  return (
    <div
      className={"search-fab" + (expanded ? " open" : "")}
      onMouseEnter={() => setOpen(true)}
      onMouseLeave={() => {
        if (query.length === 0) setOpen(false);
      }}
      onClick={() => setOpen(true)}
    >
      <svg className="search-icon" viewBox="0 0 24 24" width="18" height="18">
        <circle cx="10.5" cy="10.5" r="6.5" fill="none" stroke="currentColor" strokeWidth="2" />
        <line x1="15.5" y1="15.5" x2="21" y2="21" stroke="currentColor" strokeWidth="2" strokeLinecap="round" />
      </svg>
      <input
        ref={inputRef}
        className="search-input"
        placeholder="Search name or path…"
        value={query}
        onChange={(e) => onQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") {
            onQuery("");
            setOpen(false);
            (e.target as HTMLInputElement).blur();
          }
        }}
      />
      {query.length > 0 && (
        <button className="search-clear" onClick={() => onQuery("")}>
          ✕
        </button>
      )}
    </div>
  );
}
