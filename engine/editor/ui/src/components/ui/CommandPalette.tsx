import React, { useEffect, useId, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon, type IconName } from "@/components/Icon";
import { commandRegistry, type CommandDescriptor } from "@/core/commandRegistry";
import { layerStack } from "@/core/layerStack";
import { Button } from "./Button";
import { Modal } from "./Modal";

export interface CommandPaletteProps {
  open: boolean;
  onClose: () => void;
}

const FOCUSABLE_SELECTOR = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled]):not([type='hidden'])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  "[tabindex]:not([tabindex='-1'])",
].join(",");

function getFocusable(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
    (el) => el.offsetParent !== null || el.getClientRects().length > 0
  );
}

export const CommandPalette: React.FC<CommandPaletteProps> = ({ open, onClose }) => {
  const paletteId = useId();
  const [query, setQuery] = useState("");
  const [activeIdx, setActiveIdx] = useState(-1);
  const [version, setVersion] = useState(0);
  const cardRef = useRef<HTMLDivElement>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const itemRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  useEffect(() => {
    return commandRegistry.subscribe(() => setVersion((v) => v + 1));
  }, []);

  const results = useMemo(() => {
    void version;
    return commandRegistry.search(query);
  }, [query, version, open]);

  const firstEnabledIdx = useMemo(
    () => results.findIndex((cmd) => !cmd.disabled?.()),
    [results]
  );

  // Register layerStack, focus input, trap Tab, and restore focus on close.
  useEffect(() => {
    if (!open || typeof document === "undefined") return;
    const doc = document;
    const win = doc.defaultView ?? window;
    const previouslyFocused = doc.activeElement as HTMLElement | null;

    setQuery("");
    const raf = win.requestAnimationFrame(() => {
      inputRef.current?.focus();
    });
    const unregister = layerStack.push({
      id: `palette:${paletteId}`,
      kind: "palette",
      ownerDocument: doc,
      onDismiss: () => onCloseRef.current(),
    });

    const onTabKeyDown = (ev: KeyboardEvent) => {
      if (ev.key !== "Tab") return;
      const card = cardRef.current;
      if (!card) return;
      const focusables = getFocusable(card);
      if (focusables.length === 0) {
        ev.preventDefault();
        return;
      }
      const first = focusables[0];
      const last = focusables[focusables.length - 1];
      const active = doc.activeElement as HTMLElement | null;
      if (ev.shiftKey) {
        if (!active || active === first || !card.contains(active)) {
          ev.preventDefault();
          last.focus();
        }
      } else {
        if (!active || active === last || !card.contains(active)) {
          ev.preventDefault();
          first.focus();
        }
      }
    };

    doc.addEventListener("keydown", onTabKeyDown, true);
    return () => {
      win.cancelAnimationFrame(raf);
      doc.removeEventListener("keydown", onTabKeyDown, true);
      unregister();
      if (previouslyFocused && previouslyFocused.isConnected) {
        try {
          previouslyFocused.focus({ preventScroll: true });
        } catch {}
      }
    };
  }, [open, paletteId]);

  // Keep activeIdx pinned to a valid enabled item whenever results change.
  useEffect(() => {
    if (!open) return;
    if (
      activeIdx < 0 ||
      activeIdx >= results.length ||
      Boolean(results[activeIdx]?.disabled?.())
    ) {
      setActiveIdx(firstEnabledIdx);
    }
  }, [open, results, activeIdx, firstEnabledIdx]);

  // Keep keyboard-selected item visible inside the scrollable list.
  useEffect(() => {
    if (!open || activeIdx < 0) return;
    const node = itemRefs.current[activeIdx];
    node?.scrollIntoView?.({ block: "nearest" });
  }, [open, activeIdx]);

  if (!open || typeof document === "undefined") return null;

  const moveActive = (delta: 1 | -1) => {
    if (!results.length) return;
    const start = activeIdx >= 0 && activeIdx < results.length ? activeIdx : delta === 1 ? -1 : 0;
    for (let step = 1; step <= results.length; step++) {
      const idx = (start + delta * step + results.length * 2) % results.length;
      if (!results[idx]?.disabled?.()) {
        setActiveIdx(idx);
        return;
      }
    }
  };

  const runCommand = (cmd: CommandDescriptor | undefined) => {
    if (!cmd) return;
    if (cmd.disabled?.()) return;
    onClose();
    commandRegistry.execute(cmd.id);
  };

  return createPortal(
    <div
      id="command-palette"
      className="cmd-palette-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label="命令面板"
      onMouseDown={(ev) => {
        if (ev.target === ev.currentTarget) onClose();
      }}
    >
      <div ref={cardRef} className="cmd-palette-card">
        <div className="cmd-palette-head">
          <Icon name="command" size="md" />
          <input
            ref={inputRef}
            id="command-palette-input"
            type="search"
            className="cmd-palette-input"
            placeholder="输入命令名称、面板或快捷键…"
            aria-label="搜索命令"
            value={query}
            onChange={(ev) => {
              setQuery(ev.target.value);
              setActiveIdx(-1);
            }}
            onKeyDown={(ev) => {
              if (ev.key === "ArrowDown") {
                ev.preventDefault();
                moveActive(1);
              } else if (ev.key === "ArrowUp") {
                ev.preventDefault();
                moveActive(-1);
              } else if (ev.key === "Home") {
                ev.preventDefault();
                if (firstEnabledIdx >= 0) setActiveIdx(firstEnabledIdx);
              } else if (ev.key === "End") {
                ev.preventDefault();
                for (let i = results.length - 1; i >= 0; i--) {
                  if (!results[i]?.disabled?.()) {
                    setActiveIdx(i);
                    break;
                  }
                }
              } else if (ev.key === "Enter") {
                ev.preventDefault();
                runCommand(activeIdx >= 0 ? results[activeIdx] : undefined);
              }
            }}
          />
          <Button size="micro" variant="ghost" aria-label="关闭命令面板" onClick={onClose}>
            <Icon name="close" size="sm" />
          </Button>
        </div>

        <div className="cmd-palette-list" role="listbox" aria-label="命令列表">
          {results.length === 0 ? (
            <div className="fx-select-empty">未找到匹配「{query}」的命令</div>
          ) : (
            results.map((cmd, idx) => {
              const disabled = Boolean(cmd.disabled?.());
              return (
                <button
                  key={cmd.id}
                  ref={(el) => {
                    itemRefs.current[idx] = el;
                  }}
                  type="button"
                  role="option"
                  aria-selected={idx === activeIdx}
                  data-command-id={cmd.id}
                  disabled={disabled}
                  className={`cmd-palette-item${idx === activeIdx ? " active" : ""}`}
                  onMouseEnter={() => {
                    if (!disabled) setActiveIdx(idx);
                  }}
                  onClick={() => runCommand(cmd)}
                >
                  <Icon name={(cmd.icon ?? "command") as IconName} size="sm" />
                  {cmd.category && <span className="cmd-palette-cat">{cmd.category}</span>}
                  <span className="cmd-palette-label">{cmd.label}</span>
                  {cmd.shortcut && <span className="menu-kbd">{cmd.shortcut}</span>}
                </button>
              );
            })
          )}
        </div>

        <div className="cmd-palette-footer">
          <span><kbd>↑</kbd> <kbd>↓</kbd> 选择</span>
          <span><kbd>Enter</kbd> 执行</span>
          <span><kbd>Esc</kbd> 关闭</span>
        </div>
      </div>
    </div>,
    document.body
  );
};

