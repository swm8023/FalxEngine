import React, { useEffect, useId, useMemo, useRef, useState } from "react";
import { Icon } from "@/components/Icon";
import { SearchInput } from "./Input";
import { Popover } from "./Popover";

export interface SelectOption<T extends string = string> {
  value: T;
  label: string;
  description?: string;
  disabled?: boolean;
}

export interface SelectProps<T extends string = string>
  extends Omit<React.ButtonHTMLAttributes<HTMLButtonElement>, "value" | "onChange"> {
  value: T | "";
  options: ReadonlyArray<SelectOption<T>>;
  onChange: (value: T) => void;
  placeholder?: string;
  searchable?: boolean;
  searchPlaceholder?: string;
  size?: "md" | "sm";
  menuClassName?: string;
  emptyText?: string;
}

export function Select<T extends string = string>({
  value,
  options,
  onChange,
  placeholder = "请选择…",
  searchable = false,
  searchPlaceholder = "搜索选项…",
  size = "md",
  className = "",
  menuClassName = "",
  emptyText = "无匹配项",
  disabled = false,
  ...rest
}: SelectProps<T>) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [activeIndex, setActiveIndex] = useState(0);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const listId = useId();

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return options;
    return options.filter(
      (opt) =>
        opt.label.toLowerCase().includes(q) ||
        opt.value.toLowerCase().includes(q) ||
        (opt.description && opt.description.toLowerCase().includes(q))
    );
  }, [options, query]);

  const selected = options.find((opt) => opt.value === value);

  useEffect(() => {
    if (!open) {
      setQuery("");
      return;
    }
    const idx = filtered.findIndex((o) => o.value === value && !o.disabled);
    setActiveIndex(idx >= 0 ? idx : filtered.findIndex((o) => !o.disabled));
    if (searchable) {
      queueMicrotask(() => searchRef.current?.focus());
    }
  }, [open, searchable]);

  useEffect(() => {
    if (!open) return;
    if (activeIndex < 0 || activeIndex >= filtered.length || filtered[activeIndex]?.disabled) {
      setActiveIndex(filtered.findIndex((o) => !o.disabled));
    }
  }, [filtered, activeIndex, open]);

  const moveHighlight = (delta: 1 | -1) => {
    if (!filtered.length) return;
    let next = activeIndex;
    for (let i = 0; i < filtered.length; i++) {
      next = (next + delta + filtered.length) % filtered.length;
      if (!filtered[next].disabled) {
        setActiveIndex(next);
        return;
      }
    }
  };

  const commit = (opt: SelectOption<T> | undefined) => {
    if (!opt || opt.disabled) return;
    onChange(opt.value);
    setOpen(false);
    triggerRef.current?.focus();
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
      moveHighlight(1);
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      moveHighlight(-1);
    } else if (ev.key === "Home") {
      ev.preventDefault();
      setActiveIndex(filtered.findIndex((o) => !o.disabled));
    } else if (ev.key === "End") {
      ev.preventDefault();
      for (let i = filtered.length - 1; i >= 0; i--) {
        if (!filtered[i].disabled) {
          setActiveIndex(i);
          break;
        }
      }
    } else if (ev.key === "Enter") {
      ev.preventDefault();
      commit(filtered[activeIndex]);
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        role="combobox"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        disabled={disabled}
        className={`fx-select-trigger${size === "sm" ? " sm" : ""}${className ? ` ${className}` : ""}`}
        onClick={() => setOpen((v) => !v)}
        onKeyDown={handleKeyDown}
        {...rest}
      >
        <span className={`fx-select-value${selected ? "" : " fx-select-placeholder"}`}>
          {selected ? selected.label : placeholder}
        </span>
        <Icon name="chevronDown" size="sm" />
      </button>

      <Popover
        open={open}
        onClose={(reason) => {
          setOpen(false);
          if (reason === "escape") {
            triggerRef.current?.focus({ preventScroll: true });
          }
        }}
        anchorEl={triggerRef.current}
        matchAnchorWidth
        className={`fx-popover fx-select-popover${menuClassName ? ` ${menuClassName}` : ""}`}
        onKeyDown={handleKeyDown}
      >
        {searchable && (
          <SearchInput
            ref={searchRef}
            value={query}
            onValueChange={setQuery}
            placeholder={searchPlaceholder}
            aria-label={searchPlaceholder}
          />
        )}
        <div id={listId} role="listbox" className="fx-select-list">
          {filtered.length === 0 ? (
            <div className="fx-select-empty">{emptyText}</div>
          ) : (
            filtered.map((opt, idx) => {
              const isSelected = opt.value === value;
              const isHighlighted = idx === activeIndex;
              return (
                <button
                  key={opt.value}
                  type="button"
                  role="option"
                  aria-selected={isSelected}
                  data-option-value={opt.value}
                  disabled={opt.disabled}
                  className={`menu-item${isSelected ? " is-selected" : ""}${isHighlighted ? " is-highlighted" : ""}`}
                  onMouseEnter={() => {
                    if (!opt.disabled) setActiveIndex(idx);
                  }}
                  onClick={() => commit(opt)}
                >
                  <span className="menu-check">
                    {isSelected && <Icon name="check" size="sm" />}
                  </span>
                  <span>{opt.label}</span>
                </button>
              );
            })
          )}
        </div>
      </Popover>
    </>
  );
}
