import { renderHook, waitFor } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { useDiskSummary } from "./useDiskSummary";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("../shared/format", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../shared/format")>()),
  runningInApp: () => true,
}));

const summary = (total: number) => ({ total, used: 1, available: total - 1 });

describe("useDiskSummary", () => {
  it("reads the given path and drops the result when the path changes", async () => {
    invoke.mockImplementation((_cmd: string, args: { path: string }) =>
      Promise.resolve(summary(args.path === "" ? 100 : 200)),
    );
    const { result, rerender } = renderHook(({ path }) => useDiskSummary(path), {
      initialProps: { path: "" },
    });
    await waitFor(() => expect(result.current.summary).toEqual(summary(100)));
    expect(invoke).toHaveBeenLastCalledWith("disk_summary", { path: "" });

    rerender({ path: "C:\\" });
    expect(result.current.summary).toBeNull();
    await waitFor(() => expect(result.current.summary).toEqual(summary(200)));
    expect(invoke).toHaveBeenLastCalledWith("disk_summary", { path: "C:\\" });
  });

  it("reports a failed read and clears stale error when switching drives", async () => {
    let resolveNext!: (value: ReturnType<typeof summary>) => void;
    invoke.mockImplementationOnce(() => Promise.reject("No access"));
    invoke.mockImplementationOnce(
      () =>
        new Promise((resolve) => {
          resolveNext = resolve;
        }),
    );

    const { result, rerender } = renderHook(({ path }) => useDiskSummary(path), {
      initialProps: { path: "D:\\" },
    });
    await waitFor(() => expect(result.current.error).toBe("No access"));

    rerender({ path: "E:\\" });
    expect(result.current.error).toBeNull();
    expect(result.current.summary).toBeNull();

    resolveNext(summary(300));
    await waitFor(() => expect(result.current.summary).toEqual(summary(300)));
    expect(result.current.error).toBeNull();
  });
});
