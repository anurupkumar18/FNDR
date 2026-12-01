import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { AskPanel } from "./AskPanel";
import { fndrAnswer, fndrAnswerStop, reopenMemory, listenPrivacyPolicyChanges, type PrivacyPolicyStamp, type ComposedAnswer } from "@/shared/ipc/tauri";

vi.mock("@/shared/ipc/tauri", () => ({ fndrAnswer: vi.fn(), fndrAnswerStop: vi.fn().mockResolvedValue(undefined), listenPrivacyPolicyChanges: vi.fn().mockResolvedValue(() => {}), reopenMemory: vi.fn().mockResolvedValue({ kind: "opened" }) }));

const result = (text: string): ComposedAnswer => ({
    query: "What was the authentication decision?", answer: text,
    evidence: { files: [], commands: [], decisions: [], errors: [], todos: [], urls: [] },
    cards: [], verify_outcome: { kind: "partial_answer", missing: [] }, surfacing_reasons: [],
    conversation_scope: { user_intent: "authentication decision", app: null, time: null },
});

function submit(text: string) {
    fireEvent.change(screen.getByLabelText("Search or ask FNDR"), { target: { value: text } });
    fireEvent.keyDown(screen.getByLabelText("Search or ask FNDR"), { key: "Enter" });
}

afterEach(() => { cleanup(); vi.clearAllMocks(); });

