import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import type { GraphNode, PrivacyPolicyStamp } from "@/shared/ipc/tauri";

const mock = vi.hoisted(() => ({
    listen: vi.fn(), inspector: vi.fn(),
    node: { id: "node", label: "Authentication", node_type: "entity", confidence: 1, source_memory_ids: ["m1"] },
    load: vi.fn(), fetchNode: vi.fn(),
}));
vi.mock("@/shared/ipc/tauri", () => ({
    listenPrivacyPolicyChanges: mock.listen,
    getMemoryDebugInspector: mock.inspector,
    listMemoryCards: vi.fn().mockResolvedValue([]),
    listNeedsSignalMemoryCards: vi.fn().mockResolvedValue([]),
}));
vi.mock("@/shared/ipc/onboarding", () => ({ recordOnboardingFunnelEvent: vi.fn() }));
vi.mock("./useGraph", () => ({ GRAPH_SIM_MAX_TICKS: 1, useGraph: () => ({
    subgraph: { nodes: [mock.node], edges: [], louvain: {} }, loading: false, error: null,
    load: mock.load, fetchNodeDetail: mock.fetchNode, fetchPath: vi.fn(),
    acceptPolicyStamp: (stamp: PrivacyPolicyStamp) => stamp.session === "s" && stamp.generation === 1,
}) }));
vi.mock("./KnowledgeGraph", () => ({ KnowledgeGraph: ({ onNodeClick }: { onNodeClick: (node: GraphNode) => void }) =>
    <button onClick={() => onNodeClick(mock.node as GraphNode)}>Select source node</button>,
}));

import { MemoryCardsPanel } from "./MemoryCardsPanel";

const inspector = {
    memory_id: "m1", memory_context: "Current description", policy_stamp: { session: "s", generation: 1 },
    review_backlog: { pending: 0, pending_visual_semantics: 0, review_failed: 0 },
    raw_ocr_evidence: { parsed_raw_evidence: { review_history: [{ at_ms: 1_800_000_000_000,
        interpretation: "derived_unverified", previous: { display_summary: "Earlier description" } }] } },
};

afterEach(() => { cleanup(); vi.clearAllMocks(); sessionStorage.clear(); });

describe("History privacy boundary", () => {
    it("shows prior descriptions only after inspection and clears them on a newer privacy event", async () => {
        let notify!: (stamp: PrivacyPolicyStamp) => void;
        mock.listen.mockImplementation(async (callback) => { notify = callback; return () => {}; });
        mock.fetchNode.mockResolvedValue(mock.node);
        mock.inspector.mockResolvedValue(inspector);
        render(<MemoryCardsPanel isVisible onClose={() => {}} appNames={[]} feature="graph" />);
        fireEvent.click(await screen.findByRole("button", { name: "Select source node" }));
        fireEvent.click(await screen.findByText("Previous descriptions"));
        expect(screen.getByText("Earlier description")).toBeInTheDocument();
        await act(async () => { notify({ session: "s", generation: 2 }); });
        expect(screen.queryByText("Earlier description")).not.toBeInTheDocument();
    });
    it("discards an inspector response that arrives after a privacy event", async () => {
        let notify!: (stamp: PrivacyPolicyStamp) => void;
        let finish!: (value: typeof inspector) => void;
        mock.listen.mockImplementation(async (callback) => { notify = callback; return () => {}; });
        mock.fetchNode.mockResolvedValue(mock.node);
        mock.inspector.mockImplementation(() => new Promise((resolve) => { finish = resolve; }));
        render(<MemoryCardsPanel isVisible onClose={() => {}} appNames={[]} feature="graph" />);
        fireEvent.click(await screen.findByRole("button", { name: "Select source node" }));
        await act(async () => { await Promise.resolve(); });
        await act(async () => { notify({ session: "s", generation: 2 }); finish(inspector); });
        expect(screen.queryByText("Previous descriptions")).not.toBeInTheDocument();
    });
});
