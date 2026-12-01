import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { OutputsPanel } from "./OutputsPanel";
import * as ipc from "@/shared/ipc/tauri";

vi.mock("@/shared/ipc/tauri", () => ({
    generateDailyOutput: vi.fn(),
    getPrivacyPolicyStamp: vi.fn(),
    listenPrivacyPolicyChanges: vi.fn().mockResolvedValue(() => {}),
    renderDailyOutput: vi.fn(),
    saveDailyOutput: vi.fn(),
    outputDestinationStatus: vi.fn(),
    setOutputDestination: vi.fn(),
    proposeDailyOutputSend: vi.fn(),
    resolveDailyOutputSend: vi.fn(),
    sendDailyOutputAllowed: vi.fn(),
    trustOutputDestination: vi.fn(),
    listOutputAllowedDestinations: vi.fn(),
    forgetOutputAllowedDestination: vi.fn(),
}));

const doc: ipc.DailyOutputDoc = {
    id: "d1",
    kind: "standup",
    title: "Standup · Oct 15",
    start_ms: 1,
    end_ms: 2,
    generated_at_ms: 3,
    model_polished: false,
    policy_stamp: { session: "test", generation: 0 },
    coverage: "text_unavailable",
    sections: [{
        heading: "Recorded observations",
        lines: [{
            text: "Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan",
            project: null,
            citations: [{ kind: "memory", id: "memory-1", memory_id: "memory-1" }],
        }],
    }],
};

const card: ipc.DailyOutputApprovalCard = {
    approval_id: "approval-1",
    tool: "outputs.post_slack",
    action: "Post to Slack",
    destination: "hooks.slack.com",
    title: doc.title,
    body: "# Standup\n- Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan [1]",
    bytes: 60,
    expires_at_ms: Date.now() + 120_000,
    trimmed: false,
};

beforeEach(() => {
    vi.mocked(ipc.getPrivacyPolicyStamp).mockResolvedValue({ session: "test", generation: 0 });
    vi.mocked(ipc.listenPrivacyPolicyChanges).mockResolvedValue(() => {});
    vi.mocked(ipc.generateDailyOutput).mockResolvedValue(doc);
    vi.mocked(ipc.renderDailyOutput).mockResolvedValue(card.body);
    vi.mocked(ipc.outputDestinationStatus).mockResolvedValue({
        slack_webhook: true,
        linear_api_key: false,
        linear_team_id: false,
    });
    vi.mocked(ipc.proposeDailyOutputSend).mockResolvedValue(card);
    vi.mocked(ipc.sendDailyOutputAllowed).mockResolvedValue(null);
    vi.mocked(ipc.listOutputAllowedDestinations).mockResolvedValue([]);
    vi.mocked(ipc.trustOutputDestination).mockResolvedValue("trusted-1");
    vi.mocked(ipc.resolveDailyOutputSend).mockResolvedValue({
        tool: card.tool,
        destination: card.destination,
        detail: "Posted to Slack.",
        trust_id: "trust-1",
    });
});

afterEach(() => {
    cleanup();
    vi.clearAllMocks();
});

