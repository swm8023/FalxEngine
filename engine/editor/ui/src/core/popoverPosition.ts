/**
 * Pure viewport-clamped & auto-flipping floating popover geometry.
 * Zero React/DOM runtime dependencies so unit tests run directly under `node --test`.
 */

export type PopoverPlacement =
  | "bottom-start"
  | "bottom-end"
  | "top-start"
  | "top-end"
  | "right-start"
  | "left-start";

export interface PopoverRect {
  left: number;
  top: number;
  right: number;
  bottom: number;
  width: number;
  height: number;
}

export interface PopoverPosition {
  left: number;
  top: number;
  minWidth?: number;
}

export function computePopoverPosition(params: {
  anchorRect: PopoverRect;
  popWidth: number;
  popHeight: number;
  viewportWidth: number;
  viewportHeight: number;
  placement: PopoverPlacement;
  offset: number;
  margin: number;
  matchAnchorWidth?: boolean;
}): PopoverPosition {
  const {
    anchorRect,
    popWidth,
    popHeight,
    viewportWidth,
    viewportHeight,
    placement,
    offset,
    margin,
    matchAnchorWidth,
  } = params;

  const effectiveW = matchAnchorWidth ? Math.max(popWidth, anchorRect.width) : popWidth;
  let left = anchorRect.left;
  let top = anchorRect.bottom + offset;

  if (placement === "bottom-start" || placement === "bottom-end") {
    left = placement === "bottom-end" ? anchorRect.right - effectiveW : anchorRect.left;
    const spaceBelow = viewportHeight - anchorRect.bottom - offset - margin;
    const spaceAbove = anchorRect.top - offset - margin;
    if (popHeight > spaceBelow && spaceAbove > spaceBelow) {
      top = anchorRect.top - popHeight - offset;
    } else {
      top = anchorRect.bottom + offset;
    }
  } else if (placement === "top-start" || placement === "top-end") {
    left = placement === "top-end" ? anchorRect.right - effectiveW : anchorRect.left;
    const spaceAbove = anchorRect.top - offset - margin;
    const spaceBelow = viewportHeight - anchorRect.bottom - offset - margin;
    if (popHeight > spaceAbove && spaceBelow > spaceAbove) {
      top = anchorRect.bottom + offset;
    } else {
      top = anchorRect.top - popHeight - offset;
    }
  } else if (placement === "right-start") {
    const spaceRight = viewportWidth - anchorRect.right - offset - margin;
    const spaceLeft = anchorRect.left - offset - margin;
    left =
      popWidth > spaceRight && spaceLeft > spaceRight
        ? anchorRect.left - effectiveW - offset
        : anchorRect.right + offset;
    top = anchorRect.top;
  } else if (placement === "left-start") {
    const spaceLeft = anchorRect.left - offset - margin;
    const spaceRight = viewportWidth - anchorRect.right - offset - margin;
    left =
      popWidth > spaceLeft && spaceRight > spaceLeft
        ? anchorRect.right + offset
        : anchorRect.left - effectiveW - offset;
    top = anchorRect.top;
  }

  const maxLeft = Math.max(margin, viewportWidth - effectiveW - margin);
  const maxTop = Math.max(margin, viewportHeight - popHeight - margin);
  left = Math.max(margin, Math.min(left, maxLeft));
  top = Math.max(margin, Math.min(top, maxTop));

  return {
    left: Math.round(left),
    top: Math.round(top),
    minWidth: matchAnchorWidth ? Math.round(anchorRect.width) : undefined,
  };
}
