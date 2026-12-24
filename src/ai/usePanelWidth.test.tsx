import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { usePanelWidth } from "./usePanelWidth";

function Panel() {
  const { width, handleProps } = usePanelWidth();
  return (
    <div data-testid="panel" style={{ width }}>
      <button type="button" {...handleProps}>
        handle
      </button>
    </div>
  );
}

const width = () => screen.getByTestId("panel").style.width;
const handle = () => screen.getByRole("button");
const saved = () => localStorage.getItem("aiAdvisor.width");

function drag(from: number, to: number) {
  fireEvent.pointerDown(handle(), { button: 0, clientX: from, pointerId: 1 });
  fireEvent.pointerMove(handle(), { clientX: to, pointerId: 1 });
  fireEvent.pointerUp(handle(), { pointerId: 1 });
}

beforeEach(() => {
  localStorage.clear();
  window.innerWidth = 1200;
  // jsdom does not implement pointer capture.
  HTMLElement.prototype.setPointerCapture = vi.fn();
});

describe("usePanelWidth", () => {
  it("widens when dragged left and keeps the width for next time", () => {
    const { unmount } = render(<Panel />);
    expect(width()).toBe("380px");
    drag(800, 700);
    expect(width()).toBe("480px");
    unmount();
    render(<Panel />);
    expect(width()).toBe("480px");
  });

  it("ignores moves without a drag and other mouse buttons", () => {
    render(<Panel />);
    fireEvent.pointerMove(handle(), { clientX: 100 });
    fireEvent.pointerDown(handle(), { button: 2, clientX: 800 });
    fireEvent.pointerMove(handle(), { clientX: 700 });
    fireEvent.pointerUp(handle());
    expect(width()).toBe("380px");
    expect(saved()).toBeNull();
  });

  it("stays between the minimum and what the window can spare", () => {
    render(<Panel />);
    drag(800, 0);
    expect(width()).toBe("778px");
    drag(0, 2000);
    expect(width()).toBe("320px");
  });

  it("resizes with the arrow keys and resets on double-click", () => {
    render(<Panel />);
    fireEvent.keyDown(handle(), { key: "ArrowLeft" });
    expect(width()).toBe("400px");
    fireEvent.keyDown(handle(), { key: "ArrowRight" });
    fireEvent.keyDown(handle(), { key: "ArrowRight" });
    expect(width()).toBe("360px");
    fireEvent.keyDown(handle(), { key: "a" });
    expect(width()).toBe("360px");
    fireEvent.doubleClick(handle());
    expect(width()).toBe("380px");
    expect(saved()).toBe("380");
  });

  it("falls back to the default when storage is unusable", () => {
    localStorage.setItem("aiAdvisor.width", "wide");
    render(<Panel />);
    expect(width()).toBe("380px");
  });
});
