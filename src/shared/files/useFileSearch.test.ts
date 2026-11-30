import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, renderHook } from "@testing-library/react";
import type { FilesSearchResult } from "@/shared/ipc/files";

const files = vi.hoisted(() => ({ filesSearch: vi.fn() }));
vi.mock("@/shared/ipc/files", () => files);

import { useFileSearch } from "./useFileSearch";

function answer(strong: number): FilesSearchResult {
    return { hits: [], strong, meaning: true };
}

function deferred() {
    let resolve!: (value: FilesSearchResult) => void;
    let reject!: (reason: Error) => void;
    const promise = new Promise<FilesSearchResult>((yes, no) => { resolve = yes; reject = no; });
    return { promise, resolve, reject };
}

describe("useFileSearch", () => {
    beforeEach(() => {
        vi.useFakeTimers();
        files.filesSearch.mockReset();
    });
    afterEach(() => {
        cleanup();
        vi.useRealTimers();
    });

    it("ignores late words and old query failures after meaning results arrive", async () => {
        const oldWords = deferred();
        const oldMeaning = deferred();
        const newWords = deferred();
        files.filesSearch
            .mockReturnValueOnce(oldWords.promise)
            .mockReturnValueOnce(oldMeaning.promise)
            .mockReturnValueOnce(newWords.promise)
            .mockResolvedValueOnce(answer(2));
        const view = renderHook(({ query }) => useFileSearch(query, true, 40), {
            initialProps: { query: "old" },
        });
        await act(async () => vi.advanceTimersByTime(250));
        view.rerender({ query: "new" });
        await act(async () => vi.advanceTimersByTime(250));
        expect(view.result.current.strong).toBe(2);
        expect(view.result.current.phase).toBe("meaning");
        await act(async () => {
            newWords.resolve(answer(1));
            oldWords.resolve(answer(99));
            oldMeaning.reject(new Error("old request failed"));
        });
        expect(view.result.current.strong).toBe(2);
        expect(view.result.current.phase).toBe("meaning");
        expect(view.result.current.searching).toBe(false);
    });

    it("clears results when disabled and cancels pending semantic work on unmount", async () => {
        files.filesSearch.mockResolvedValue(answer(3));
        const view = renderHook(({ enabled }) => useFileSearch("lease", enabled, 40), {
            initialProps: { enabled: true },
        });
        await act(async () => undefined);
        expect(view.result.current.strong).toBe(3);
        view.rerender({ enabled: false });
        expect(view.result.current.strong).toBe(0);
        expect(view.result.current.phase).toBeNull();
        view.rerender({ enabled: true });
        view.unmount();
        await act(async () => vi.advanceTimersByTime(250));
        expect(files.filesSearch.mock.calls.every((call) => call[3] === true)).toBe(true);
    });

    it("keeps same-query word matches when semantic refinement fails", async () => {
        const words: FilesSearchResult = {
            hits: [{
                path: "/fixture/lease.md", kind: "doc", segment: "chunk", segment_id: 1,
                score: 1, z: null, cosine: null, keyword_rank: 1, loc: null, loc_end: null,
                excerpt: "Apartment lease", modified: 0, size: 15, info: null, focus: null,
            }],
            strong: 1,
            meaning: false,
        };
        files.filesSearch.mockResolvedValueOnce(words).mockRejectedValueOnce(new Error("model unavailable"));
        const view = renderHook(() => useFileSearch("lease", true, 40));
        await act(async () => undefined);
        expect(view.result.current.hits).toEqual(words.hits);
        await act(async () => vi.advanceTimersByTime(250));
        expect(view.result.current.hits).toEqual(words.hits);
        expect(view.result.current.strong).toBe(1);
        expect(view.result.current.phase).toBe("words_only");
        expect(view.result.current.searching).toBe(false);
    });

    it("accepts late same-query word matches after semantic refinement fails", async () => {
        const words = deferred();
        files.filesSearch.mockReturnValueOnce(words.promise).mockRejectedValueOnce(new Error("model unavailable"));
        const view = renderHook(() => useFileSearch("lease", true, 40));
        await act(async () => vi.advanceTimersByTime(250));
        await act(async () => words.resolve(answer(3)));
        expect(view.result.current.strong).toBe(3);
        expect(view.result.current.phase).toBe("words_only");
        expect(view.result.current.searching).toBe(false);
    });

    it("does not retain prior-query matches when both new searches fail", async () => {
        files.filesSearch
            .mockResolvedValueOnce(answer(3))
            .mockRejectedValueOnce(new Error("new words failed"))
            .mockRejectedValueOnce(new Error("new meaning failed"));
        const view = renderHook(({ query }) => useFileSearch(query, true, 40), {
            initialProps: { query: "old" },
        });
        await act(async () => undefined);
        expect(view.result.current.strong).toBe(3);
        view.rerender({ query: "new" });
        await act(async () => vi.advanceTimersByTime(250));
        expect(view.result.current.hits).toEqual([]);
        expect(view.result.current.strong).toBe(0);
        expect(view.result.current.phase).toBeNull();
        expect(view.result.current.searching).toBe(false);
    });
});
