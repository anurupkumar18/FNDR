import { describe, expect, it, vi } from "vitest";
import { act, renderHook, waitFor } from "@testing-library/react";
const files = vi.hoisted(() => ({ filesThumbnails: vi.fn() }));
const events = vi.hoisted(() => ({ handler: null as null | ((event: { payload: { session: string; generation: number } }) => void), sourceHandler: null as null | (() => void) }));
vi.mock("@/shared/ipc/files", () => files);
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async (name, handler) => {
    if (name === "files://source-changed") { events.sourceHandler = handler; return () => { events.sourceHandler = null; }; }
    events.handler = handler; return () => { events.handler = null; };
}) }));
import { useThumbnails } from "./useThumbnails";

describe("useThumbnails", () => {
    it("drops an in-flight thumbnail when privacy changes", async () => {
        const stamp = { session: "test", generation: 0 };
        let finish: (value: { value: Record<string, string>; policy_stamp: typeof stamp }) => void = () => undefined;
        files.filesThumbnails.mockReturnValueOnce(new Promise((resolve) => (finish = resolve)));
        files.filesThumbnails.mockResolvedValue({ value: {}, policy_stamp: { session: "test", generation: 1 } });
        const { result } = renderHook(() => useThumbnails(["/a.png"]));
        await waitFor(() => expect(files.filesThumbnails).toHaveBeenCalled());
        await act(async () => events.handler?.({ payload: { session: "test", generation: 1 } }));
        await act(async () => finish({ value: { "/a.png": "data:a" }, policy_stamp: stamp }));
        expect(result.current).toEqual({});
    });
    it("drops an in-flight thumbnail when the source changes", async () => {
        const stamp = { session: "test", generation: 0 };
        let finish: (value: { value: Record<string, string>; policy_stamp: typeof stamp }) => void = () => undefined;
        files.filesThumbnails.mockReturnValueOnce(new Promise((resolve) => (finish = resolve)));
        const { result } = renderHook(() => useThumbnails(["/a.png"]));
        await waitFor(() => expect(files.filesThumbnails).toHaveBeenCalled());
        await act(async () => events.sourceHandler?.());
        await act(async () => finish({ value: { "/a.png": "data:old" }, policy_stamp: stamp }));
        expect(result.current).toEqual({});
    });

});
