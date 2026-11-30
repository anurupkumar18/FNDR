import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";

const files = vi.hoisted(() => ({
    filesPreview: vi.fn(),
    filesPassage: vi.fn(),
    filesClip: vi.fn(),
    filesReveal: vi.fn(),
}));
vi.mock("@/shared/ipc/files", () => files);
const events = vi.hoisted(() => ({ handler: null as null | ((event: { payload: { session: string; generation: number } }) => void), sourceHandler: null as null | (() => void) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(async (name, handler) => {
    if (name === "files://source-changed") { events.sourceHandler = handler; return () => { events.sourceHandler = null; }; }
    events.handler = handler; return () => { events.handler = null; };
}) }));
const stamp = { session: "test", generation: 0 };

import { FilePreview } from "./FileResult";
import { fileDetails, matchReason } from "./fileHit";
import type { FileHit } from "@/shared/ipc/files";

function hit(partial: Partial<FileHit>): FileHit {
    return {
        path: "/Users/a/Recordings/podcast.m4a", kind: "audio", score: 3, z: 3, cosine: 0.5, keyword_rank: null,
        segment: "audio", segment_id: 4, loc: 25, loc_end: 55, excerpt: null, modified: 1_790_000_000, size: 2_100_000,
        info: { duration: 192 }, focus: null, ...partial,
    };
}