describe("OutputsPanel", () => {
    it("waits for the initial policy snapshot without discarding the first request", async () => {
        let finish!: (value: ipc.PrivacyPolicyStamp) => void;
        vi.mocked(ipc.getPrivacyPolicyStamp).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await waitFor(() => expect(ipc.getPrivacyPolicyStamp).toHaveBeenCalledTimes(1));
        expect(ipc.generateDailyOutput).not.toHaveBeenCalled();
        await act(async () => finish({ session: "test", generation: 0 }));
        expect(await screen.findByText(/Source recorded in Editor/)).toBeInTheDocument();
        expect(screen.queryByText(/Privacy settings changed/)).toBeNull();
    });

    it("recovers after an unavailable initial snapshot when a later policy event arrives", async () => {
        let notify!: (stamp: ipc.PrivacyPolicyStamp) => void;
        vi.mocked(ipc.listenPrivacyPolicyChanges).mockImplementation(async (handler) => { notify = handler; return () => {}; });
        vi.mocked(ipc.getPrivacyPolicyStamp).mockRejectedValueOnce(new Error("Privacy mutation in progress"))
            .mockResolvedValueOnce({ session: "test", generation: 2 });
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        expect(await screen.findByRole("alert")).toHaveTextContent("Privacy mutation in progress");
        expect(ipc.generateDailyOutput).not.toHaveBeenCalled();
        await act(async () => notify({ session: "test", generation: 2 }));
        await waitFor(() => expect(ipc.getPrivacyPolicyStamp).toHaveBeenCalledTimes(2));
        vi.mocked(ipc.generateDailyOutput).mockResolvedValueOnce({ ...doc, policy_stamp: { session: "test", generation: 2 } });
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        expect(await screen.findByText(/Source recorded in Editor/)).toBeInTheDocument();
    });

    it("retries once when the recovery event arrives before a failed snapshot settles", async () => {
        let notify!: (stamp: ipc.PrivacyPolicyStamp) => void;
        let reject!: (reason: Error) => void;
        vi.mocked(ipc.listenPrivacyPolicyChanges).mockImplementation(async (handler) => { notify = handler; return () => {}; });
        vi.mocked(ipc.getPrivacyPolicyStamp).mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }))
            .mockResolvedValueOnce({ session: "test", generation: 3 });
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        await waitFor(() => expect(ipc.getPrivacyPolicyStamp).toHaveBeenCalledTimes(1));
        await act(async () => notify({ session: "test", generation: 3 }));
        await act(async () => reject(new Error("Privacy mutation in progress")));
        await waitFor(() => expect(ipc.getPrivacyPolicyStamp).toHaveBeenCalledTimes(2));
        vi.mocked(ipc.generateDailyOutput).mockResolvedValueOnce({ ...doc, policy_stamp: { session: "test", generation: 2 } });
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        expect(await screen.findByRole("alert")).toHaveTextContent("Privacy status changed");
        expect(screen.queryByText(/Source recorded in Editor/)).toBeNull();
        vi.mocked(ipc.generateDailyOutput).mockResolvedValueOnce({ ...doc, policy_stamp: { session: "test", generation: 3 } });
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        expect(await screen.findByText(/Source recorded in Editor/)).toBeInTheDocument();
    });

    it("keeps a newer event watermark while the initial snapshot is pending", async () => {
        let notify!: (stamp: ipc.PrivacyPolicyStamp) => void;
        let finish!: (stamp: ipc.PrivacyPolicyStamp) => void;
        vi.mocked(ipc.listenPrivacyPolicyChanges).mockImplementation(async (handler) => { notify = handler; return () => {}; });
        vi.mocked(ipc.getPrivacyPolicyStamp).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        await waitFor(() => expect(ipc.getPrivacyPolicyStamp).toHaveBeenCalledTimes(1));
        await act(async () => notify({ session: "test", generation: 2 }));
        await act(async () => finish({ session: "test", generation: 0 }));
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        expect(await screen.findByRole("alert")).toHaveTextContent("Privacy status changed");
        expect(screen.queryByText(/Source recorded in Editor/)).toBeNull();
    });

    it("cancels generation if the range changes before the initial snapshot", async () => {
        let finish!: (stamp: ipc.PrivacyPolicyStamp) => void;
        vi.mocked(ipc.getPrivacyPolicyStamp).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await waitFor(() => expect(ipc.getPrivacyPolicyStamp).toHaveBeenCalledTimes(1));
        fireEvent.click(screen.getByRole("button", { name: "Today" }));
        await act(async () => finish({ session: "test", generation: 0 }));
        expect(ipc.generateDailyOutput).not.toHaveBeenCalled();
    });

    it.each([undefined, { session: "foreign", generation: 0 }, { session: "test", generation: -1 }])("rejects an absent or stale output stamp", async (stamp) => {
        vi.mocked(ipc.generateDailyOutput).mockResolvedValueOnce({ ...doc, policy_stamp: stamp } as ipc.DailyOutputDoc);
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        expect(await screen.findByRole("alert")).toHaveTextContent("Privacy status changed");
        expect(screen.queryByText(/Source recorded in Editor/)).toBeNull();
    });

    it("generates a cited standup and opens its source memory", async () => {
        const openMemory = vi.fn();
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={openMemory} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await screen.findByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan");
        expect(ipc.generateDailyOutput).toHaveBeenCalledWith("standup", expect.any(Number), expect.any(Number), false);
        expect(screen.getByRole("button", { name: "Open source 1" })).toHaveTextContent("[1]");
        expect(screen.getByRole("button", { name: "Open source 1" })).not.toHaveAttribute("title", expect.stringContaining("memory-1"));
        fireEvent.click(screen.getByRole("button", { name: "Open source 1" }));
        expect(openMemory).toHaveBeenCalledWith("memory-1");
    });

    it("offers today without changing the default yesterday range", async () => {
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        const from = screen.getByLabelText("From") as HTMLInputElement;
        const through = screen.getByLabelText("Through") as HTMLInputElement;
        const yesterday = from.value;
        expect(through.value).toBe(yesterday);
        fireEvent.click(screen.getByRole("button", { name: "Today" }));
        expect(from.value).toBe(through.value);
        expect(from.value).not.toBe(yesterday);
    });

    it("does not show a result for a range changed while generation runs", async () => {
        let finish!: (value: ipc.DailyOutputDoc) => void;
        vi.mocked(ipc.generateDailyOutput).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await waitFor(() => expect(ipc.generateDailyOutput).toHaveBeenCalledTimes(1));
        fireEvent.click(screen.getByRole("button", { name: "Today" }));
        await act(async () => finish(doc));
        expect(screen.queryByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan")).toBeNull();
        expect(screen.queryByRole("button", { name: "Post to Slack" })).toBeNull();
    });

    it("retracts output and pending response on privacy change", async () => {
        let notify!: (stamp: ipc.PrivacyPolicyStamp) => void;
        vi.mocked(ipc.listenPrivacyPolicyChanges).mockImplementation(async (handler) => { notify = handler; return () => {}; });
        let finish!: (value: ipc.DailyOutputDoc) => void;
        vi.mocked(ipc.generateDailyOutput).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await waitFor(() => expect(ipc.generateDailyOutput).toHaveBeenCalledTimes(1));
        await act(async () => notify({ session: "test", generation: 2 }));
        await act(async () => finish({ ...doc, policy_stamp: { session: "test", generation: 1 } }));
        expect(screen.queryByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan")).toBeNull();
        expect(screen.getByRole("status")).toHaveTextContent("Privacy settings changed");
    });

    it("does not restore an approval card after the range changes", async () => {
        let finish!: (value: ipc.DailyOutputApprovalCard) => void;
        vi.mocked(ipc.proposeDailyOutputSend).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await screen.findByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan");
        fireEvent.click(screen.getByRole("button", { name: "Post to Slack" }));
        await waitFor(() => expect(ipc.proposeDailyOutputSend).toHaveBeenCalledTimes(1));
        fireEvent.click(screen.getByRole("button", { name: "Today" }));
        await act(async () => finish(card));
        expect(screen.queryByRole("alertdialog")).toBeNull();
        expect(ipc.resolveDailyOutputSend).not.toHaveBeenCalled();
    });

    it("does not restore a late approval after privacy changes", async () => {
        let notify!: (stamp: ipc.PrivacyPolicyStamp) => void;
        vi.mocked(ipc.listenPrivacyPolicyChanges).mockImplementation(async (handler) => { notify = handler; return () => {}; });
        let finish!: (value: ipc.DailyOutputApprovalCard) => void;
        vi.mocked(ipc.proposeDailyOutputSend).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await screen.findByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan");
        fireEvent.click(screen.getByRole("button", { name: "Post to Slack" }));
        await waitFor(() => expect(ipc.proposeDailyOutputSend).toHaveBeenCalledTimes(1));
        await act(async () => notify({ session: "test", generation: 2 }));
        await act(async () => finish(card));
        expect(screen.queryByRole("alertdialog")).toBeNull();
        expect(screen.queryByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan")).toBeNull();
    });

    it("keeps citations in saved output", async () => {
        vi.mocked(ipc.saveDailyOutput).mockResolvedValue("/tmp/standup.md");
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await screen.findByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan");
        expect(screen.queryByLabelText("Include sources in copy and save")).not.toBeInTheDocument();
        fireEvent.click(screen.getByRole("button", { name: "Save file" }));
        await waitFor(() => expect(ipc.saveDailyOutput).toHaveBeenCalledWith("d1", "markdown"));
    });

    it("does not restore a save status after privacy changes", async () => {
        let notify!: (stamp: ipc.PrivacyPolicyStamp) => void;
        vi.mocked(ipc.listenPrivacyPolicyChanges).mockImplementation(async (handler) => { notify = handler; return () => {}; });
        let finish!: (value: string | null) => void;
        vi.mocked(ipc.saveDailyOutput).mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await screen.findByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan");
        fireEvent.click(screen.getByRole("button", { name: "Save file" }));
        await waitFor(() => expect(ipc.saveDailyOutput).toHaveBeenCalledTimes(1));
        await act(async () => notify({ session: "test", generation: 2 }));
        await act(async () => finish("/synthetic/standup.md"));
        expect(screen.queryByText(/Saved to/)).toBeNull();
        expect(screen.getByRole("status")).toHaveTextContent("Privacy settings changed");
    });

    it("shows the exact destination and body before posting", async () => {
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await screen.findByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan");
        fireEvent.click(screen.getByRole("button", { name: "Post to Slack" }));
        expect(await screen.findByText("hooks.slack.com")).toBeInTheDocument();
        expect(screen.getByRole("alertdialog").querySelector("pre")?.textContent).toBe(card.body);
        expect(ipc.resolveDailyOutputSend).not.toHaveBeenCalled();
        fireEvent.click(screen.getByRole("button", { name: "Approve send" }));
        await waitFor(() => expect(ipc.resolveDailyOutputSend).toHaveBeenCalledWith("approval-1", true));
    });

    it("declines a send when the card is cancelled", async () => {
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await screen.findByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan");
        fireEvent.click(screen.getByRole("button", { name: "Post to Slack" }));
        await screen.findByText("hooks.slack.com");
        fireEvent.click(screen.getByRole("button", { name: "Cancel send" }));
        await waitFor(() => expect(ipc.resolveDailyOutputSend).toHaveBeenCalledWith("approval-1", false));
    });

    it("offers an exact destination allow list only after a successful approved send", async () => {
        render(<OutputsPanel isVisible onClose={vi.fn()} onOpenMemoryById={vi.fn()} />);
        fireEvent.click(screen.getByRole("button", { name: "Generate" }));
        await screen.findByText("Source recorded in Editor at 2026-10-15 09:00: Review the Atlas export plan");
        expect(screen.queryByRole("button", { name: "Always allow this destination" })).not.toBeInTheDocument();
        fireEvent.click(screen.getByRole("button", { name: "Post to Slack" }));
        await screen.findByText("hooks.slack.com");
        fireEvent.click(screen.getByRole("button", { name: "Approve send" }));
        fireEvent.click(await screen.findByRole("button", { name: "Always allow this destination" }));
        await waitFor(() => expect(ipc.trustOutputDestination).toHaveBeenCalledWith("trust-1"));
        vi.mocked(ipc.sendDailyOutputAllowed).mockResolvedValueOnce({
            tool: card.tool,
            destination: card.destination,
            detail: "Posted to Slack.",
            trust_id: "trust-2",
        });
        fireEvent.click(screen.getByRole("button", { name: "Post to Slack" }));
        await waitFor(() => expect(ipc.sendDailyOutputAllowed).toHaveBeenCalledTimes(2));
        expect(ipc.proposeDailyOutputSend).toHaveBeenCalledTimes(1);
    });
});
