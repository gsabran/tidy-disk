import { useEffect, useMemo, useState } from "react";
import type { CloneDisplay, Settings } from "../settings";
import { Sunburst } from "../sunburst/Sunburst";
import { arcColor, THEME_OPTIONS, Theme } from "../sunburst/layout";
import type { SubtreeNode } from "../types";

const noop = () => {};

function n(
  id: number,
  name: string,
  size: number,
  children: SubtreeNode[] = [],
  extra?: Partial<SubtreeNode>,
): SubtreeNode {
  return {
    id,
    name,
    size,
    isDir: children.length > 0,
    aggregated: false,
    childCount: Math.max(children.length, 1),
    children,
    ...extra,
  };
}

/** Small fake scan illustrating every visual: depth, a clone copy, an
 *  aggregate, and free space (via capacityBytes below). */
function mockRoot(cloneDisplay: CloneDisplay): SubtreeNode {
  const G = 1e9;
  const cloneSize = cloneDisplay === "shrink" ? 0 : 180 * G;
  const children: SubtreeNode[] = [
    n(1, "Projects", 320 * G, [
      n(11, "app", 190 * G, [n(111, "src", 90 * G), n(112, "assets", 70 * G)]),
      n(12, "experiments", 80 * G),
    ]),
    n(2, "Media", 240 * G, [
      n(21, "Photos", 150 * G, [n(211, "2026", 110 * G)]),
      n(22, "Music", 60 * G),
    ]),
    ...(cloneSize > 0
      ? [
          n(3, "Projects copy", cloneSize, [n(31, "app", 110 * G)], {
            cloneOf: "/mock/Projects",
          }),
        ]
      : []),
    n(4, "Documents", 90 * G),
    {
      id: 0,
      name: "23 smaller items",
      size: 60 * G,
      isDir: false,
      aggregated: true,
      childCount: 23,
      children: [],
    },
  ];
  const total = children.reduce((s, c) => s + c.size, 0);
  return n(0, "Mock HD", total, children);
}

/** Little row of theme swatch colors for the dropdown options. */
function ThemeSwatches({ theme }: { theme: Theme }) {
  return (
    <span className="theme-swatches">
      {[30, 120, 210, 300].map((h) => (
        <span key={h} className="swatch" style={{ background: arcColor(h, 0, false, theme) }} />
      ))}
    </span>
  );
}

export function SettingsModal({
  settings,
  onChange,
  onClose,
}: {
  settings: Settings;
  onChange: (patch: Partial<Settings>) => void;
  onClose: () => void;
}) {
  const [themeOpen, setThemeOpen] = useState(false);
  const [hoverTheme, setHoverTheme] = useState<Theme | null>(null);
  const root = useMemo(() => mockRoot(settings.cloneDisplay), [settings.cloneDisplay]);
  const previewTheme = hoverTheme ?? settings.theme;

  useEffect(() => {
    const esc = (e: KeyboardEvent) => e.key === "Escape" && onClose();
    window.addEventListener("keydown", esc);
    return () => window.removeEventListener("keydown", esc);
  }, [onClose]);

  const seg = <T extends string>(
    value: T,
    options: { key: T; label: string }[],
    apply: (v: T) => void,
  ) => (
    <div className="seg-control">
      {options.map((o) => (
        <button
          key={o.key}
          className={"seg-option" + (o.key === value ? " active" : "")}
          onClick={() => apply(o.key)}
        >
          {o.label}
        </button>
      ))}
    </div>
  );

  const currentLabel = THEME_OPTIONS.find((t) => t.key === settings.theme)?.label ?? settings.theme;

  return (
    <div className="settings-screen">
      <header className="settings-header" data-tauri-drag-region>
        <h2>Settings</h2>
        <button className="settings-done" onClick={onClose}>
          Done
        </button>
      </header>

      <div className="settings-controls-row">
        <div className="settings-field">
          <label>Display</label>
          {seg(settings.chartMode, [
            { key: "circle" as const, label: "Sunburst" },
            { key: "line" as const, label: "Flame graph" },
          ], (v) => onChange({ chartMode: v }))}
        </div>

        <div className="settings-field">
          <label>Copies (APFS clones)</label>
          {seg(settings.cloneDisplay, [
            { key: "normal" as const, label: "Full color" },
            { key: "translucent" as const, label: "Translucent" },
            { key: "shrink" as const, label: "Count once" },
          ], (v) => onChange({ cloneDisplay: v }))}
        </div>

        <div className="settings-field">
          <label>Live updates</label>
          <label className="shrink-toggle" style={{ marginLeft: 0 }}>
            <input
              type="checkbox"
              checked={settings.watch}
              onChange={(e) => onChange({ watch: e.target.checked })}
            />
            Watch for changes
            <span className="help-icon">
              ?
              <span className="help-tip">
                After a scan completes, keeps watching the scanned folder (via macOS FSEvents) and
                updates sizes in place as files change — no rescan needed. Local scans only.
              </span>
            </span>
          </label>
        </div>

        <div className="settings-field">
          <label>Color theme</label>
          <div className="theme-dd">
            <button className="theme-dd-button" onClick={() => setThemeOpen(!themeOpen)}>
              <ThemeSwatches theme={settings.theme} />
              {currentLabel}
              <span className="theme-dd-caret">▾</span>
            </button>
            {themeOpen && (
              <div className="theme-dd-list" onMouseLeave={() => setHoverTheme(null)}>
                {THEME_OPTIONS.map((t) => (
                  <button
                    key={t.key}
                    className={"theme-dd-option" + (t.key === settings.theme ? " active" : "")}
                    onMouseEnter={() => setHoverTheme(t.key)}
                    onClick={() => {
                      onChange({ theme: t.key });
                      setThemeOpen(false);
                      setHoverTheme(null);
                    }}
                  >
                    <ThemeSwatches theme={t.key} />
                    {t.label}
                  </button>
                ))}
              </div>
            )}
          </div>
        </div>
      </div>

      <div className="settings-preview-full">
        <Sunburst
          root={root}
          mode={settings.chartMode}
          theme={previewTheme}
          cloneStyle={settings.cloneDisplay === "normal" ? "normal" : "translucent"}
          capacityBytes={1100e9}
          hoveredId={null}
          onHover={noop}
          onActivate={noop}
          onContextMenu={noop}
          onCenterClick={noop}
          canGoUp={false}
        />
        <div className="settings-preview-caption">Preview (mock data)</div>
      </div>
    </div>
  );
}