export interface ShortcutsDialogProps {
  open: boolean;
  onClose: () => void;
}

const STATIC_SHORTCUTS: Array<{ label: string; shortcut: string }> = [
  { label: "打开命令面板", shortcut: "Ctrl+K" },
  { label: "保存工程（输入框内自动提交）", shortcut: "Ctrl+S" },
  { label: "撤销 / 重做", shortcut: "Ctrl+Z / Ctrl+Y" },
  { label: "复制选中节点", shortcut: "Ctrl+D" },
  { label: "删除选中节点（仅场景编辑态）", shortcut: "Delete" },
  { label: "选择 / 移动 / 旋转 / 缩放工具", shortcut: "Q / W / E / R" },
  { label: "聚焦选中节点 / 切换辅助线", shortcut: "F / G" },
  { label: "逐层关闭浮层 / 退出漫游 / 退出专注模式", shortcut: "Esc" },
  { label: "强制退出 Play Mode", shortcut: "Shift+Esc" },
];

export const ShortcutsDialog: React.FC<ShortcutsDialogProps> = ({ open, onClose }) => {
  return (
    <Modal
      open={open}
      id="falx-shortcuts-dialog"
      title="工作台快捷键速查"
      icon="command"
      onClose={onClose}
      footer={
        <Button variant="primary" onClick={onClose}>
          关闭
        </Button>
      }
    >
      <div className="shortcut-grid">
        {STATIC_SHORTCUTS.map((item) => (
          <div key={item.shortcut} className="shortcut-row">
            <span>{item.label}</span>
            <kbd>{item.shortcut}</kbd>
          </div>
        ))}
      </div>
    </Modal>
  );
};