describe("FilePreview", () => {
    beforeEach(() => {
        for (const mock of Object.values(files)) mock.mockReset();
        files.filesPreview.mockResolvedValue({ value: "data:image/jpeg;base64,AAAA", policy_stamp: stamp });
        files.filesPassage.mockResolvedValue({ text: null, policy_stamp: stamp });
        files.filesClip.mockResolvedValue({ value: "data:audio/mp4;base64,AAAA", policy_stamp: stamp });
        files.filesReveal.mockResolvedValue(undefined);
    });

    afterEach(() => cleanup());

    it("plays a recording from the moment that matched, and says why it is here", async () => {
        const { container } = render(<FilePreview hit={hit({})} onClose={() => undefined} />);
        expect(screen.getByText("0:25 – 0:55")).toBeInTheDocument();
        expect(screen.getByText("Matches what’s heard at 0:25")).toBeInTheDocument();
        await waitFor(() => expect(screen.getByRole("button", { name: "Play from 0:25" })).toBeEnabled());
        fireEvent.click(screen.getByRole("button", { name: "Play from 0:25" }));
        await waitFor(() => expect(files.filesClip).toHaveBeenCalledWith("/Users/a/Recordings/podcast.m4a", "audio", 25));
        await waitFor(() => expect(container.querySelector("audio")?.getAttribute("src")).toBe("data:audio/mp4;base64,AAAA"));
        fireEvent.click(screen.getByRole("button", { name: "/Users/a/Recordings" }));
        await waitFor(() => expect(files.filesReveal).toHaveBeenCalledWith("/Users/a/Recordings/podcast.m4a"));
    });

    it("drops a clip that arrives after the preview moved to another file", async () => {
        let finish: (value: { value: string; policy_stamp: typeof stamp }) => void = () => undefined;
        files.filesClip.mockReturnValue(new Promise<{ value: string; policy_stamp: typeof stamp }>((resolve) => (finish = resolve)));
        const { container, rerender } = render(<FilePreview hit={hit({})} onClose={() => undefined} />);
        await waitFor(() => expect(screen.getByRole("button", { name: "Play from 0:25" })).toBeEnabled());
        fireEvent.click(screen.getByRole("button", { name: "Play from 0:25" }));
        rerender(<FilePreview hit={hit({ path: "/Users/a/Recordings/other.m4a", loc: 40 })} onClose={() => undefined} />);
        finish({ value: "data:audio/mp4;base64,OLD", policy_stamp: stamp });
        await Promise.resolve();
        expect(container.querySelector("audio")).toBeNull();
        expect(screen.getByRole("button", { name: "Play from 0:40" })).toBeInTheDocument();
    });

    it("drops a delayed image when privacy changes", async () => {
        let finish: (value: { value: string; policy_stamp: typeof stamp }) => void = () => undefined;
        files.filesPreview.mockReturnValue(new Promise((resolve) => { finish = resolve; }));
        const image = hit({ path: "/synthetic/photo.jpg", kind: "image", segment: "image", loc: null });
        const { container } = render(<FilePreview hit={image} onClose={() => undefined} />);
        await waitFor(() => expect(files.filesPreview).toHaveBeenCalled());
        events.handler?.({ payload: { session: "test", generation: 1 } });
        finish({ value: "data:image/png;base64,OLD", policy_stamp: stamp });
        await waitFor(() => expect(container.querySelector(".file-preview-image")).toBeNull());
    });

    it("shows the matching PDF passage alongside its page image", async () => {
        files.filesPassage.mockResolvedValue({ text: "Either party may end the lease with written notice.", policy_stamp: stamp });
        const pdf = hit({ path: "/synthetic/lease.pdf", kind: "pdf", segment: "page", loc: 3 });
        render(<FilePreview hit={pdf} query="written notice" onClose={() => undefined} />);
        expect(await screen.findByText(/Either party may end the lease/)).toBeInTheDocument();
        expect(files.filesPassage).toHaveBeenCalledWith(pdf.path, pdf.segment_id, pdf.provenance);
    });

    it("clears an indexed passage on a source change", async () => {
        files.filesPassage.mockResolvedValue({ text: "old indexed passage", policy_stamp: stamp });
        render(<FilePreview hit={hit({ path: "/synthetic/old.md", kind: "doc", segment: "chunk" })} onClose={() => undefined} />);
        expect(await screen.findByText(/old indexed passage/)).toBeInTheDocument();
        fireEvent.click(screen.getByRole("region", { name: "Preview of old.md" }));
        events.sourceHandler?.();
        await waitFor(() => expect(screen.queryByText(/old indexed passage/)).not.toBeInTheDocument());
    });

    it("does not show a stale excerpt when the passage cannot be resolved", async () => {
        const old = hit({ path: "/synthetic/old.md", kind: "doc", segment: "chunk", excerpt: "stale confidential text" });
        render(<FilePreview hit={old} onClose={() => undefined} />);
        expect(await screen.findByText("This passage is no longer available. Search again for the current file.")).toBeInTheDocument();
        expect(screen.queryByText("stale confidential text")).not.toBeInTheDocument();
    });

    it("clears a passage when privacy changes", async () => {
        files.filesPassage.mockResolvedValue({ text: "private passage", policy_stamp: stamp });
        const doc = hit({ path: "/synthetic/doc.md", kind: "doc", segment: "chunk" });
        render(<FilePreview hit={doc} onClose={() => undefined} />);
        expect(await screen.findByText("private passage")).toBeInTheDocument();
        events.handler?.({ payload: { session: "test", generation: 1 } });
        await waitFor(() => expect(screen.queryByText("private passage")).not.toBeInTheDocument());
    });

    it("shows code with line numbers and the line it opens at", async () => {
        files.filesPassage.mockResolvedValue({ text: "import time\n\ndef retry_with_backoff(call):\n    pass", policy_stamp: stamp });
        const code = hit({
            path: "/Users/a/code/retry.py", kind: "code", segment: "lines", loc: 10, loc_end: 13, focus: 12,
            info: { lines: 40 }, size: 900,
        });
        render(<FilePreview hit={code} query="code: retry backoff" onClose={() => undefined} />);
        const lines = await screen.findByLabelText("The lines that matched");
        expect(lines).toHaveTextContent("10import time");
        const focused = lines.querySelector("[data-focus]");
        expect(focused).toHaveTextContent("12def retry_with_backoff(call):");
        expect([...(focused?.querySelectorAll("mark") ?? [])].map((mark) => mark.textContent)).toEqual(["retry", "backoff"]);
        expect(screen.getByText(/Python · 40 lines · .* · 900 bytes/)).toBeInTheDocument();
    });
});

describe("matchReason and fileDetails", () => {
    it("words the reason as DigUp does", () => {
        expect(matchReason(hit({ kind: "video", segment: "frame", loc: 6 }))).toBe("Matches the frame at 0:06");
        expect(matchReason(hit({ kind: "pdf", segment: "page", loc: 3 }))).toBe("Matches the text on page 3");
        expect(matchReason(hit({ kind: "screenshot", segment: "image", loc: null }))).toBe("Matches what’s on screen");
        expect(matchReason(hit({ z: null, keyword_rank: 2 }))).toBe("Has your words");
        expect(matchReason(hit({ z: 0.4, keyword_rank: null }))).toBe("Matches its name");
    });

    it("lists what the file is", () => {
        expect(fileDetails(hit({}))).toMatch(/^Recording · .* · 3:12 · 2\.1 MB$/);
        expect(fileDetails(hit({ kind: "pdf", segment: "page", info: { pages: 463, read_to: 120 }, size: 23_000_000 }))).toMatch(
            /^PDF · .* · 463 pages, 120 read so far · 23 MB$/,
        );
        expect(fileDetails(hit({ kind: "image", segment: "image", info: { width: 1440, height: 900 }, size: 0 }))).toMatch(
            /^Picture · .* · 1440 × 900$/,
        );
    });
});
