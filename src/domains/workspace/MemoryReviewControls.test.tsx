import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";

const mock = vi.hoisted(() => ({ get: vi.fn(), set: vi.fn(), retry: vi.fn() }));
vi.mock("@/shared/ipc/tauri", () => ({ getMemoryReviewStatus: mock.get, setMemoryReviewEnabled: mock.set, retryMemoryReviews: mock.retry }));
import { MemoryReviewControls } from "./MemoryReviewControls";

const status = { configured_enabled: true, worker_enabled: true, pressure_blocked: false, queue_depth: 0,
    last_review_at_ms: 0, last_error_kind: null, last_scan_at_ms: 1_800_000_000_000,
    pending_in_last_scan: 2, retry_in_last_scan: 1, quarantined_in_last_scan: 1,
    completed_in_last_scan: 1, unchanged_in_last_scan: 0 };
afterEach(() => { cleanup(); vi.clearAllMocks(); });

describe("Memory review controls", () => {
    it("saves the preference through an accessible switch and preserves focus while busy", async () => {
        let finish!: (value: typeof status) => void;
        mock.get.mockResolvedValue(status);
        mock.set.mockImplementation(() => new Promise((resolve) => { finish = resolve; }));
        render(<MemoryReviewControls enabled />);
        const toggle = await screen.findByRole("switch", { name: "Improve memory while idle" });
        toggle.focus();
        fireEvent.click(toggle);
        expect(mock.set).toHaveBeenCalledWith(false);
        expect(toggle).toHaveFocus();
        expect(toggle).toHaveAttribute("aria-disabled", "true");
        await act(async () => { finish({ ...status, configured_enabled: false, worker_enabled: false }); });
        expect(toggle).not.toBeChecked();
        expect(toggle).toHaveFocus();
    });
    it("offers bounded retry and explains deferred work without exposing raw errors", async () => {
        mock.get.mockResolvedValue(status);
        mock.retry.mockResolvedValue({ reset: 1, processed: 0, deferred: true });
        render(<MemoryReviewControls enabled />);
        fireEvent.click(await screen.findByRole("button", { name: "Try failed reviews again" }));
        expect(await screen.findByText(/try again when conditions allow/i)).toBeInTheDocument();
        mock.set.mockRejectedValue(new Error("private path"));
        fireEvent.click(screen.getByRole("switch", { name: "Improve memory while idle" }));
        expect(await screen.findByRole("alert")).toHaveTextContent("Could not update memory review");
        expect(document.body).not.toHaveTextContent("private path");
    });
});
