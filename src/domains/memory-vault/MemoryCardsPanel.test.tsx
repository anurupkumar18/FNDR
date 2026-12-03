import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryCardsPanel } from "./MemoryCardsPanel";
import {
    findVisuallySimilarMemories,
    findGraphPath,
    getFullGraph,
    getMemoryDebugInspector,
    getNodeDetail,
    listMemoryCards,
    listNeedsSignalMemoryCards,
    reopenMemory,
} from "@/shared/ipc/tauri";
import type { MemoryCard, SearchResult } from "@/shared/ipc/tauri";

const recordOnboardingFunnelEvent = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));
vi.mock("@/shared/ipc/onboarding", () => ({ recordOnboardingFunnelEvent }));
vi.mock("./KnowledgeGraph", () => ({
    KnowledgeGraph: ({ nodes, onNodeClick }: { nodes: import("@/shared/ipc/tauri").InsightGraphNode[]; onNodeClick: (node: import("@/shared/ipc/tauri").InsightGraphNode) => void }) => (
        <div>{nodes.map((node) => <button key={node.id} onClick={() => onNodeClick(node)}>Select {node.label}</button>)}</div>
    ),
}));

vi.mock("@/shared/ipc/tauri", () => ({
    deleteMemory: vi.fn(),
    findVisuallySimilarMemories: vi.fn().mockResolvedValue([]),
    findGraphPath: vi.fn(),
    fndrBuildContextPack: vi.fn().mockResolvedValue({}),
    fndrGetMemorySourceStatements: vi.fn().mockResolvedValue([]),
    fndrGetRelatedMemories: vi.fn().mockResolvedValue([]),
    getMemoryDebugInspector: vi.fn().mockResolvedValue({}),
    getNodeDetail: vi.fn(),
    listenPrivacyPolicyChanges: vi.fn().mockResolvedValue(() => {}),
    listMemoryCards: vi.fn(),
    listNeedsSignalMemoryCards: vi.fn().mockResolvedValue([]),
    reopenMemory: vi.fn().mockResolvedValue(true),
    getFullGraph: vi.fn().mockResolvedValue({ value: { nodes: [], edges: [], louvain: {}, cluster_0_name: "" }, policy_stamp: { session: "test", generation: 0 }, coverage: "complete" }),
    getGraphForProject: vi.fn().mockResolvedValue({ value: { nodes: [], edges: [], louvain: {}, cluster_0_name: "" }, policy_stamp: { session: "test", generation: 0 }, coverage: "complete" }),
    getContextRuntimeStatus: vi.fn().mockResolvedValue({
        status: "idle",
        mcp_running: false,
        active_project: null,
        current_context_pack: null,
        recent_pack_count: 0,
        activity_event_count: 0,
        decision_count: 0,
        failed_writes: 0,
        last_error: null,
        latest_pack_summary: null,
        latest_pack_tokens_used: 0,
    }),
}));

function card(index: number): MemoryCard {
    return {
        id: `memory-${index}`,
        title: `Memory ${index}`,
        summary: `Worked through memory loading issue ${index}.`,
        action: "Reviewed memory loading",
        context: ["FNDR"],
        timestamp: Date.now() - index * 31 * 60 * 1000,
        app_name: "VS Code",
        window_title: `Memory ${index}`,
        score: 1,
        source_count: 1,
        raw_snippets: [`Worked through memory loading issue ${index}.`],
    };
}

afterEach(() => {
    cleanup();
    vi.clearAllMocks();
    vi.useRealTimers();
});

/** Local 3 pm on Sep 22 2026, so Today and Yesterday never straddle midnight mid-test. */
const VAULT_NOW = new Date(2026, 8, 22, 15, 0).getTime();
const HOUR = 60 * 60 * 1000;

function renderVault() {
    return render(
        <MemoryCardsPanel isVisible onClose={() => {}} appNames={["VS Code"]} feature="vault" />,
    );
}

