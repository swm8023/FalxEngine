import React, { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon } from "@/components/Icon";
import type { PropertyChoice } from "@/core/propertySchema";

export const ToggleSwitch: React.FC<{
  id?: string;
  label?: string;
  checked: boolean;
  disabled?: boolean;
  onChange: (next: boolean) => void;
}> = ({ id, label, checked, disabled, onChange }) => (
  <label className="prop-toggle">
    <input
      id={id}
      type="checkbox"
      role="switch"
      aria-label={label}
      disabled={disabled}
      checked={checked}
      onChange={(e) => onChange(e.target.checked)}
    />
  </label>
);

export const SegmentedControl: React.FC<{
  id?: string;
  label?: string;
  value: string | number;
  choices: PropertyChoice[];
  disabled?: boolean;
  onChange: (next: string | number) => void;
}> = ({ id, label, value, choices, disabled, onChange }) => (
  <div id={id} className="prop-segmented" role="radiogroup" aria-label={label}>
    {choices.map((ch) => {
      const active = String(ch.value) === String(value);
      return (
        <button
          key={String(ch.value)}
          type="button"
          role="radio"
          aria-checked={active}
          disabled={disabled}
          className={`prop-seg-btn${active ? " active" : ""}`}
          onClick={() => !active && onChange(ch.value)}
        >
          {ch.label}
        </button>
      );
    })}
  </div>
);

