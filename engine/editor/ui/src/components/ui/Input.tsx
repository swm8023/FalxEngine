import React from "react";
import { Icon } from "@/components/Icon";

export interface InputProps extends React.InputHTMLAttributes<HTMLInputElement> {
  invalid?: boolean;
  mono?: boolean;
}

export const Input = React.forwardRef<HTMLInputElement, InputProps>(
  ({ invalid = false, mono = false, className = "", "aria-invalid": ariaInvalid, ...rest }, ref) => {
    const isInvalid = invalid || ariaInvalid === true || ariaInvalid === "true";
    const classes = ["fx-input", mono ? "mono-num" : "", isInvalid ? "is-invalid" : "", className]
      .filter(Boolean)
      .join(" ");

    return (
      <input
        ref={ref}
        className={classes}
        aria-invalid={isInvalid ? true : ariaInvalid}
        {...rest}
      />
    );
  }
);
Input.displayName = "Input";

export interface TextareaProps extends React.TextareaHTMLAttributes<HTMLTextAreaElement> {
  invalid?: boolean;
  mono?: boolean;
}

export const Textarea = React.forwardRef<HTMLTextAreaElement, TextareaProps>(
  ({ invalid = false, mono = false, className = "", "aria-invalid": ariaInvalid, ...rest }, ref) => {
    const isInvalid = invalid || ariaInvalid === true || ariaInvalid === "true";
    const classes = ["fx-textarea", mono ? "mono-num" : "", isInvalid ? "is-invalid" : "", className]
      .filter(Boolean)
      .join(" ");

    return (
      <textarea
        ref={ref}
        className={classes}
        aria-invalid={isInvalid ? true : ariaInvalid}
        {...rest}
      />
    );
  }
);
Textarea.displayName = "Textarea";

export interface SearchInputProps extends Omit<InputProps, "type"> {
  value: string;
  onValueChange?: (next: string) => void;
  onClear?: () => void;
  wrapperClassName?: string;
  clearLabel?: string;
}

export const SearchInput = React.forwardRef<HTMLInputElement, SearchInputProps>(
  (
    {
      value,
      onValueChange,
      onChange,
      onClear,
      wrapperClassName = "",
      clearLabel = "清除搜索",
      className = "",
      invalid = false,
      mono = false,
      ...rest
    },
    ref
  ) => {
    const handleClear = () => {
      onClear?.();
      onValueChange?.("");
    };

    return (
      <div className={`search-wrap${wrapperClassName ? ` ${wrapperClassName}` : ""}`}>
        <Icon name="search" size="sm" />
        <Input
          ref={ref}
          type="search"
          value={value}
          invalid={invalid}
          mono={mono}
          className={className}
          onChange={(ev) => {
            onChange?.(ev);
            onValueChange?.(ev.target.value);
          }}
          {...rest}
        />
        {value.length > 0 && !rest.disabled && !rest.readOnly && (
          <button
            type="button"
            className="search-clear-btn"
            aria-label={clearLabel}
            title={clearLabel}
            onClick={handleClear}
          >
            <Icon name="close" size="sm" />
          </button>
        )}
      </div>
    );
  }
);
SearchInput.displayName = "SearchInput";
