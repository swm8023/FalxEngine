import React, { useEffect, useRef, useState } from "react";
import type { IconName } from "@/components/Icon";
import { useDialogStore } from "@/core/dialogStore";
import { Button } from "./Button";
import { Input } from "./Input";
import { Modal } from "./Modal";

export const DialogHost: React.FC = () => {
  const active = useDialogStore((s) => s.active);
  const settleActive = useDialogStore((s) => s.settleActive);

  const [promptValue, setPromptValue] = useState("");
  const [validationError, setValidationError] = useState<string | null>(null);
  const inputRef = useRef<HTMLInputElement>(null);
  const confirmBtnRef = useRef<HTMLButtonElement>(null);
  const cancelBtnRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (active?.kind === "prompt") {
      setPromptValue(active.options.defaultValue ?? "");
      setValidationError(null);
      const doc = active.options.ownerDocument ?? (typeof document !== "undefined" ? document : null);
      const win = doc?.defaultView ?? window;
      const raf = win.requestAnimationFrame(() => {
        inputRef.current?.focus();
        inputRef.current?.select();
      });
      return () => win.cancelAnimationFrame(raf);
    } else {
      setValidationError(null);
    }
  }, [active]);

  if (!active) return null;

  if (active.kind === "confirm") {
    const opts = active.options;
    const danger = Boolean(opts.danger);
    const title = opts.title ?? (danger ? "危险操作确认" : "操作确认");
    const icon = (opts.icon ?? (danger ? "warning" : "info")) as IconName;

    return (
      <Modal
        open
        id="falx-confirm-dialog"
        data-dialog="confirm"
        title={title}
        icon={icon}
        ownerDocument={opts.ownerDocument}
        initialFocusRef={danger ? cancelBtnRef : confirmBtnRef}
        onClose={() => settleActive(false)}
        footer={
          <>
            <span className="modal-footer-hint">Esc 取消</span>
            <Button
              ref={cancelBtnRef}
              id="falx-confirm-cancel"
              variant="ghost"
              onClick={() => settleActive(false)}
            >
              {opts.cancelLabel ?? "取消"}
            </Button>
            <Button
              ref={confirmBtnRef}
              id="falx-confirm-ok"
              variant={danger ? "danger" : "primary"}
              onClick={() => settleActive(true)}
            >
              {opts.confirmLabel ?? (danger ? "确认继续" : "确定")}
            </Button>
          </>
        }
      >
        <p className="modal-message">{opts.message}</p>
        {opts.details && opts.details.length > 0 && (
          <ul className="modal-ref-list">
            {opts.details.map((line, i) => (
              <li key={i}>{line}</li>
            ))}
          </ul>
        )}
      </Modal>
    );
  }

  const opts = active.options;
  const title = opts.title ?? "输入内容";
  const submitPrompt = () => {
    const err = opts.validate ? opts.validate(promptValue) : null;
    if (err) {
      setValidationError(err);
      inputRef.current?.focus();
      return;
    }
    settleActive(promptValue);
  };

  return (
    <Modal
      open
      id="falx-prompt-dialog"
      data-dialog="prompt"
      title={title}
      icon="sliders"
      ownerDocument={opts.ownerDocument}
      initialFocusRef={inputRef}
      onClose={() => settleActive(null)}
      footer={
        <>
          <span className="modal-footer-hint">Enter 确认 · Esc 取消</span>
          <Button
            id="falx-prompt-cancel"
            variant="ghost"
            onClick={() => settleActive(null)}
          >
            {opts.cancelLabel ?? "取消"}
          </Button>
          <Button
            id="falx-prompt-ok"
            variant="primary"
            onClick={submitPrompt}
          >
            {opts.confirmLabel ?? "确定"}
          </Button>
        </>
      }
    >
      {opts.message && <p className="modal-message">{opts.message}</p>}
      <label className="modal-field">
        {opts.label && <span className="modal-field-label">{opts.label}</span>}
        <Input
          ref={inputRef}
          id="falx-prompt-input"
          type="text"
          spellCheck={false}
          autoComplete="off"
          value={promptValue}
          placeholder={opts.placeholder}
          invalid={Boolean(validationError)}
          onChange={(ev) => {
            setPromptValue(ev.target.value);
            if (validationError) {
              setValidationError(opts.validate ? opts.validate(ev.target.value) : null);
            }
          }}
          onKeyDown={(ev) => {
            if (ev.key === "Enter") {
              ev.preventDefault();
              submitPrompt();
            }
          }}
        />
        {validationError && (
          <span className="fx-field-error" role="alert">
            {validationError}
          </span>
        )}
      </label>
    </Modal>
  );
};
