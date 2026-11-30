import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { graphCache } from "./graph/graphCache";
import { useGraph } from "./useGraph";

const ipc = vi.hoisted(() => ({
    getFullGraph: vi.fn(), getGraphForProject: vi.fn(), getNodeDetail: vi.fn(),
    findGraphPath: vi.fn(), getGodNodes: vi.fn(), listenPrivacyPolicyChanges: vi.fn(),
}));
vi.mock("@/shared/ipc/tauri", () => ipc);

const stamp = (generation: number) => ({ session: "session", generation });
const graph = (generation: number, ids: string[]) => ({
    value: { nodes: ids.map((id) => ({ id })), edges: [] },
    policy_stamp: stamp(generation), coverage: "incomplete" as const,
});
function deferred<T>() {
    let resolve!: (value: T) => void;
    const promise = new Promise<T>((done) => { resolve = done; });
    return { promise, resolve };
}

describe("graph privacy", () => {
    let emit: (value: ReturnType<typeof stamp>) => void;
    beforeEach(() => {
        vi.clearAllMocks();
        graphCache.clear();
        ipc.listenPrivacyPolicyChanges.mockImplementation(async (handler) => { emit = handler; return () => {}; });
    });

    it("subscribes before loading, rejects revoked completions, and can reload visible history", async () => {
        const pending = deferred<ReturnType<typeof graph>>();
        ipc.getFullGraph.mockReturnValueOnce(pending.promise).mockResolvedValueOnce(graph(2, ["visible"]));
        const { result } = renderHook(() => useGraph());
        let first!: Promise<void>;
        act(() => { first = result.current.load({ mode: "full" }); });
        await waitFor(() => expect(ipc.getFullGraph).toHaveBeenCalledTimes(1));
        expect(ipc.listenPrivacyPolicyChanges.mock.invocationCallOrder[0]).toBeLessThan(ipc.getFullGraph.mock.invocationCallOrder[0]);
        act(() => emit(stamp(2)));
        await act(async () => { pending.resolve(graph(1, ["visible", "blocked"])); await first; });
        expect(result.current.subgraph).toBeNull();
        expect(graphCache.peek("full")).toBeNull();
        await act(async () => { await result.current.load({ mode: "full" }); });
        expect(result.current.subgraph?.nodes.map((node) => node.id)).toEqual(["visible"]);
    });

    it("clears displayed and cached graph when a newer detail arrives before its event", async () => {
        ipc.getFullGraph.mockResolvedValue(graph(1, ["visible", "old"]));
        ipc.getNodeDetail.mockResolvedValue({ value: { id: "visible" }, policy_stamp: stamp(2), coverage: "incomplete" });
        const { result } = renderHook(() => useGraph());
        await act(async () => { await result.current.load({ mode: "full" }); });
        expect(result.current.subgraph?.nodes).toHaveLength(2);
        let detail: unknown;
        await act(async () => { detail = await result.current.fetchNodeDetail("visible"); });
        expect(detail).toBeNull();
        expect(result.current.subgraph).toBeNull();
        expect(result.current.privacyRevision).toBeGreaterThan(0);
        expect(graphCache.peek("full")).toBeNull();
        act(() => emit(stamp(2)));
        expect(result.current.subgraph).toBeNull();
    });
});
