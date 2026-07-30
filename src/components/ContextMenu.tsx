import { useEffect, useRef } from "react";
import type { SubtreeNode } from "../types";

export interface MenuState {
  node: SubtreeNode;
  x: number;
  y: number;
  /** For breadcrumbs: clicking already navigates, so no Expand entry. */
  hideExpand?: boolean;
}

export function ContextMenu({
  menu,
  allowTrash = true,
  inTrash = false,
  localActions = true,
  onClose,
  onExpand,
  onReveal,
  onTerminal,
  onCopyPath,
  onTrash,
}: {
  menu: MenuState;
  allowTrash?: boolean;
  inTrash?: boolean;
  /** False for remote scans: Finder/Terminal make no sense there. */
  localActions?: boolean;
  onClose: () => void;
  onExpand: (n: SubtreeNode) => void;
  onReveal: (n: SubtreeNode) => void;
  onTerminal: (n: SubtreeNode) => void;
  onCopyPath: (n: SubtreeNode) => void;
  onTrash: (n: SubtreeNode) => void;
}) {
  const ref = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const close = (e: MouseEvent) => {
      if (ref.current && !ref.current.contains(e.target as Node)) onClose();
    };
    const esc = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("mousedown", close);
    window.addEventListener("keydown", esc);
    return () => {
      window.removeEventListener("mousedown", close);
      window.removeEventListener("keydown", esc);
    };
  }, [onClose]);

  // Keep the menu inside the window
  const style: React.CSSProperties = {
    left: Math.min(menu.x, window.innerWidth - 280),
    top: Math.min(menu.y, window.innerHeight - 220),
  };

  const item = (label: string, action: () => void, danger = false, disabled = false) => (
    <button
      className={"menu-item" + (danger ? " danger" : "")}
      disabled={disabled}
      onClick={() => {
        onClose();
        action();
      }}
    >
      {label}
    </button>
  );

  return (
    <div className="context-menu" style={style} ref={ref}>
      {!menu.hideExpand &&
        item(`Expand “${menu.node.name}”`, () => onExpand(menu.node), false, !menu.node.isDir)}
      {localActions && item("Show in Finder", () => onReveal(menu.node))}
      {localActions && item("Open in Terminal", () => onTerminal(menu.node))}
      {item("Copy Path", () => onCopyPath(menu.node))}
      <div className="menu-sep" />
      {item(
        inTrash ? `Remove “${menu.node.name}” from Trash` : `Move “${menu.node.name}” to Trash`,
        () => onTrash(menu.node),
        !inTrash,
        !allowTrash || menu.node.id === 0,
      )}
    </div>
  );
}