export const SelectInput: React.FC<{
  id?: string;
  label?: string;
  value: string | number;
  choices: PropertyChoice[];
  disabled?: boolean;
  placeholder?: string;
  searchable?: boolean;
  onChange: (next: string | number) => void;
}> = ({
  id,
  label,
  value,
  choices,
  disabled = false,
  placeholder = "请选择…",
  searchable = choices.length > 6,
  onChange,
}) => {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [pos, setPos] = useState({ left: 0, top: 0, width: 180 });
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);

  const selected = choices.find((c) => String(c.value) === String(value));
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return choices;
    return choices.filter(
      (c) => c.label.toLowerCase().includes(q) || String(c.value).toLowerCase().includes(q)
    );
  }, [choices, query]);

  useLayoutEffect(() => {
    if (!open || !triggerRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    const width = Math.max(rect.width, 190);
    const estH = Math.min(276, filtered.length * 29 + (searchable ? 44 : 20));
    const left = Math.max(8, Math.min(window.innerWidth - width - 8, rect.left));
    const top =
      rect.bottom + estH + 8 < window.innerHeight
        ? rect.bottom + 3
        : Math.max(8, rect.top - estH - 3);
    setPos({ left, top, width });
  }, [open, filtered.length, searchable]);

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    searchRef.current?.focus();
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (popRef.current?.contains(t) || triggerRef.current?.contains(t)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        type="button"
        className="prop-select-trigger"
        data-value={String(value)}
        disabled={disabled}
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        onClick={() => !disabled && setOpen((v) => !v)}
      >
        <span className="prop-select-trigger-label">
          {selected ? selected.label : value !== "" && value != null ? String(value) : placeholder}
        </span>
        <Icon name="chevronDown" size="sm" style={{ color: "var(--text-muted)" }} />
      </button>
      {open &&
        createPortal(
          <div
            ref={popRef}
            className="prop-popover"
            role="listbox"
            style={{ left: pos.left, top: pos.top, width: pos.width }}
          >
            {searchable && (
              <div className="search-wrap">
                <Icon name="search" size="sm" />
                <input
                  ref={searchRef}
                  type="search"
                  placeholder="搜索选项…"
                  value={query}
                  onChange={(e) => setQuery(e.target.value)}
                />
              </div>
            )}
            <div className="prop-picker-list">
              {filtered.length === 0 ? (
                <div style={{ padding: "8px 6px", color: "var(--text-muted)", fontSize: 11 }}>
                  无匹配选项
                </div>
              ) : (
                filtered.map((ch) => {
                  const active = String(ch.value) === String(value);
                  return (
                    <button
                      key={String(ch.value)}
                      type="button"
                      role="option"
                      data-option-value={String(ch.value)}
                      aria-selected={active}
                      className={`prop-picker-item${active ? " active" : ""}`}
                      onClick={() => {
                        setOpen(false);
                        if (!active) onChange(ch.value);
                      }}
                    >
                      <span style={{ flex: 1, overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                        {ch.label}
                      </span>
                      {active && <Icon name="check" size="sm" />}
                    </button>
                  );
                })
              )}
            </div>
          </div>,
          document.body
        )}
    </>
  );
};

export const BitflagsInput: React.FC<{
  id?: string;
  label?: string;
  value: number;
  flags: string[];
  disabled?: boolean;
  compactPills?: boolean;
  onChange: (next: number) => void;
}> = ({ id, label, value, flags, disabled = false, compactPills, onChange }) => {
  const mask = Number.isFinite(value) ? value >>> 0 : 0;
  const [open, setOpen] = useState(false);
  const [pos, setPos] = useState({ left: 0, top: 0, width: 220 });
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);

  const usePills = compactPills ?? flags.length <= 4;

  useLayoutEffect(() => {
    if (!open || !triggerRef.current) return;
    const rect = triggerRef.current.getBoundingClientRect();
    const width = Math.max(rect.width, 210);
    const estH = Math.min(280, flags.length * 27 + 52);
    const left = Math.max(8, Math.min(window.innerWidth - width - 8, rect.left));
    const top =
      rect.bottom + estH + 8 < window.innerHeight
        ? rect.bottom + 3
        : Math.max(8, rect.top - estH - 3);
    setPos({ left, top, width });
  }, [open, flags.length]);

  useEffect(() => {
    if (!open) return;
    const onDown = (e: MouseEvent) => {
      const t = e.target as Node;
      if (popRef.current?.contains(t) || triggerRef.current?.contains(t)) return;
      setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") setOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [open]);

  if (usePills) {
    return (
      <div id={id} className="prop-bit-pills" role="group" aria-label={label}>
        {flags.map((flag, bit) => {
          const on = Boolean(mask & (1 << bit));
          return (
            <button
              key={flag}
              type="button"
              disabled={disabled}
              aria-pressed={on}
              className={`prop-bit-pill${on ? " active" : ""}`}
              onClick={() => onChange((on ? mask & ~(1 << bit) : mask | (1 << bit)) >>> 0)}
            >
              {flag}
            </button>
          );
        })}
      </div>
    );
  }

  const allMask = flags.length >= 32 ? 0xffffffff : ((1 << flags.length) - 1) >>> 0;
  const activeNames = flags.filter((_, bit) => Boolean(mask & (1 << bit)));
  const summary =
    activeNames.length === 0
      ? "无 (0)"
      : activeNames.length === flags.length
      ? "全部层"
      : activeNames.length <= 2
      ? activeNames.join(", ")
      : `${activeNames[0]} 等 ${activeNames.length} 层`;

  return (
    <>
      <button
        ref={triggerRef}
        id={id}
        type="button"
        className="prop-select-trigger"
        disabled={disabled}
        aria-label={label}
        aria-expanded={open}
        onClick={() => !disabled && setOpen((v) => !v)}
      >
        <Icon name="layers" size="sm" style={{ color: "var(--accent-hover)" }} />
        <span className="prop-select-trigger-label">{summary}</span>
        <span style={{ fontFamily: "var(--font-mono)", fontSize: 10, color: "var(--text-muted)" }}>
          0x{mask.toString(16).toUpperCase()}
        </span>
      </button>
      {open &&
        createPortal(
          <div
            ref={popRef}
            className="prop-popover"
            style={{ left: pos.left, top: pos.top, width: pos.width }}
          >
            <div style={{ display: "flex", gap: 4 }}>
              <button
                type="button"
                className="btn xs"
                style={{ flex: 1 }}
                onClick={() => onChange(allMask)}
              >
                全选
              </button>
              <button
                type="button"
                className="btn xs"
                style={{ flex: 1 }}
                onClick={() => onChange(0)}
              >
                清空
              </button>
            </div>
            <div className="prop-picker-list">
              {flags.map((flag, bit) => {
                const on = Boolean(mask & (1 << bit));
                return (
                  <button
                    key={flag}
                    type="button"
                    className={`prop-picker-item${on ? " active" : ""}`}
                    onClick={() =>
                      onChange((on ? mask & ~(1 << bit) : mask | (1 << bit)) >>> 0)
                    }
                  >
                    <input type="checkbox" readOnly checked={on} style={{ pointerEvents: "none" }} />
                    <span style={{ flex: 1 }}>{flag}</span>
                    <span style={{ fontFamily: "var(--font-mono)", fontSize: 10, color: "var(--text-muted)" }}>
                      #{bit}
                    </span>
                  </button>
                );
              })}
            </div>
          </div>,
          document.body
        )}
    </>
  );
};

export const StringInput: React.FC<{
  id?: string;
  label?: string;
  value: string;
  multiline?: boolean;
  disabled?: boolean;
  placeholder?: string;
  onCommit: (next: string) => void;
}> = ({ id, label, value, multiline = false, disabled = false, placeholder, onCommit }) => {
  const [draft, setDraft] = useState<string | null>(null);
  const shown = draft ?? value;

  if (multiline) {
    return (
      <textarea
        id={id}
        aria-label={label}
        disabled={disabled}
        placeholder={placeholder}
        rows={3}
        style={{
          width: "100%",
          minHeight: 58,
          resize: "vertical",
          background: "var(--surface-0)",
          border: "1px solid var(--border-default)",
          borderRadius: "var(--radius-sm)",
          padding: "5px 7px",
          fontSize: 11.5,
          lineHeight: 1.45,
        }}
        value={shown}
        onChange={(e) => setDraft(e.target.value)}
        onBlur={() => {
          const next = draft;
          setDraft(null);
          if (next !== null && next !== value) onCommit(next);
        }}
      />
    );
  }

  return (
    <input
      id={id}
      aria-label={label}
      type="text"
      disabled={disabled}
      placeholder={placeholder}
      style={{ width: "100%", height: 24, fontSize: 11.5 }}
      value={shown}
      onChange={(e) => setDraft(e.target.value)}
      onBlur={() => {
        const next = draft;
        setDraft(null);
        if (next !== null && next !== value) onCommit(next);
      }}
      onKeyDown={(e) => {
        if (e.key === "Enter") e.currentTarget.blur();
        if (e.key === "Escape") {
          setDraft(null);
          e.currentTarget.blur();
        }
      }}
    />
  );
};
