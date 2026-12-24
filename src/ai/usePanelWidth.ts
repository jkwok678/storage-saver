import { type KeyboardEvent, type PointerEvent, useRef, useState } from "react";

const WIDTH_KEY = "aiAdvisor.width";
const DEFAULT_WIDTH = 380;
const MIN_WIDTH = 320;
/** Page padding, the gap beside the panel, and enough room to keep the main view usable. */
const RESERVED_WIDTH = 48 + 14 + 360;
const KEY_STEP = 20;

function maxWidth() {
  return Math.max(MIN_WIDTH, window.innerWidth - RESERVED_WIDTH);
}

function clamp(width: number) {
  return Math.round(Math.min(maxWidth(), Math.max(MIN_WIDTH, width)));
}

function loadWidth() {
  try {
    const stored = Number(localStorage.getItem(WIDTH_KEY));
    return stored >= MIN_WIDTH ? stored : DEFAULT_WIDTH;
  } catch {
    return DEFAULT_WIDTH;
  }
}

function saveWidth(width: number) {
  try {
    localStorage.setItem(WIDTH_KEY, String(width));
  } catch {
    // The width still applies until the app closes.
  }
}

/** The advisor panel's width, changed by dragging its left edge or with the arrow keys. */
export function usePanelWidth() {
  const [width, setWidth] = useState(loadWidth);
  const drag = useRef<{ startX: number; startWidth: number; width: number } | null>(null);

  const resize = (next: number) => {
    const clamped = clamp(next);
    setWidth(clamped);
    return clamped;
  };

  const endDrag = () => {
    if (!drag.current) return;
    saveWidth(drag.current.width);
    drag.current = null;
  };

  return {
    width,
    /** The width the window allows, which a saved width can exceed. */
    shownWidth: clamp(width),
    handleProps: {
      "aria-valuemin": MIN_WIDTH,
      "aria-valuemax": maxWidth(),
      onPointerDown: (e: PointerEvent<HTMLElement>) => {
        if (e.button !== 0) return;
        e.currentTarget.setPointerCapture(e.pointerId);
        // A small window can show the panel narrower than the saved width.
        const startWidth = clamp(width);
        drag.current = { startX: e.clientX, startWidth, width: startWidth };
      },
      onPointerMove: (e: PointerEvent<HTMLElement>) => {
        const current = drag.current;
        if (!current) return;
        current.width = resize(current.startWidth + current.startX - e.clientX);
      },
      onPointerUp: endDrag,
      onPointerCancel: endDrag,
      onDoubleClick: () => saveWidth(resize(DEFAULT_WIDTH)),
      onKeyDown: (e: KeyboardEvent<HTMLElement>) => {
        const step = { ArrowLeft: KEY_STEP, ArrowRight: -KEY_STEP }[e.key];
        if (!step) return;
        e.preventDefault();
        saveWidth(resize(clamp(width) + step));
      },
    },
  };
}