describe("Ask run and conversation scope", () => {
    it("passes only successful user scope to follow-ups and clears it with New chat", async () => {
        vi.mocked(fndrAnswer).mockResolvedValue(result("First answer"));
        render(<AskPanel isVisible onClose={() => {}} onOpenMemoryById={() => {}} />);
        submit("What was the authentication decision?");
        await screen.findByText("First answer");
        submit("Why?");
        await act(async () => {});
        const options = vi.mocked(fndrAnswer).mock.calls[1][2];
        expect(options?.scope).toEqual(result("").conversation_scope);
        expect(JSON.stringify(options)).not.toContain("First answer");
        fireEvent.click(screen.getByRole("button", { name: "New chat" }));
        submit("Different topic");
        expect(vi.mocked(fndrAnswer).mock.calls[2][2]?.scope).toBeUndefined();
    });

    it("retains the last successful scope after a failed or stopped turn", async () => {
        vi.mocked(fndrAnswer).mockResolvedValueOnce(result("First answer"))
            .mockRejectedValueOnce(new Error("failed"))
            .mockResolvedValueOnce(result("Follow-up answer"));
        render(<AskPanel isVisible onClose={() => {}} onOpenMemoryById={() => {}} />);
        submit("What was the authentication decision?");
        await screen.findByText("First answer");
        submit("Another topic");
        await screen.findByText("FNDR couldn't answer right now. Try again in a moment.");
        submit("Why?");
        await screen.findByText("Follow-up answer");
        expect(vi.mocked(fndrAnswer).mock.calls[2][2]?.scope).toEqual(result("").conversation_scope);
    });

    it("keeps the user topic across Why and offers an explicit source action", async () => {
        const implementation = { id: "auth", title: "Authentication implementation", app_name: "Editor", timestamp: 0, summary: "", action: "", context: [], window_title: "auth.rs", score: 1, source_count: 1, raw_snippets: [], reopen_target: "file:///auth.rs" };
        vi.mocked(fndrAnswer).mockResolvedValueOnce(result("First answer"))
            .mockResolvedValueOnce(result("Reason answer"))
            .mockResolvedValueOnce({ ...result("Sources matching the request"), cards: [implementation], observations_only: true });
        render(<AskPanel isVisible onClose={() => {}} onOpenMemoryById={() => {}} />);
        submit("authentication?");
        await screen.findByText("First answer");
        submit("Why?");
        await screen.findByText("Reason answer");
        submit("Open the implementation.");
        await screen.findByText("Sources matching the request");
        expect(vi.mocked(fndrAnswer).mock.calls[2][2]?.scope).toEqual(result("").conversation_scope);
        expect(reopenMemory).not.toHaveBeenCalled();
        fireEvent.click(screen.getByText("Related results (1)"));
        fireEvent.click(screen.getByRole("button", { name: /Related memory · Editor/ }));
        fireEvent.click(screen.getByRole("button", { name: "Open original" }));
        expect(reopenMemory).toHaveBeenCalledWith("auth");
    });

    it("shows source observations with their source instead of presenting inferred status", async () => {
        vi.mocked(fndrAnswer).mockResolvedValue({
            ...result("These are observations from the retrieved sources."), observations_only: true,
            observations: [{ label: "Source label: Proposal", quote: "Proposal: do not release before review.", memory_ids: ["m1"], source_sha256: "a".repeat(64), line: 1 }],
            cards: [{ id: "m1", title: "Review notes", app_name: "Notes", timestamp: 0, summary: "", action: "", context: [], window_title: "", score: 1, source_count: 1, raw_snippets: [] }],
        });
        const open = vi.fn();
        render(<AskPanel isVisible onClose={() => {}} onOpenMemoryById={open} />);
        submit("What was the decision?");
        await screen.findByText(/Proposal: do not release before review/);
        expect(screen.getByText("Source observations")).toBeInTheDocument();
        fireEvent.click(screen.getByRole("button", { name: "Show source 1" }));
        expect(screen.getByRole("region", { name: "Source details" })).toHaveTextContent("Proposal: do not release before review.");
        fireEvent.click(screen.getByRole("button", { name: "Close source details" }));
        expect(screen.getByRole("button", { name: "Show source 1" })).toHaveFocus();
        fireEvent.click(screen.getByRole("button", { name: "Show source 1" }));
        expect(open).not.toHaveBeenCalled();
        fireEvent.click(screen.getByRole("button", { name: "Open memory" }));
        expect(open).toHaveBeenCalledWith("m1");
    });

    it("clears displayed answers and ignores a stale result after privacy changes", async () => {
        let notify!: (stamp: PrivacyPolicyStamp) => void;
        let finish!: (answer: ComposedAnswer) => void;
        vi.mocked(listenPrivacyPolicyChanges).mockImplementationOnce(async (callback) => { notify = callback; return () => {}; });
        vi.mocked(fndrAnswer).mockResolvedValueOnce({ ...result("Prior answer"), policy_stamp: { session: "s", generation: 1 } })
            .mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
        render(<AskPanel isVisible onClose={() => {}} onOpenMemoryById={() => {}} />);
        submit("First question");
        await screen.findByText("Prior answer");
        submit("Why?");
        await act(async () => { notify({ session: "s", generation: 2 }); });
        expect(screen.queryByText("Prior answer")).not.toBeInTheDocument();
        await act(async () => { finish({ ...result("Late answer"), policy_stamp: { session: "s", generation: 1 } }); });
        expect(screen.queryByText("Late answer")).not.toBeInTheDocument();
        await act(async () => { notify({ session: "s", generation: 1 }); });
        expect(screen.queryByText("Prior answer")).not.toBeInTheDocument();
    });

    it("clears an open source peek on privacy change", async () => {
        let notify!: (stamp: PrivacyPolicyStamp) => void;
        vi.mocked(listenPrivacyPolicyChanges).mockImplementationOnce(async (callback) => { notify = callback; return () => {}; });
        vi.mocked(fndrAnswer).mockResolvedValue({
            ...result("Recorded observations"), policy_stamp: { session: "s", generation: 1 }, observations_only: true,
            observations: [{ label: "Source recorded", quote: "Sensitive retained quote", memory_ids: ["m1"], source_sha256: "a".repeat(64), line: 4 }],
            cards: [{ id: "m1", title: "Private title", app_name: "Notes", timestamp: 1, summary: "", action: "", context: [], window_title: "", score: 1, source_count: 1, raw_snippets: [] }],
        });
        render(<AskPanel isVisible onClose={() => {}} onOpenMemoryById={() => {}} />);
        submit("What was decided?");
        await screen.findByText(/Sensitive retained quote/);
        fireEvent.click(screen.getByRole("button", { name: "Show source 1" }));
        expect(screen.getByRole("region", { name: "Source details" })).toHaveTextContent("Sensitive retained quote");
        await act(async () => { notify({ session: "s", generation: 2 }); });
        expect(screen.queryByRole("region", { name: "Source details" })).toBeNull();
        expect(screen.queryByText(/Sensitive retained quote/)).toBeNull();
    });

    it("cancels A, permits B immediately and discards A's late response", async () => {
        let finishA!: (value: ComposedAnswer) => void;
        vi.mocked(fndrAnswer).mockImplementationOnce(() => new Promise((resolve) => { finishA = resolve; }))
            .mockResolvedValueOnce(result("B answer"));
        render(<AskPanel isVisible onClose={() => {}} onOpenMemoryById={() => {}} />);
        submit("A question");
        const a = vi.mocked(fndrAnswer).mock.calls[0][2];
        fireEvent.click(screen.getByRole("button", { name: "Stop" }));
        expect(fndrAnswerStop).toHaveBeenCalledWith(a?.chat_id, a?.run_id);
        submit("B question");
        await screen.findByText("B answer");
        await act(async () => { finishA(result("A late answer")); });
        expect(screen.queryByText("A late answer")).not.toBeInTheDocument();
        const b = vi.mocked(fndrAnswer).mock.calls[1][2];
        expect(b?.run_id).not.toBe(a?.run_id);
        expect(b?.chat_id).toBe(a?.chat_id);
    });
});
