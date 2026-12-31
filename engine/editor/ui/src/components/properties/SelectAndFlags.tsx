import React, { useEffect, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { Popover } from "@/components/ui/Popover";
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
  const [activeIdx, setActiveIdx] = useState(0);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  const selected = choices.find((c) => String(c.value) === String(value));
  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return choices;
    return choices.filter(
      (c) => c.label.toLowerCase().includes(q) || String(c.value).toLowerCase().includes(q)
    );
  }, [choices, query]);

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    const idx = filtered.findIndex((c) => String(c.value) === String(value));
    setActiveIdx(idx >= 0 ? idx : 0);
    const win = triggerRef.current?.ownerDocument?.defaultView ?? window;
    const raf = win.requestAnimationFrame(() => {
      if (searchable) searchRef.current?.focus({ preventScroll: true });
      else popRef.current?.focus({ preventScroll: true });
    });
    return () => win.cancelAnimationFrame(raf);
  }, [open, searchable]);

  useEffect(() => {
    if (!open) return;
    if (activeIdx >= filtered.length) setActiveIdx(Math.max(0, filtered.length - 1));
  }, [open, filtered.length, activeIdx]);

  useEffect(() => {
    if (!open || activeIdx < 0) return;
    itemRefs.current[activeIdx]?.scrollIntoView?.({ block: "nearest" });
  }, [open, activeIdx]);

  const commit = (ch: PropertyChoice | undefined) => {
    if (!ch) return;
    setOpen(false);
    if (String(ch.value) !== String(value)) onChange(ch.value);
    triggerRef.current?.focus({ preventScroll: true });
  };

  const handleKeyDown = (ev: React.KeyboardEvent) => {
    if (!open) {
      if (ev.key === "ArrowDown" || ev.key === "ArrowUp" || ev.key === "Enter" || ev.key === " ") {
        ev.preventDefault();
        setOpen(true);
      }
      return;
    }
    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      if (filtered.length) setActiveIdx((i) => (i + 1) % filtered.length);
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      if (filtered.length) setActiveIdx((i) => (i - 1 + filtered.length) % filtered.length);
    } else if (ev.key === "Home") {
      ev.preventDefault();
      if (filtered.length) setActiveIdx(0);
    } else if (ev.key === "End") {
      ev.preventDefault();
      if (filtered.length) setActiveIdx(filtered.length - 1);
    } else if (ev.key === "Enter") {
      ev.preventDefault();
      commit(filtered[activeIdx]);
    }
  };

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
        onKeyDown={handleKeyDown}
      >
        <span className="prop-select-trigger-label">
          {selected ? selected.label : value !== "" && value != null ? String(value) : placeholder}
        </span>
        <Icon name="chevronDown" size="sm" style={{ color: "var(--text-muted)" }} />
      </button>

      <Popover
        ref={popRef}
        open={open}
        onClose={(reason) => {
          setOpen(false);
          if (reason === "escape") {
            triggerRef.current?.focus({ preventScroll: true });
          }
        }}
        anchorEl={triggerRef.current}
        matchAnchorWidth
        className="prop-popover"
        role="listbox"
        tabIndex={-1}
        onKeyDown={handleKeyDown}
      >
        {searchable && (
          <div className="search-wrap">
            <Icon name="search" size="sm" />
            <input
              ref={searchRef}
              type="search"
              placeholder="搜索选项…"
              value={query}
              onChange={(e) => {
                setQuery(e.target.value);
                setActiveIdx(0);
              }}
            />
          </div>
        )}
        <div className="prop-picker-list">
          {filtered.length === 0 ? (
            <div className="fx-select-empty">无匹配选项</div>
          ) : (
            filtered.map((ch, idx) => {
              const active = String(ch.value) === String(value);
              const highlighted = idx === activeIdx;
              return (
                <button
                  key={String(ch.value)}
                  ref={(el) => {
                    itemRefs.current[idx] = el;
                  }}
                  type="button"
                  role="option"
                  data-option-value={String(ch.value)}
                  aria-selected={active}
                  className={`prop-picker-item${active ? " active" : ""}${highlighted ? " is-highlighted" : ""}`}
                  onMouseEnter={() => setActiveIdx(idx)}
                  onClick={() => commit(ch)}
                >
                  <span className="prop-picker-label">{ch.label}</span>
                  {active && <Icon name="check" size="sm" />}
                </button>
              );
            })
          )}
        </div>
      </Popover>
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
  const [activeIdx, setActiveIdx] = useState(0);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popRef = useRef<HTMLDivElement | null>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);

  const usePills = compactPills ?? flags.length <= 4;

  useEffect(() => {
    if (!open || usePills) return;
    const firstActive = flags.findIndex((_, bit) => Boolean(mask & (1 << bit)));
    setActiveIdx(firstActive >= 0 ? firstActive : 0);
    const win = triggerRef.current?.ownerDocument?.defaultView ?? window;
    const rafId = win.requestAnimationFrame(() => {
      popRef.current?.focus({ preventScroll: true });
    });
    return () => win.cancelAnimationFrame(rafId);
  }, [open, usePills]);

  useEffect(() => {
    if (!open || usePills) return;
    itemRefs.current[activeIdx]?.scrollIntoView({ block: "nearest" });
  }, [open, usePills, activeIdx]);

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

  const toggleBit = (bit: number) => {
    if (bit < 0 || bit >= flags.length) return;
    const on = Boolean(mask & (1 << bit));
    onChange((on ? mask & ~(1 << bit) : mask | (1 << bit)) >>> 0);
  };

  const handleKeyDown = (ev: React.KeyboardEvent) => {
    if (!open) {
      if (ev.key === "ArrowDown" || ev.key === "ArrowUp" || ev.key === "Enter" || ev.key === " ") {
        ev.preventDefault();
        if (!disabled) setOpen(true);
      }
      return;
    }
    if (flags.length === 0) return;
    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      setActiveIdx((i) => (i + 1) % flags.length);
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      setActiveIdx((i) => (i - 1 + flags.length) % flags.length);
    } else if (ev.key === "Home") {
      ev.preventDefault();
      setActiveIdx(0);
    } else if (ev.key === "End") {
      ev.preventDefault();
      setActiveIdx(flags.length - 1);
    } else if (ev.key === "Enter" || ev.key === " ") {
      // Allow Enter/Space on action buttons (全选/清空) to run normally.
      if ((ev.target as HTMLElement | null)?.closest(".prop-bitflags-actions")) return;
      ev.preventDefault();
      toggleBit(activeIdx);
    }
  };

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
        onKeyDown={handleKeyDown}
      >
        <Icon name="layers" size="sm" style={{ color: "var(--accent-hover)" }} />
        <span className="prop-select-trigger-label">{summary}</span>
        <span className="prop-bitflags-hex">0x{mask.toString(16).toUpperCase()}</span>
      </button>

      <Popover
        ref={popRef}
        open={open}
        onClose={(reason) => {
          setOpen(false);
          if (reason === "escape") {
            triggerRef.current?.focus({ preventScroll: true });
          }
        }}
        anchorEl={triggerRef.current}
        matchAnchorWidth
        className="prop-popover"
        role="dialog"
        aria-label={label ? `${label} 位掩码` : "位掩码"}
        tabIndex={-1}
        onKeyDown={handleKeyDown}
      >
        <div className="prop-bitflags-actions">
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
            const highlighted = bit === activeIdx;
            return (
              <button
                key={flag}
                ref={(el) => {
                  itemRefs.current[bit] = el;
                }}
                type="button"
                aria-pressed={on}
                className={`prop-picker-item${on ? " active" : ""}${highlighted ? " is-highlighted" : ""}`}
                onMouseEnter={() => setActiveIdx(bit)}
                onClick={() => toggleBit(bit)}
              >
                <input type="checkbox" readOnly checked={on} style={{ pointerEvents: "none" }} />
                <span className="prop-picker-label">{flag}</span>
                <span className="prop-bitflags-hex">#{bit}</span>
              </button>
            );
          })}
        </div>
      </Popover>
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
        className="fx-textarea prop-multiline"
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
      className="fx-input prop-text-input"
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
