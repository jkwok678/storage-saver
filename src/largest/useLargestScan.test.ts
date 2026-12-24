import { act, renderHook } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useWindowsUserAgent } from "../shared/testPlatform";
import { useLargestScan } from "./useLargestScan";

const channel = vi.hoisted(() => ({
  current: null as { onmessage: (msg: unknown) => void } | null,
}));
const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({
  Channel: class {
    onmessage = (_msg: unknown) => {};
    constructor() {
      channel.current = this;
    }
  },
  invoke,
}));
vi.mock("../shared/format", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../shared/format")>()),
  runningInApp: () => true,
}));
vi.mock("../shared/useStopOnUnmount", () => ({ useStopOnUnmount: vi.fn() }));

const scanArgs = () => invoke.mock.calls[0]?.[1];

describe("useLargestScan", () => {
  it("scans the given volume", () => {
    invoke.mockClear().mockResolvedValue(undefined);
    renderHook(() => useLargestScan("/"));
    expect(invoke.mock.calls[0]?.[0]).toBe("scan_largest_files");
    expect(scanArgs()).toMatchObject({ path: "/", limit: 100 });
  });

  it("scans the same volume again on rescan", () => {
    invoke.mockClear().mockResolvedValue(undefined);
    const { result } = renderHook(() => useLargestScan("/Volumes/T7"));
    act(() => result.current.rescan());
    const scans = invoke.mock.calls.filter(([command]) => command === "scan_largest_files");
    expect(scans.map(([, args]) => args.path)).toEqual(["/Volumes/T7", "/Volumes/T7"]);
  });

  describe("on Windows", () => {
    useWindowsUserAgent();

    it("scans every drive through the empty path", () => {
      invoke.mockClear().mockResolvedValue(undefined);
      renderHook(() => useLargestScan(""));
      expect(scanArgs()).toMatchObject({ path: "", limit: 100 });
    });

    it("forgets trashed files case-insensitively on Windows", () => {
      invoke.mockClear().mockResolvedValue(undefined);
      const { result } = renderHook(() => useLargestScan(""));
      act(() => {
        channel.current?.onmessage({
          event: "batch",
          data: {
            scanned: 2,
            files: [
              { name: "big.bin", path: "C:\\Users\\Me\\Temp\\big.bin", bytes: 2048 },
              { name: "keep.bin", path: "C:\\Users\\Me\\keep.bin", bytes: 1024 },
            ],
          },
        });
      });
      expect(result.current.files).toHaveLength(2);

      act(() => result.current.forget("c:\\users\\me\\temp"));
      expect(result.current.files).toEqual([
        { name: "keep.bin", path: "C:\\Users\\Me\\keep.bin", bytes: 1024 },
      ]);
    });
  });
});
