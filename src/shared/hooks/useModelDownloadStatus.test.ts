import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";

const native = vi.hoisted(() => ({ handler: null as null | ((status: ModelDownloadStatus) => void) }));
vi.mock("@/shared/ipc/onboarding", () => ({
    getModelDownloadStatus: vi.fn().mockResolvedValue({ state: "idle", model_id: null, filename: null, download_url: null, destination_path: null, temp_path: null, bytes_downloaded: 0, total_bytes: 0, percent: 0, done: false, error: null, logs: [], updated_at_ms: 0 }),
    onDownloadStatus: vi.fn(async (handler) => { native.handler = handler; return () => { native.handler = null; }; }),
}));
afterEach(() => cleanup());
import type { ModelDownloadStatus } from "@/shared/ipc/onboarding";
import {
    preferNewestModelDownloadStatus,
    useModelDownloadStatus,
    type ObservedModelDownloadStatus,
} from "./useModelDownloadStatus";

function observed(
    updatedAtMs: number,
    evidence: ObservedModelDownloadStatus["activity_evidence"],
): ObservedModelDownloadStatus {
    const status: ModelDownloadStatus = {
        state: "downloading",
        model_id: "local-model",
        filename: null,
        download_url: null,
        destination_path: null,
        temp_path: null,
        bytes_downloaded: updatedAtMs,
        total_bytes: 100,
        percent: updatedAtMs,
        done: false,
        error: null,
        logs: [],
        updated_at_ms: updatedAtMs,
    };
    return { ...status, activity_evidence: evidence };
}

describe("preferNewestModelDownloadStatus", () => {
    it("passes the native image-download percentage through without bundle rescaling", async () => {
        const { result } = renderHook(() => useModelDownloadStatus());
        await waitFor(() => expect(native.handler).not.toBeNull());
        for (const percent of [0, 25.5, 75.25, 100]) {
            const status = { ...observed(percent + 1, "backend-event"), model_id: "qwen3-vl-2b", percent };
            await act(async () => native.handler?.(status));
            expect(result.current.percent).toBe(percent);
            expect(result.current.model_id).toBe("qwen3-vl-2b");
        }
    });

    it("does not let a late older snapshot overwrite a live event", () => {
        const live = observed(20, "backend-event");

        expect(preferNewestModelDownloadStatus(live, observed(10, "backend-snapshot"))).toBe(live);
        expect(preferNewestModelDownloadStatus(live, observed(20, "backend-snapshot"))).toBe(live);
    });

    it("accepts a newer observation and preserves its evidence origin", () => {
        const next = observed(30, "backend-snapshot");
        expect(preferNewestModelDownloadStatus(observed(20, "backend-event"), next)).toBe(next);
        expect(next.activity_evidence).toBe("backend-snapshot");
    });
});
