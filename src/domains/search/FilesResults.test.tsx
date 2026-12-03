vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(() => undefined) }));
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";

const fileMocks = vi.hoisted(() => ({
    filesSearch: vi.fn(),
    filesPreview: vi.fn(),
    filesOpen: vi.fn(),
    filesOpenCode: vi.fn(),
    filesReveal: vi.fn(),
    filesCopy: vi.fn(),
    filesThumbnails: vi.fn(),
    filesQuickLook: vi.fn(),
}));
vi.mock("@/shared/ipc/files", () => fileMocks);

import { FilesResults } from "./FilesResults";

function hit(path: string, kind: string, segment: string, loc: number | null = null) {
    return {
        path, kind, segment, loc, score: 3, z: 3, cosine: 0.5, keyword_rank: null, segment_id: path.length,
        loc_end: null, excerpt: null, modified: 0, size: 1, info: null, focus: null,
    };
}

describe("FilesResults", () => {
    beforeEach(() => {
        for (const mock of Object.values(fileMocks)) mock.mockReset();
        fileMocks.filesSearch.mockResolvedValue({
            hits: [hit("/p/dog_on_beach.jpg", "image", "image"), hit("/d/lease.pdf", "pdf", "page", 3)],
            strong: 2,
            meaning: true, policy_stamp: { session: "test", generation: 0 },
        });
        fileMocks.filesPreview.mockResolvedValue({ value: "data:image/jpeg;base64,AAAA", policy_stamp: { session: "test", generation: 0 } });
        fileMocks.filesOpen.mockResolvedValue("default");
        fileMocks.filesReveal.mockResolvedValue(undefined);
        fileMocks.filesCopy.mockResolvedValue(undefined);
        fileMocks.filesThumbnails.mockResolvedValue({ value: { "/p/dog_on_beach.jpg": "data:image/png;base64,AAAA" }, policy_stamp: { session: "test", generation: 0 } });
        fileMocks.filesQuickLook.mockImplementation((path?: string) => Promise.resolve(Boolean(path)));
    });

    afterEach(() => {
        cleanup();
        vi.useRealTimers();
    });

    it("shows words immediately, debounces meaning, and reuses All and Code results", async () => {
        vi.useFakeTimers();
        const view = render(<FilesResults query="lease" />);
        await act(async () => undefined);
        expect(screen.getByRole("option", { name: /lease\.pdf/ })).toBeInTheDocument();
        expect(fileMocks.filesSearch.mock.calls).toEqual([
            ["lease", undefined, 40, true],
            ["code: lease", undefined, 40, true, "lease", undefined, undefined],
        ]);

        view.rerender(<FilesResults query="lease notes" />);
        await act(async () => undefined);
        await act(async () => vi.advanceTimersByTime(249));
        expect(fileMocks.filesSearch.mock.calls.every((call) => call[3] === true)).toBe(true);
        await act(async () => vi.advanceTimersByTime(1));
        expect(fileMocks.filesSearch.mock.calls.filter((call) => call[3] !== true)).toEqual([
            ["lease notes", undefined, 40],
            ["code: lease notes", undefined, 40, undefined, "lease notes", undefined, undefined],
        ]);

        fireEvent.click(screen.getByRole("tab", { name: /Code/ }));
        await act(async () => vi.advanceTimersByTime(250));
        expect(fileMocks.filesSearch).toHaveBeenCalledTimes(6);
    });

    it("passes explicit time and app constraints to both file adapters", async () => {
        render(<FilesResults query="lease" timeFilter="24h" appFilter="Preview" />);
        await act(async () => undefined);
        expect(fileMocks.filesSearch).toHaveBeenCalledWith("lease", undefined, 40, true, undefined, "24h", "Preview");
        expect(fileMocks.filesSearch).toHaveBeenCalledWith("code: lease", undefined, 40, true, "lease", "24h", "Preview");
    });

    it("does not present current files as past observations", async () => {
        vi.useFakeTimers();
        fileMocks.filesSearch.mockResolvedValue({ hits: [], strong: 0, meaning: false, semantic_status: "observation_filter_unsupported", policy_stamp: { session: "test", generation: 0 } });
        render(<FilesResults query="embeddings PDF I read last Tuesday" />);
        await act(async () => undefined);
        await act(async () => vi.advanceTimersByTime(250));
        expect(screen.getByText("Files results are unavailable for this time or app. Saved observations may still match.")).toBeInTheDocument();
    });

    it("labels the observed path and incomplete coverage without claiming old contents", async () => {
        vi.useFakeTimers();
        fileMocks.filesSearch.mockResolvedValue({ hits: [{ ...hit("/d/paper.pdf", "pdf", "page", 2), observed_path_at_ms: 1764100800000 }], strong: 1, meaning: false, semantic_status: "index_contract_unknown", observation_coverage_incomplete: true, policy_stamp: { session: "test", generation: 0 } });
        render(<FilesResults query="PDF embeddings I read Tuesday" />);
        await act(async () => undefined);
        await act(async () => vi.advanceTimersByTime(250));
        expect(screen.getByText("Some observations may be missing from these results.")).toBeInTheDocument();
        expect(screen.getByText("Words only: rebuild the Files index to restore meaning search.")).toBeInTheDocument();
        expect(screen.getByRole("option", { name: /paper\.pdf/ })).toHaveTextContent(/Indexed file result.*path was observed.*file may have changed/);
    });

    it("explains when an old index can search only by words", async () => {
        vi.useFakeTimers();
        fileMocks.filesSearch.mockResolvedValue({ hits: [], strong: 0, meaning: false, semantic_status: "index_contract_unknown", policy_stamp: { session: "test", generation: 0 } });
        render(<FilesResults query="lease" />);
        await act(async () => undefined);
        await act(async () => vi.advanceTimersByTime(250));
        expect(screen.getByText("Words only: rebuild the Files index to restore meaning search.")).toBeInTheDocument();
    });

    it("searches the selected kind independently of the truncated All list", async () => {
        vi.useFakeTimers();
        fileMocks.filesSearch.mockImplementation((_query: string, kinds?: string[]) => Promise.resolve({
            hits: kinds?.includes("pdf")
                ? [hit("/d/filtered-only.pdf", "pdf", "page", 7)]
                : [hit("/d/lease.pdf", "pdf", "page", 3)],
            strong: 1,
            meaning: true, policy_stamp: { session: "test", generation: 0 },
        }));
        render(<FilesResults query="lease" />);
        await act(async () => undefined);
        fireEvent.click(screen.getByRole("tab", { name: "PDFs 1" }));
        await act(async () => undefined);
        expect(fileMocks.filesSearch).toHaveBeenLastCalledWith("lease", ["pdf"], 40, true);
        expect(screen.getByRole("option", { name: /filtered-only\.pdf/ })).toHaveTextContent("p. 7");
        expect(screen.getByRole("tab", { name: "All 1" })).toBeInTheDocument();
        await act(async () => vi.advanceTimersByTime(250));
        expect(fileMocks.filesSearch).toHaveBeenLastCalledWith("lease", ["pdf"], 40);
    });

    it("shows pictures as a grid and other files as a list, and acts on them", async () => {
        render(<FilesResults query="dog lease" />);
        expect(await screen.findByRole("img", { name: "dog_on_beach.jpg" })).toBeInTheDocument();
        const pdf = screen.getByRole("option", { name: /lease\.pdf/ });
        expect(pdf).toHaveTextContent("p. 3");

        fireEvent.click(pdf);
        await waitFor(() => expect(fileMocks.filesOpen).toHaveBeenCalledWith("/d/lease.pdf", 3, undefined, ["dog", "lease"]));
        fireEvent.click(screen.getByRole("button", { name: "Show in Finder" }));
        await waitFor(() => expect(fileMocks.filesReveal).toHaveBeenCalled());
    });

    it("keeps the file row usable when a thumbnail fails", async () => {
        fileMocks.filesThumbnails.mockResolvedValue({ value: { "/d/lease.pdf": "data:image/png;base64,broken" }, policy_stamp: { session: "test", generation: 0 } });
        render(<FilesResults query="lease" />);
        const row = await screen.findByRole("option", { name: /lease\.pdf/ });
        await waitFor(() => expect(row.querySelector("img")).not.toBeNull());
        expect(row).toHaveAttribute("data-thumbnail");
        fireEvent.error(row.querySelector("img")!);
        expect(row).not.toHaveAttribute("data-thumbnail");
        expect(row).toHaveTextContent("lease.pdf");
        expect(row).toHaveTextContent("p. 3");
    });

    it("filters by kind", async () => {
        render(<FilesResults query="lease" />);
        await screen.findByRole("option", { name: /lease\.pdf/ });
        expect(screen.getByRole("tab", { name: "PDFs 1" })).toBeInTheDocument();
        expect(screen.queryByRole("tab", { name: /Videos/ })).not.toBeInTheDocument();
        fireEvent.click(screen.getByRole("tab", { name: "PDFs 1" }));
        await waitFor(() => expect(fileMocks.filesSearch).toHaveBeenCalledWith("lease", ["pdf"], 40, true));
        fireEvent.keyDown(screen.getByRole("region", { name: "Files" }), { key: "8", metaKey: true });
        await waitFor(() => expect(screen.getByRole("tab", { name: /Code/ })).toHaveAttribute("aria-selected", "true"));
    });

    it("adds nothing to a search that found no files", async () => {
        fileMocks.filesSearch.mockResolvedValue({ hits: [], strong: 0, meaning: true, policy_stamp: { session: "test", generation: 0 } });
        const { container } = render(<FilesResults query="zebra" />);
        await waitFor(() => expect(fileMocks.filesSearch).toHaveBeenCalled());
        expect(container).toBeEmptyDOMElement();
    });

    it("shows a scoped empty state while leaving ordinary empty searches hidden", async () => {
        vi.useFakeTimers();
        fileMocks.filesSearch.mockResolvedValue({ hits: [], strong: 0, meaning: true, policy_stamp: { session: "test", generation: 0 } });
        const view = render(<FilesResults query="file: unmatched" />);
        await act(async () => undefined);
        expect(screen.getByRole("region", { name: "Files" })).toBeInTheDocument();
        await act(async () => vi.advanceTimersByTime(250));
        expect(screen.getByText("No files match.")).toBeInTheDocument();
        view.rerender(<FilesResults query="code: unmatched" />);
        await act(async () => undefined);
        await act(async () => vi.advanceTimersByTime(250));
        expect(screen.getByText("No code match.")).toBeInTheDocument();
    });

    it("leaves keyboard activation of filters and action buttons to those controls", async () => {
        render(<FilesResults query="lease" />);
        const pdf = await screen.findByRole("tab", { name: "PDFs 1" });
        fireEvent.keyDown(pdf, { key: "Enter" });
        fireEvent.keyDown(screen.getByRole("button", { name: "Preview" }), { key: " " });
        expect(fileMocks.filesOpen).not.toHaveBeenCalled();
        expect(fileMocks.filesQuickLook).not.toHaveBeenCalled();
    });

    it("moves with the arrows and acts with the keys", async () => {
        render(<FilesResults query="dog lease" />);
        const region = await screen.findByRole("region", { name: "Files" });
        await screen.findByRole("option", { name: /lease\.pdf/ });
        const tile = screen.getByRole("option", { name: "dog_on_beach.jpg" });
        expect(tile).toHaveAttribute("aria-selected", "true");
        fireEvent.keyDown(region, { key: "ArrowDown" });
        await waitFor(() => expect(screen.getByRole("option", { name: /lease\.pdf/ })).toHaveAttribute("aria-selected", "true"));
        fireEvent.keyDown(region, { key: " " });
        await waitFor(() => expect(fileMocks.filesQuickLook).toHaveBeenCalledWith("/d/lease.pdf"));
        fireEvent.keyDown(region, { key: "Enter", metaKey: true });
        await waitFor(() => expect(fileMocks.filesReveal).toHaveBeenCalledWith("/d/lease.pdf"));
        fireEvent.keyDown(region, { key: "c", metaKey: true });
        await waitFor(() => expect(fileMocks.filesCopy).toHaveBeenCalledWith("/d/lease.pdf"));
    });

    it("takes the filter Quick Find handed over", async () => {
        render(<FilesResults query="lease" opened={{ query: "lease", kinds: ["pdf"] }} />);
        await waitFor(() => expect(fileMocks.filesSearch).toHaveBeenCalledWith("lease", ["pdf"], 40, true));
    });

    it("honors typed code and file scopes as well as filter clicks", async () => {
        const view = render(<FilesResults query="code: refreshAccessToken" />);
        await waitFor(() => expect(screen.getByRole("tab", { name: /Code/ })).toHaveAttribute("aria-selected", "true"));
        view.rerender(<FilesResults query="file: lease" />);
        await waitFor(() => expect(fileMocks.filesSearch).toHaveBeenCalledWith("lease", undefined, 40, true));
        expect(screen.getByRole("tab", { name: /All/ })).toHaveAttribute("aria-selected", "true");
    });
});