describe("MemoryCardsPanel", () => {
    it("opens the requested memory after the permitted vault index loads", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue([card(1), card(2)]);
        render(<MemoryCardsPanel isVisible onClose={() => {}} appNames={["VS Code"]} feature="vault" focusMemoryId="memory-2" />);

        const details = await screen.findByRole("dialog", { name: "Expanded memory: Window: Memory 2" });
        expect(details).toBeInTheDocument();
        fireEvent.click(within(details).getByRole("button", { name: "Close memory details" }));
        expect(screen.queryByRole("dialog", { name: "Expanded memory: Window: Memory 2" })).not.toBeInTheDocument();
    });

    it("does not open a requested memory absent from the current permitted index", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue([card(1)]);
        render(<MemoryCardsPanel isVisible onClose={() => {}} appNames={["VS Code"]} feature="vault" focusMemoryId="memory-2" />);

        await screen.findByRole("button", { name: "Open memory: Window: Memory 1" });
        expect(screen.queryByRole("dialog", { name: /Expanded memory:/ })).not.toBeInTheDocument();
    });

    it("shows an evidence-backed trace when the vault index finishes loading", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue([card(1), card(2)]);

        render(
            <MemoryCardsPanel
                isVisible
                onClose={vi.fn()}
                appNames={["VS Code"]}
                feature="vault"
            />,
        );

        const trace = await screen.findByLabelText("Memory Vault loading activity");
        expect(within(trace).getByText("Loaded saved-memory index")).toBeInTheDocument();
        fireEvent.click(within(trace).getByRole("button", { name: "Show Memory Vault loading activity details" }));
        expect(within(trace).getByText("2 memories returned")).toBeInTheDocument();
        expect(within(trace).getByText(/verified result/i)).toBeInTheDocument();
    });

    it("offers Try again when the vault cannot load, and loads again on it", async () => {
        vi.mocked(listMemoryCards).mockRejectedValueOnce(new Error("store busy")).mockResolvedValueOnce([card(1)]);
        renderVault();

        const alert = await screen.findByRole("alert");
        expect(within(alert).getByRole("heading", { name: "Memories could not load" })).toBeInTheDocument();
        expect(alert).toHaveTextContent("store busy");
        fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));

        expect(await screen.findByRole("button", { name: "Open memory: Window: Memory 1" })).toBeInTheDocument();
        expect(listMemoryCards).toHaveBeenCalledTimes(2);
    });

    it("tells an empty vault from a filter with no matches, and clears filters in one click", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue([card(1)]);
        renderVault();
        await screen.findByRole("button", { name: "Open memory: Window: Memory 1" });

        fireEvent.change(screen.getByRole("searchbox", { name: "Filter memories by text" }), {
            target: { value: "nothing like this" },
        });
        expect(screen.getByRole("heading", { name: "No memories match these filters" })).toBeInTheDocument();
        fireEvent.click(screen.getByRole("button", { name: "Clear filters" }));
        expect(screen.getByRole("button", { name: "Open memory: Window: Memory 1" })).toBeInTheDocument();

        cleanup();
        vi.mocked(listMemoryCards).mockResolvedValue([]);
        renderVault();
        expect(await screen.findByRole("heading", { name: "No memories yet" })).toBeInTheDocument();
    });

    it("owns modal focus, closes on Escape, and restores the invoking control", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue([]);
        const onClose = vi.fn();
        const panel = (visible: boolean) => (
            <>
                <button type="button">Vault launcher</button>
                <MemoryCardsPanel
                    isVisible={visible}
                    onClose={onClose}
                    appNames={[]}
                    feature="vault"
                />
            </>
        );
        const { rerender } = render(panel(false));
        const launcher = screen.getByRole("button", { name: "Vault launcher" });
        launcher.focus();

        rerender(panel(true));
        const closeButton = screen.getByRole("button", { name: "Close Memory Vault" });
        await waitFor(() => expect(closeButton).toHaveFocus());
        fireEvent.keyDown(screen.getByRole("dialog", { name: "Memory Vault" }), { key: "Escape" });
        expect(onClose).toHaveBeenCalledTimes(1);

        rerender(panel(false));
        await waitFor(() => expect(launcher).toHaveFocus());
    });

    it("requests the full all-app browse limit and renders returned cards", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue(
            Array.from({ length: 1500 }, (_, index) => card(index))
        );

        render(
            <MemoryCardsPanel
                isVisible={true}
                onClose={() => {}}
                appNames={["VS Code"]}
                feature="vault"
            />
        );

        await waitFor(() => {
            expect(listMemoryCards).toHaveBeenCalledWith(1500, null);
        });
        expect(await screen.findByText("1,500 memories")).toBeInTheDocument();
        expect(screen.getByRole("button", { name: "Close Memory Vault" })).toBeInTheDocument();
        expect(screen.getByRole("combobox", { name: "App" })).toBeInTheDocument();
        expect(screen.getByRole("combobox", { name: "When" })).toBeInTheDocument();
        expect(screen.getByRole("combobox", { name: "Activity" })).toBeInTheDocument();
        expect(screen.getByText("Showing 300 of 1,500")).toBeInTheDocument();
        expect(document.querySelector('[data-card-id="memory-300"]')).toBeNull();

        fireEvent.click(screen.getByRole("button", { name: "Show 300 more memories" }));

        await waitFor(() => expect(document.querySelector('[data-card-id="memory-300"]')).toBeInTheDocument());
    });

    it("keeps low-signal captures out of the normal list and reveals only their safe review metadata", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue([card(1)]);
        vi.mocked(listNeedsSignalMemoryCards).mockResolvedValue([
            {
                card: { ...card(2), app_name: "ChatGPT", title: "ChatGPT_178970.png" },
                reason_code: "filename_only",
                reason: "Only a filename or app label was available.",
            },
        ]);

        render(
            <MemoryCardsPanel
                isVisible={true}
                onClose={() => {}}
                appNames={["VS Code", "ChatGPT"]}
                feature="vault"
            />,
        );

        expect(await screen.findByRole("button", { name: "Open memory: Window: Memory 1" })).toBeInTheDocument();
        expect(screen.queryByText("ChatGPT_178970.png")).toBeNull();

        fireEvent.click(await screen.findByRole("button", { name: "Vault options" }));
        fireEvent.click(screen.getByRole("menuitem", { name: "Excluded captures (1)" }));

        expect(await screen.findByText("Only a filename or app label was available.")).toBeInTheDocument();
        expect(
            within(screen.getByLabelText("Excluded captures queue")).getByText("ChatGPT"),
        ).toBeInTheDocument();
        expect(screen.queryByText("ChatGPT_178970.png")).toBeNull();
    });

    it("opens a human-readable memory without automatically exposing developer diagnostics", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue([card(1)]);

        render(
            <MemoryCardsPanel
                isVisible={true}
                onClose={() => {}}
                appNames={["VS Code"]}
                feature="vault"
            />,
        );

        fireEvent.click(await screen.findByRole("button", { name: "Open memory: Window: Memory 1" }));

        expect(
            await screen.findByRole("dialog", { name: "Expanded memory: Window: Memory 1" }),
        ).toBeInTheDocument();
        expect(getMemoryDebugInspector).not.toHaveBeenCalled();
        expect(screen.queryByText(/"memory_id"/)).not.toBeInTheDocument();
    });

    it("shows visual-similarity progress and lets the user open a returned memory", async () => {
        let resolveSimilar: (results: SearchResult[]) => void = () => {};
        vi.mocked(findVisuallySimilarMemories).mockImplementation(
            () => new Promise((resolve) => {
                resolveSimilar = resolve;
            }),
        );
        vi.mocked(listMemoryCards).mockResolvedValue([card(1), card(2)]);

        render(
            <MemoryCardsPanel
                isVisible={true}
                onClose={() => {}}
                appNames={["VS Code"]}
                feature="vault"
            />,
        );

        fireEvent.click(await screen.findByRole("button", { name: "Open memory: Window: Memory 1" }));
        fireEvent.click(screen.getByRole("button", { name: "Find similar screens" }));

        expect(screen.getByRole("button", { name: "Finding similar screens" })).toBeDisabled();

        resolveSimilar([
            {
                id: "memory-2",
                timestamp: Date.now(),
                app_name: "VS Code",
                window_title: "Memory 2",
                session_id: "session-2",
                text: "A related screen",
                snippet: "A related screen",
                score: 0.91,
            },
        ]);

        const result = await screen.findByRole("button", {
            name: "Open visually similar memory: Memory 2",
        });
        const trace = screen.getByRole("region", { name: "Visual similarity activity" });
        expect(trace).toHaveTextContent("Compared local visual embeddings");
        fireEvent.click(within(trace).getByRole("button", {
            name: "Show Visual similarity activity details",
        }));
        expect(trace).toHaveTextContent("CLIP image index");
        expect(trace).toHaveTextContent("1 match returned");
        fireEvent.click(result);
        expect(
            await screen.findByRole("dialog", { name: "Expanded memory: Window: Memory 2" }),
        ).toBeInTheDocument();
    });

    it("does not offer screen similarity for an agent note", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue([{ ...card(1), source_type: "agent", added_by: "Claude Code" }]);
        render(<MemoryCardsPanel isVisible={true} onClose={() => {}} appNames={["Agent note"]} feature="vault" />);
        fireEvent.click(await screen.findByRole("button", { name: "Open memory: Memory 1" }));
        expect(await screen.findByRole("dialog", { name: "Expanded memory: Memory 1" })).toBeTruthy();
        expect(screen.queryByRole("button", { name: "Find similar screens" })).toBeNull();
        expect(findVisuallySimilarMemories).not.toHaveBeenCalled();
    });

    it("groups memories by day, then by project or app thread, with a source icon per row", async () => {
        vi.useFakeTimers({ now: VAULT_NOW, toFake: ["Date"] });
        vi.mocked(listMemoryCards).mockResolvedValue([
            { ...card(1), title: "Read the essay rubric", project: "HIST 2100 essay", app_name: "Google Chrome", url: "https://canvas.example.edu/a/7", timestamp: VAULT_NOW - HOUR },
            { ...card(2), title: "Read chapter 4", project: "HIST 2100 essay", app_name: "Preview", reopen_target: "file:///tmp/fixtures/reader.pdf", timestamp: VAULT_NOW - 2 * HOUR },
            { ...card(3), title: "Ran the test suite", app_name: "Terminal", timestamp: VAULT_NOW - 24 * HOUR },
        ]);

        renderVault();

        const today = await screen.findByRole("region", { name: "Today" });
        expect(within(today).getByRole("heading", { name: /HIST 2100 essay/ })).toBeInTheDocument();
        expect(within(today).getByRole("img", { name: "Web page" })).toBeInTheDocument();
        expect(within(today).getByRole("img", { name: "Document" })).toBeInTheDocument();
        const yesterday = screen.getByRole("region", { name: "Yesterday" });
        expect(within(yesterday).getByRole("heading", { name: /Terminal/ })).toBeInTheDocument();
        expect(within(yesterday).getByRole("button", { name: "Open memory: Window: Memory 3" })).toBeInTheDocument();
        expect(within(yesterday).getByRole("img", { name: "Screen capture" })).toBeInTheDocument();
    });

    it("folds near-duplicates behind an N similar toggle that expands them in place", async () => {
        vi.useFakeTimers({ now: VAULT_NOW, toFake: ["Date"] });
        vi.mocked(listMemoryCards).mockResolvedValue(
            [1, 2, 3].map((index) => ({
                ...card(index),
                title: "Drafted the demo script",
                app_name: "Notes",
                project: "Beta demo",
                timestamp: VAULT_NOW - index * 10 * 60 * 1000,
            })),
        );

        renderVault();

        const toggle = await screen.findByRole("button", { name: /^2 more moments/ });
        expect(screen.getAllByRole("button", { name: /Open memory: Window: Memory [123]/ })).toHaveLength(1);
        expect(toggle).toHaveAttribute("aria-expanded", "false");

        fireEvent.click(toggle);

        expect(toggle).toHaveAttribute("aria-expanded", "true");
        expect(screen.getAllByRole("button", { name: /Open memory: Window: Memory [123]/ })).toHaveLength(3);
    });

    it("prints the folded session time range on its row", async () => {
        vi.useFakeTimers({ now: VAULT_NOW, toFake: ["Date"] });
        vi.mocked(listMemoryCards).mockResolvedValue([
            { ...card(1), title: "First moment", timestamp: VAULT_NOW - 60 * 60 * 1000 },
            { ...card(2), title: "Second moment", timestamp: VAULT_NOW - 35 * 60 * 1000 },
            { ...card(3), title: "Latest moment", timestamp: VAULT_NOW - 10 * 60 * 1000 },
        ]);

        renderVault();

        expect(await screen.findByLabelText("Session time range")).toHaveTextContent(/to/);
    });

    it("says how long a session ran and shows its most detailed earlier moment", async () => {
        vi.useFakeTimers({ now: VAULT_NOW, toFake: ["Date"] });
        const earlier = "Measured the parallel loop with four threads and recorded a speedup of 3.1.";
        vi.mocked(listMemoryCards).mockResolvedValue([
            { ...card(1), title: "Latest moment", timestamp: VAULT_NOW - 10 * 60 * 1000 },
            {
                ...card(2),
                title: "Second moment",
                insight_what_happened: earlier,
                timestamp: VAULT_NOW - 35 * 60 * 1000,
            },
            { ...card(3), title: "First moment", decision_count: 2, timestamp: VAULT_NOW - 52 * 60 * 1000 },
        ]);

        renderVault();

        expect(await screen.findByRole("button", { name: /^2 more moments/ })).toHaveTextContent(
            "3 moments over 42 min",
        );
        expect(screen.getByText("In this session").parentElement).toHaveTextContent("2 decisions");
        expect(screen.queryByText(earlier)).toBeNull();
        expect(screen.queryByText("Earlier in this session")).toBeNull();
    });

    it("links a session to one in another app that touched the same file", async () => {
        vi.useFakeTimers({ now: VAULT_NOW, toFake: ["Date"] });
        vi.mocked(listMemoryCards).mockResolvedValue([
            {
                ...card(1),
                title: "Edited the ranking rule",
                app_name: "Visual Studio Code",
                files_touched: ["src/retrieve.rs"],
                timestamp: VAULT_NOW - 5 * 60 * 1000,
            },
            {
                ...card(2),
                title: "Ran the tests",
                app_name: "Terminal",
                files_touched: ["retrieve.rs"],
                timestamp: VAULT_NOW - 8 * 60 * 1000,
            },
        ]);

        renderVault();

        const [first] = await screen.findAllByText("Same stretch of work");
        const link = within(first.parentElement!).getByRole("button", { name: "Terminal" });
        fireEvent.click(link);
        expect(document.activeElement).toHaveAccessibleName("Open memory: Window: Memory 2");
    });

    it("reopens a row's source in one click and a folded duplicate's source in two", async () => {
        vi.useFakeTimers({ now: VAULT_NOW, toFake: ["Date"] });
        vi.mocked(listMemoryCards).mockResolvedValue([
            { ...card(1), title: "Read the rubric", app_name: "Google Chrome", reopen_target: "https://canvas.example.edu/a/7", timestamp: VAULT_NOW - HOUR },
            { ...card(2), title: "Read the rubric", app_name: "Google Chrome", reopen_target: "https://canvas.example.edu/a/8", timestamp: VAULT_NOW - 2 * HOUR },
        ]);
        vi.mocked(reopenMemory).mockResolvedValue({ kind: "opened" });

        renderVault();

        fireEvent.click(await screen.findByRole("button", { name: "Open in Google Chrome: Read the rubric" }));
        expect(reopenMemory).toHaveBeenLastCalledWith("memory-1");
        await waitFor(() => expect(recordOnboardingFunnelEvent).toHaveBeenCalledWith("reopen_succeeded"));

        fireEvent.click(screen.getByRole("button", { name: /^1 more moment/ }));
        fireEvent.click(screen.getAllByRole("button", { name: "Open in Google Chrome: Read the rubric" })[1]);
        expect(reopenMemory).toHaveBeenLastCalledWith("memory-2");
    });

    it("keeps the graph strip behind a Connections toggle", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue([card(1)]);

        renderVault();

        fireEvent.click(await screen.findByRole("button", { name: "Vault options" }));
        const toggle = screen.getByRole("menuitem", { name: "Connections" });
        expect(toggle).toHaveAttribute("aria-pressed", "false");
        expect(screen.queryByRole("region", { name: "Connections" })).toBeNull();
        expect(getFullGraph).not.toHaveBeenCalled();

        fireEvent.click(toggle);

        const strip = screen.getByRole("region", { name: "Connections" });
        await waitFor(() => expect(getFullGraph).toHaveBeenCalledTimes(1));
        expect(await within(strip).findByText("No connections to show yet.")).toBeInTheDocument();

        fireEvent.click(screen.getByRole("button", { name: "Vault options" }));
        const activeToggle = screen.getByRole("menuitem", { name: "Connections" });
        expect(activeToggle).toHaveAttribute("aria-pressed", "true");
        fireEvent.click(activeToggle);
        expect(screen.queryByRole("region", { name: "Connections" })).toBeNull();
    });

    it("retracts rendered graph detail when a newer path response precedes its policy event", async () => {
        const oldNode = { id: "old", node_type: "memory", label: "Old selected label", confidence: 1, source_memory_ids: ["memory-1"], created_at: "2026-01-01", updated_at: "2026-01-01", stale: false, metadata: {} };
        const nextNode = { ...oldNode, id: "next", label: "Next selected label" };
        const stamp = (generation: number) => ({ session: "test", generation });
        vi.mocked(listMemoryCards).mockResolvedValue([card(1)]);
        vi.mocked(getFullGraph)
            .mockResolvedValueOnce({ value: { nodes: [oldNode, nextNode], edges: [] }, policy_stamp: stamp(1), coverage: "incomplete" })
            .mockResolvedValue({ value: { nodes: [oldNode, nextNode], edges: [] }, policy_stamp: stamp(2), coverage: "incomplete" });
        vi.mocked(getNodeDetail)
            .mockResolvedValueOnce({ value: oldNode, policy_stamp: stamp(1), coverage: "incomplete" })
            .mockResolvedValueOnce({ value: nextNode, policy_stamp: stamp(1), coverage: "incomplete" });
        vi.mocked(findGraphPath).mockResolvedValue({ value: { nodes: ["old", "next"], avg_confidence: 1 }, policy_stamp: stamp(2), coverage: "incomplete" });
        vi.mocked(getMemoryDebugInspector).mockResolvedValue({ memory_id: "memory-1", policy_stamp: stamp(1), review_backlog: { pending: 7, pending_visual_semantics: 0, review_failed: 0 }, raw_ocr_evidence: "{}" } as never);
        const { rerender } = render(<MemoryCardsPanel isVisible onClose={() => {}} appNames={["VS Code"]} feature="graph" />);
        fireEvent.click(await screen.findByRole("button", { name: "Select Old selected label" }));
        expect(await screen.findByRole("complementary", { name: "Graph node detail" })).toHaveTextContent("Old selected label");
        expect(await screen.findByLabelText("Review backlog counts")).toHaveTextContent("7 pending");

        fireEvent.click(screen.getByRole("button", { name: "Set path start" }));
        fireEvent.click(screen.getByRole("button", { name: "Select Next selected label" }));
        expect(await screen.findByRole("complementary", { name: "Graph node detail" })).toHaveTextContent("Next selected label");
        expect(await screen.findByLabelText("Review backlog counts")).toHaveTextContent("7 pending");
        fireEvent.click(screen.getByRole("button", { name: "Find path here" }));
        await waitFor(() => expect(findGraphPath).toHaveBeenCalledTimes(1));
        await waitFor(() => expect(screen.queryByRole("complementary", { name: "Graph node detail" })).toBeNull());
        expect(screen.queryByText("Old selected label")).toBeNull();
        expect(screen.queryByLabelText("Review backlog counts")).toBeNull();
        rerender(<MemoryCardsPanel isVisible onClose={() => {}} appNames={["VS Code"]} feature="vault" />);
        expect(await screen.findByRole("button", { name: "Open memory: Window: Memory 1" })).toBeInTheDocument();
        rerender(<MemoryCardsPanel isVisible onClose={() => {}} appNames={["VS Code"]} feature="graph" />);
        expect(await screen.findByRole("button", { name: "Select Next selected label" })).toBeInTheDocument();
        expect(screen.queryByRole("complementary", { name: "Graph node detail" })).toBeNull();
        expect(screen.queryByLabelText("Review backlog counts")).toBeNull();
    });

    it("retracts graph detail when an inspector response has a newer privacy stamp", async () => {
        const node = { id: "old", node_type: "memory", label: "Old graph detail", confidence: 1, source_memory_ids: ["memory-1"], created_at: "2026-01-01", updated_at: "2026-01-01", stale: false, metadata: {} };
        const stamp = (generation: number) => ({ session: "test", generation });
        let resolveInspector!: (value: never) => void;
        vi.mocked(listMemoryCards).mockResolvedValue([card(1)]);
        vi.mocked(getFullGraph)
            .mockResolvedValueOnce({ value: { nodes: [node], edges: [] }, policy_stamp: stamp(1), coverage: "incomplete" })
            .mockResolvedValue({ value: { nodes: [node], edges: [] }, policy_stamp: stamp(2), coverage: "incomplete" });
        vi.mocked(getNodeDetail).mockResolvedValue({ value: node, policy_stamp: stamp(1), coverage: "incomplete" });
        vi.mocked(getMemoryDebugInspector).mockImplementation(() => new Promise((resolve) => { resolveInspector = resolve; }));
        const { rerender } = render(<MemoryCardsPanel isVisible onClose={() => {}} appNames={["VS Code"]} feature="graph" />);
        fireEvent.click(await screen.findByRole("button", { name: "Select Old graph detail" }));
        expect(await screen.findByRole("complementary", { name: "Graph node detail" })).toHaveTextContent("Old graph detail");
        await waitFor(() => expect(getMemoryDebugInspector).toHaveBeenCalledTimes(1));
        resolveInspector({ memory_id: "memory-1", policy_stamp: stamp(2), review_backlog: { pending: 9, pending_visual_semantics: 0, review_failed: 0 }, raw_ocr_evidence: "{}" } as never);
        await waitFor(() => expect(screen.queryByRole("complementary", { name: "Graph node detail" })).toBeNull());
        expect(screen.queryByLabelText("Review backlog counts")).toBeNull();
        rerender(<MemoryCardsPanel isVisible onClose={() => {}} appNames={["VS Code"]} feature="vault" />);
        expect(await screen.findByRole("button", { name: "Open memory: Window: Memory 1" })).toBeInTheDocument();
        rerender(<MemoryCardsPanel isVisible onClose={() => {}} appNames={["VS Code"]} feature="graph" />);
        expect(await screen.findByRole("button", { name: "Select Old graph detail" })).toBeInTheDocument();
        expect(screen.queryByRole("complementary", { name: "Graph node detail" })).toBeNull();
        expect(screen.queryByLabelText("Review backlog counts")).toBeNull();
    });

    it("puts Connections and Excluded captures in the same overflow menu", async () => {
        vi.mocked(listMemoryCards).mockResolvedValue([card(1)]);
        vi.mocked(listNeedsSignalMemoryCards).mockResolvedValue([
            { card: card(2), reason_code: "low_signal", reason: "Not enough context." },
        ]);

        renderVault();

        expect(screen.queryByRole("menu")).toBeNull();
        fireEvent.click(await screen.findByRole("button", { name: "Vault options" }));
        const menu = screen.getByRole("menu", { name: "Memory Vault options" });
        expect(within(menu).getByRole("menuitem", { name: "Connections" })).toBeInTheDocument();
        expect(within(menu).getByRole("menuitem", { name: "Excluded captures (1)" })).toBeInTheDocument();
    });
});
