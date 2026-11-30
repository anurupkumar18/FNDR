import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import {
    backfillGraphFromExistingMemories,
    MemoryCard,
    MemoryDebugInspector,
    SearchResult,
    deleteMemory,
    findVisuallySimilarMemories,
    getMemoryDebugInspector,
    listMemoryCards,
    listNeedsSignalMemoryCards,
    listenPrivacyPolicyChanges,
    type PrivacyPolicyStamp,
    reopenMemory,
    type GraphNode,
    type NeedsSignalCard,
} from "@/shared/ipc/tauri";
import { reopenOutcomeMessage } from "@/shared/reopenOutcome";
import { recordOnboardingFunnelEvent } from "@/shared/ipc/onboarding";
import "./MemoryCardsPanel.css";
import { InsightLayers } from "./InsightLayers";
import { PreviousDescriptions } from "./PreviousDescriptions";
import { KnowledgeGraph } from "./KnowledgeGraph";
import { GRAPH_SIM_MAX_TICKS, useGraph } from "./useGraph";
import { ExpandedMemoryCard } from "./ExpandedMemoryCard";
import { VaultDayList, type VaultReopenPhase } from "./VaultDayList";
import { groupVaultMemories } from "./vaultGrouping";
import { matchesPerspective, type Perspective } from "./perspectiveFilter";
import { KnowledgeGraph3D, GraphErrorBoundary } from "@/features/graph/components";
import { useModalFocus } from "@/shared/hooks/useModalFocus";
import { ThinkingIndicator } from "@/shared/components/ThinkingIndicator";
import { PanelState } from "@/shared/components/PanelState";
import { PanelHeader } from "@/shared/components/PanelHeader";
import { ActivityTrace } from "@/shared/components/ActivityTrace";
import {
    beginActivityTrace,
    recordActivityStep,
    type ActivityTraceSnapshot,
} from "@/shared/activity/activityTrace";

const VAULT_BROWSE_STORAGE_KEY = "fndr.memoryVault.browseMode";

function readStoredBrowseMode(): "list" | "graph" | "project" {
    try {
        const raw = sessionStorage.getItem(VAULT_BROWSE_STORAGE_KEY);
        if (raw === "list" || raw === "graph" || raw === "project") {
            return raw;
        }
    } catch {
        /* private mode */
    }
    return "graph";
}

interface MemoryCardsPanelProps {
    isVisible: boolean;
    onClose: () => void;
    appNames: string[];
    onMemoryDeleted?: (memoryId: string) => void;
    feature?: "mixed" | "vault" | "graph";
    focusMemoryId?: string | null;
    onOpenMemoryById?: (memoryId: string) => void;
}

const APP_FILTER_ALL = "__all__";
const TIME_FILTER_ALL = "__time_all__";
const PERSPECTIVE_FILTER_ALL = "__perspective_all__";
const MEMORY_RENDER_BATCH = 300;

type TimeFilter =
    | typeof TIME_FILTER_ALL
    | "last_hour"
    | "today"
    | "last_24h"
    | "last_7d";

type PerspectiveFilter = typeof PERSPECTIVE_FILTER_ALL | Perspective;

const TIME_FILTER_OPTIONS: Array<{ value: TimeFilter; label: string }> = [
    { value: TIME_FILTER_ALL, label: "All history" },
    { value: "last_hour", label: "Last hour" },
    { value: "today", label: "Today" },
    { value: "last_24h", label: "Last 24 hours" },
    { value: "last_7d", label: "Last 7 days" },
];

const PERSPECTIVE_FILTER_OPTIONS: Array<{ value: PerspectiveFilter; label: string }> = [
    { value: PERSPECTIVE_FILTER_ALL, label: "All activities" },
    { value: "web", label: "Web pages" },
    { value: "coding", label: "Coding sessions" },
    { value: "meetings", label: "Meetings" },
    { value: "communication", label: "Communication" },
    { value: "docs", label: "Docs & writing" },
];

function matchesFilters(
    card: MemoryCard,
    timeFilter: TimeFilter,
    perspectiveFilter: PerspectiveFilter
): boolean {
    const now = Date.now();
    const timestamp = Number(card.timestamp) || 0;

    // 1. Time Filtering
    if (timeFilter !== TIME_FILTER_ALL && timestamp > 0) {
        if (timeFilter === "last_hour" && timestamp < now - 60 * 60 * 1000) return false;
        if (timeFilter === "today" && new Date(timestamp).toDateString() !== new Date(now).toDateString()) return false;
        if (timeFilter === "last_24h" && timestamp < now - 24 * 60 * 60 * 1000) return false;
        if (timeFilter === "last_7d" && timestamp < now - 7 * 24 * 60 * 60 * 1000) return false;
    }

    // 2. Perspective Filtering
    return perspectiveFilter === PERSPECTIVE_FILTER_ALL || matchesPerspective(card, perspectiveFilter);
}

export function MemoryCardsPanel({
    isVisible,
    onClose,
    appNames,
    onMemoryDeleted,
    feature = "mixed",
    focusMemoryId = null,
    onOpenMemoryById,
}: MemoryCardsPanelProps) {
    const [browseMode, setBrowseMode] = useState<"list" | "graph" | "project">(() => {
        if (feature === "vault") {
            return "list";
        }
        if (feature === "graph") {
            const stored = readStoredBrowseMode();
            return stored === "list" ? "graph" : stored;
        }
        return readStoredBrowseMode();
    });
    const [use3DGraph, setUse3DGraph] = useState(false);
    const [selectedGraphNode, setSelectedGraphNode] = useState<GraphNode | null>(null);
    const [graphNodeDetail, setGraphNodeDetail] = useState<GraphNode | null>(null);
    const [graphDetailLoading, setGraphDetailLoading] = useState(false);
    const [memoryInspector, setMemoryInspector] = useState<MemoryDebugInspector | null>(null);
    const [memoryInspectorLoading, setMemoryInspectorLoading] = useState(false);
    const inspectorSeq = useRef(0);
    const policyStamp = useRef<PrivacyPolicyStamp | undefined>(undefined);
    const policyReady = useRef<Promise<void>>(Promise.resolve());
    const [pathFromId, setPathFromId] = useState<string | null>(null);
    const [pathHighlightIds, setPathHighlightIds] = useState<string[] | null>(null);
    const [hubHighlightIds, setHubHighlightIds] = useState<string[] | null>(null);

    const {
        subgraph,
        loading: graphLoading,
        error: graphError,
        coverage: graphCoverage,
        privacyRevision: graphPrivacyRevision,
        acceptPolicyStamp: acceptGraphPolicyStamp,
        load: loadGraph,
        fetchNodeDetail,
        fetchPath,
    } = useGraph();

    const [cards, setCards] = useState<MemoryCard[]>([]);
    const [needsSignalCards, setNeedsSignalCards] = useState<NeedsSignalCard[]>([]);
    const [showNeedsSignal, setShowNeedsSignal] = useState(false);
    const [showConnections, setShowConnections] = useState(false);
    const [showVaultMenu, setShowVaultMenu] = useState(false);
    const [loading, setLoading] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const [reloadKey, setReloadKey] = useState(0);
    const [vaultActivity, setVaultActivity] = useState<ActivityTraceSnapshot | null>(null);
    const [appFilter, setAppFilter] = useState<string>(APP_FILTER_ALL);
    const [vaultQuery, setVaultQuery] = useState("");
    const [timeFilter, setTimeFilter] = useState<TimeFilter>(TIME_FILTER_ALL);
    const [perspectiveFilter, setPerspectiveFilter] = useState<PerspectiveFilter>(PERSPECTIVE_FILTER_ALL);
    const [renderedCardLimit, setRenderedCardLimit] = useState(MEMORY_RENDER_BATCH);
    const [deletingId, setDeletingId] = useState<string | null>(null);
    // Image-to-image (CLIP) similar-screens state, keyed by seed card id.
    const [openSimilarIds, setOpenSimilarIds] = useState<Set<string>>(new Set());
    const [similarById, setSimilarById] = useState<Record<string, SearchResult[]>>({});
    const [similarLoadingId, setSimilarLoadingId] = useState<string | null>(null);
    const [similarErrorById, setSimilarErrorById] = useState<Record<string, string>>({});
    const [similarActivityById, setSimilarActivityById] = useState<Record<string, ActivityTraceSnapshot>>({});
    /** Currently-expanded card id (one modal at a time). */
    const [openExpandedId, setOpenExpandedId] = useState<string | null>(null);
    const handledFocusId = useRef<string | null>(null);
    const [reopenStatusById, setReopenStatusById] = useState<Record<string, string>>({});
    const [reopenPhaseById, setReopenPhaseById] = useState<Record<string, VaultReopenPhase>>({});
    const [reopenNoteById, setReopenNoteById] = useState<Record<string, string>>({});
    const reopenTimersRef = useRef<Map<string, number>>(new Map());

    useLayoutEffect(() => {
        let disposed = false;
        let unlisten: (() => void) | undefined;
        policyReady.current = listenPrivacyPolicyChanges((stamp) => {
            const previous = policyStamp.current;
            if (previous?.session === stamp.session && previous.generation >= stamp.generation) return;
            policyStamp.current = stamp;
            ++inspectorSeq.current;
            setSelectedGraphNode(null);
            setGraphNodeDetail(null);
            setPathFromId(null);
            setPathHighlightIds(null);
            setMemoryInspector(null);
            setMemoryInspectorLoading(false);
            setGraphDetailLoading(false);
        }).then((dispose) => { if (disposed) dispose(); else unlisten = dispose; });
        void policyReady.current.catch(() => {});
        return () => { disposed = true; ++inspectorSeq.current; unlisten?.(); };
    }, []);

    useLayoutEffect(() => {
        if (graphPrivacyRevision === 0) return;
        ++inspectorSeq.current;
        setSelectedGraphNode(null);
        setGraphNodeDetail(null);
        setPathFromId(null);
        setPathHighlightIds(null);
        setMemoryInspector(null);
        setMemoryInspectorLoading(false);
        setGraphDetailLoading(false);
    }, [graphPrivacyRevision]);

    useEffect(() => {
        const timers = reopenTimersRef.current;
        return () => timers.forEach((timer) => window.clearTimeout(timer));
    }, []);

    const setReopenPhase = (memoryId: string, phase: VaultReopenPhase | null) => {
        setReopenPhaseById((previous) => {
            const next = { ...previous };
            if (phase) next[memoryId] = phase;
            else delete next[memoryId];
            return next;
        });
    };

    const setReopenNote = (memoryId: string, note: string | null) => {
        setReopenNoteById((previous) => {
            const next = { ...previous };
            if (note) next[memoryId] = note;
            else delete next[memoryId];
            return next;
        });
    };
    const dialogRef = useRef<HTMLDivElement>(null);
    const closeButtonRef = useRef<HTMLButtonElement>(null);
    useModalFocus(isVisible, dialogRef, closeButtonRef, onClose);

    const isVaultFeature = feature === "vault";
    const isGraphFeature = feature === "graph";
    const showListSurface = !isGraphFeature && browseMode === "list";
    const showGraphSurface = !isVaultFeature && (browseMode === "graph" || browseMode === "project");
    const showEmbeddedGraphStrip = showListSurface && showConnections;
    const wantsGraph = !isVaultFeature || showConnections;

    useEffect(() => {
        if (feature === "vault" && browseMode !== "list") {
            setBrowseMode("list");
            return;
        }
        if (feature === "graph" && browseMode === "list") {
            setBrowseMode("graph");
        }
    }, [feature, browseMode]);

    useEffect(() => {
        try {
            if (feature === "vault") {
                return;
            }
            sessionStorage.setItem(VAULT_BROWSE_STORAGE_KEY, browseMode);
        } catch {
            /* ignore */
        }
    }, [browseMode, feature]);

    const selectableApps = useMemo(() => {
        return appNames
            .map((name) => name.trim())
            .filter((name) => name.length > 0)
            .sort((a, b) => a.localeCompare(b));
    }, [appNames]);

    const filteredCards = useMemo(() => {
        const needle = vaultQuery.trim().toLowerCase();
        return cards.filter(
            (card) =>
                matchesFilters(card, timeFilter, perspectiveFilter) &&
                (!needle ||
                    `${card.title} ${card.summary} ${card.display_summary ?? ""} ${card.app_name} ${card.window_title}`
                        .toLowerCase()
                        .includes(needle))
        );
    }, [cards, timeFilter, perspectiveFilter, vaultQuery]);

    const filtersActive =
        vaultQuery.trim().length > 0 ||
        appFilter !== APP_FILTER_ALL ||
        timeFilter !== TIME_FILTER_ALL ||
        perspectiveFilter !== PERSPECTIVE_FILTER_ALL;

    const clearFilters = () => {
        setVaultQuery("");
        setAppFilter(APP_FILTER_ALL);
        setTimeFilter(TIME_FILTER_ALL);
        setPerspectiveFilter(PERSPECTIVE_FILTER_ALL);
    };

    const vaultDays = useMemo(
        () => groupVaultMemories(filteredCards.slice(0, renderedCardLimit), Date.now()),
        [filteredCards, renderedCardLimit]
    );

    useEffect(() => {
        setRenderedCardLimit(MEMORY_RENDER_BATCH);
    }, [appFilter, timeFilter, perspectiveFilter]);


    useEffect(() => {
        if (!isVisible || !wantsGraph) {
            return;
        }
        void loadGraph({ mode: "full" });
    }, [isVisible, loadGraph, wantsGraph]);

    useEffect(() => {
        if (!isVisible) {
            ++inspectorSeq.current;
            setSelectedGraphNode(null);
            setGraphNodeDetail(null);
            setMemoryInspector(null);
            setPathFromId(null);
            setPathHighlightIds(null);
            setHubHighlightIds(null);
        }
    }, [isVisible]);

    const vizGraphNodes = useMemo(
        () => (subgraph?.nodes ?? []).map(({ embedding: _emb, ...rest }) => rest),
        [subgraph]
    );

    const fullVizGraphNodes = useMemo(
        () => (subgraph?.nodes ?? []).map(({ embedding: _emb, ...rest }) => rest),
        [subgraph]
    );

    const fullGraphEdges = useMemo(() => subgraph?.edges ?? [], [subgraph]);

    const louvainByNodeId = useMemo((): Record<string, number> | null => {
        const m = subgraph?.louvain;
        if (!m || typeof m !== "object") {
            return null;
        }
        return m as Record<string, number>;
    }, [subgraph]);

    const matchingCardForInspector = useMemo(() => {
        if (!memoryInspector) {
            return null;
        }
        return cards.find((c) => c.id === memoryInspector.memory_id) ?? null;
    }, [cards, memoryInspector]);

    useEffect(() => {
        if (!isVisible) {
            handledFocusId.current = null;
            return;
        }

        let cancelled = false;
        const selectedApp = appFilter === APP_FILTER_ALL ? null : appFilter;
        const startedAtMs = Date.now();
        const startedTrace = recordActivityStep(
            beginActivityTrace({
                id: `memory-vault-${startedAtMs}`,
                title: "Memory Vault loading activity",
                startedAtMs,
            }),
            {
                id: "memory-index",
                label: "Loading saved-memory index",
                actor: "Memory store",
                status: "running",
                evidence: "ipc-boundary",
                atMs: startedAtMs,
            },
        );

        setLoading(cards.length === 0);
        setError(null);
        setVaultActivity(startedTrace);

        void listMemoryCards(1500, selectedApp)
            .then((items) => {
                if (cancelled) {
                    return;
                }
                setCards(items);
                if (focusMemoryId && handledFocusId.current !== focusMemoryId && items.some((card) => card.id === focusMemoryId)) {
                    handledFocusId.current = focusMemoryId;
                    setOpenExpandedId(focusMemoryId);
                }
                const finishedAtMs = Date.now();
                setVaultActivity((current) => recordActivityStep(current ?? startedTrace, {
                    id: "memory-index",
                    label: "Loaded saved-memory index",
                    actor: "Memory store",
                    status: "completed",
                    evidence: "result-metadata",
                    atMs: finishedAtMs,
                    durationMs: finishedAtMs - startedAtMs,
                    detail: `${items.length.toLocaleString()} ${items.length === 1 ? "memory" : "memories"} returned`,
                }));
            })
            .catch((err) => {
                if (cancelled) {
                    return;
                }
                // Preserve existing cards if refresh fails so the panel remains usable.
                setError(err instanceof Error ? err.message : "Unable to load memory cards.");
                const finishedAtMs = Date.now();
                setVaultActivity((current) => recordActivityStep(current ?? startedTrace, {
                    id: "memory-index",
                    label: "Saved-memory index unavailable",
                    actor: "Memory store",
                    status: "failed",
                    evidence: "ipc-boundary",
                    atMs: finishedAtMs,
                    durationMs: finishedAtMs - startedAtMs,
                }));
            })
            .finally(() => {
                if (!cancelled) {
                    setLoading(false);
                }
            });

        return () => {
            cancelled = true;
        };
    }, [isVisible, appFilter, reloadKey, focusMemoryId]);

    useEffect(() => {
        if (!isVisible || !isVaultFeature) return;
        let cancelled = false;
        void listNeedsSignalMemoryCards(200)
            .then((items) => {
                if (!cancelled) setNeedsSignalCards(items);
            })
            .catch((err) => console.warn("Unable to load needs-signal memories", err));
        return () => {
            cancelled = true;
        };
    }, [isVisible, isVaultFeature]);

    useEffect(() => {
        if (!isVisible || !focusMemoryId) {
            return;
        }
        if (!showListSurface) {
            return;
        }
        const frame = requestAnimationFrame(() => {
            document.getElementById(`memory-card-${focusMemoryId}`)?.scrollIntoView({
                behavior: "smooth",
                block: "center",
            });
        });
        return () => cancelAnimationFrame(frame);
    }, [isVisible, focusMemoryId, cards, showListSurface]);

    const handleDeleteCard = async (memoryId: string): Promise<boolean> => {
        if (deletingId) {
            return false;
        }

        setDeletingId(memoryId);
        try {
            const deleted = await deleteMemory(memoryId);
            if (deleted) {
                setCards((previous) => previous.filter((card) => card.id !== memoryId));
                onMemoryDeleted?.(memoryId);
                return true;
            }
            setError("FNDR could not delete this memory. It is still in your vault.");
            return false;
        } catch (err) {
            setError(err instanceof Error ? err.message : "Unable to delete memory.");
            return false;
        } finally {
            setDeletingId(null);
        }
    };

    const handleReopen = async (memoryId: string) => {
        const pending = reopenTimersRef.current.get(memoryId);
        if (pending) window.clearTimeout(pending);
        setReopenNote(memoryId, null);
        setReopenPhase(memoryId, "opening");
        try {
            const outcome = await reopenMemory(memoryId);
            const opened = outcome.kind === "opened" || outcome.kind === "opened_moved";
            void recordOnboardingFunnelEvent(opened ? "reopen_succeeded" : "reopen_failed").catch(() => undefined);
            const message = reopenOutcomeMessage(outcome);
            setReopenStatusById((previous) => ({ ...previous, [memoryId]: message }));
            if (opened) {
                // A plain "Opened." says nothing the button cannot; a moved file
                // is worth a line.
                if (outcome.kind === "opened_moved") setReopenNote(memoryId, message);
                setReopenPhase(memoryId, "opened");
                reopenTimersRef.current.set(
                    memoryId,
                    window.setTimeout(() => setReopenPhase(memoryId, null), 2200),
                );
            } else {
                setReopenPhase(memoryId, null);
                setReopenNote(memoryId, message);
            }
        } catch (err) {
            void recordOnboardingFunnelEvent("reopen_failed").catch(() => undefined);
            const message = err instanceof Error ? err.message : String(err);
            setReopenStatusById((previous) => ({
                ...previous,
                [memoryId]: `Could not open: ${message}`,
            }));
            setReopenPhase(memoryId, null);
            setReopenNote(memoryId, `Could not open: ${message}`);
        }
    };

    const handleToggleVisuallySimilar = async (memoryId: string) => {
        if (similarLoadingId === memoryId) {
            return;
        }
        const isOpen = openSimilarIds.has(memoryId);
        if (isOpen) {
            setOpenSimilarIds((previous) => {
                const next = new Set(previous);
                next.delete(memoryId);
                return next;
            });
            return;
        }
        if (similarById[memoryId] === undefined) {
            const startedAtMs = Date.now();
            const startedTrace = recordActivityStep(
                beginActivityTrace({
                    id: `visual-similarity-${startedAtMs}`,
                    title: "Visual similarity activity",
                    startedAtMs,
                }),
                {
                    id: "visual-index-query",
                    label: "Comparing local visual embeddings",
                    actor: "CLIP image index",
                    status: "running",
                    evidence: "ipc-boundary",
                    atMs: startedAtMs,
                },
            );
            setSimilarActivityById((previous) => ({
                ...previous,
                [memoryId]: startedTrace,
            }));
            setSimilarLoadingId(memoryId);
            try {
                const hits = await findVisuallySimilarMemories({
                    seedMemoryId: memoryId,
                    limit: 6,
                });
                const finishedAtMs = Date.now();
                const completedTrace = recordActivityStep(startedTrace, {
                    id: "visual-index-query",
                    label: "Compared local visual embeddings",
                    actor: "CLIP image index",
                    status: "completed",
                    evidence: "result-metadata",
                    atMs: finishedAtMs,
                    durationMs: finishedAtMs - startedAtMs,
                    detail: `${hits.length} ${hits.length === 1 ? "match" : "matches"} returned`,
                });
                setSimilarActivityById((previous) => ({
                    ...previous,
                    [memoryId]: completedTrace,
                }));
                setSimilarById((previous) => ({
                    ...previous,
                    [memoryId]: hits,
                }));
                setSimilarErrorById((previous) => {
                    const next = { ...previous };
                    delete next[memoryId];
                    return next;
                });
            } catch (err) {
                const failedAtMs = Date.now();
                setSimilarActivityById((previous) => ({
                    ...previous,
                    [memoryId]: recordActivityStep(startedTrace, {
                        id: "visual-index-query",
                        label: "Visual embedding comparison unavailable",
                        actor: "CLIP image index",
                        status: "failed",
                        evidence: "ipc-boundary",
                        atMs: failedAtMs,
                        durationMs: failedAtMs - startedAtMs,
                    }),
                }));
                setSimilarErrorById((previous) => ({
                    ...previous,
                    [memoryId]:
                        err instanceof Error
                            ? err.message
                            : "Unable to load visually similar memories.",
                }));
            } finally {
                setSimilarLoadingId(null);
            }
        }
        setOpenSimilarIds((previous) => {
            const next = new Set(previous);
            next.add(memoryId);
            return next;
        });
    };

    const handleGraphNodeClick = async (node: GraphNode) => {
        const request = ++inspectorSeq.current;
        setSelectedGraphNode(node);
        setGraphDetailLoading(true);
        setMemoryInspector(null);
        try {
            await policyReady.current;
            if (request !== inspectorSeq.current) return;
            const detail = await fetchNodeDetail(node.id);
            if (request !== inspectorSeq.current) return;
            if (!detail) { setSelectedGraphNode(null); return; }
            setGraphNodeDetail(detail);
            setGraphDetailLoading(false);
            const firstMem = detail.source_memory_ids?.[0];
            if (!firstMem) return;
            setMemoryInspectorLoading(true);
            const inspector = await getMemoryDebugInspector(firstMem);
            if (request !== inspectorSeq.current) return;
            const seen = policyStamp.current;
            const stamp = inspector.policy_stamp;
            if (!stamp || !acceptGraphPolicyStamp(stamp)) return;
            if (seen && (stamp.session !== seen.session || stamp.generation < seen.generation)) return;
            if (!seen || stamp.session !== seen.session || stamp.generation > seen.generation) policyStamp.current = stamp;
            setMemoryInspector(inspector);
        } catch {
            if (request === inspectorSeq.current) setMemoryInspector(null);
        } finally {
            if (request === inspectorSeq.current) {
                setGraphDetailLoading(false);
                setMemoryInspectorLoading(false);
            }
        }
    };

    const handleCloseGraphDetail = () => {
        ++inspectorSeq.current;
        setSelectedGraphNode(null);
        setGraphNodeDetail(null);
        setMemoryInspector(null);
    };

    const handleFindPathToSelected = async () => {
        if (!pathFromId || !selectedGraphNode || pathFromId === selectedGraphNode.id) {
            return;
        }
        const request = inspectorSeq.current;
        const dto = await fetchPath(pathFromId, selectedGraphNode.id);
        if (request === inspectorSeq.current) setPathHighlightIds(dto?.nodes ?? null);
    };

    const handleGraphBackfill = async () => {
        await backfillGraphFromExistingMemories(2500);
        void loadGraph({ mode: "full" });
    };

    if (!isVisible) {
        return null;
    }

    return (
        <div
            ref={dialogRef}
            className="memory-cards-panel"
            role="dialog"
            aria-modal="true"
            aria-labelledby="memory-cards-title"
        >
            <PanelHeader
                title={isGraphFeature ? "Knowledge Graph" : "Memory Vault"}
                titleId="memory-cards-title"
                subtitle={isGraphFeature
                    ? "Hierarchical memory graph with project, session, memory, and entity links."
                    : "What FNDR saved from your work. Open a memory for its details, or jump straight back to its source."}
                closeLabel={`Close ${isGraphFeature ? "Knowledge Graph" : "Memory Vault"}`}
                closeRef={closeButtonRef}
                onClose={onClose}
            />

            <div className="memory-cards-toolbar">
                <div className="memory-cards-toolbar-top">
                    {isVaultFeature ? null : (
                        <div className="memory-cards-view-tabs" role="tablist" aria-label="Graph view">
                            <button
                                type="button"
                                role="tab"
                                aria-selected={browseMode === "graph"}
                                className={`ui-action-btn memory-cards-tab${browseMode === "graph" ? " memory-cards-tab--active" : ""}`}
                                onClick={() => setBrowseMode("graph")}
                            >
                                Global graph
                            </button>
                            <button
                                type="button"
                                role="tab"
                                aria-selected={browseMode === "project"}
                                className={`ui-action-btn memory-cards-tab${browseMode === "project" ? " memory-cards-tab--active" : ""}`}
                                onClick={() => setBrowseMode("project")}
                            >
                                By project
                            </button>
                        </div>
                    )}
                    {showListSurface && (
                        <div className="memory-cards-count">
                            {showNeedsSignal
                                ? `${needsSignalCards.length.toLocaleString()} excluded ${needsSignalCards.length === 1 ? "capture" : "captures"}`
                                : `${filteredCards.length.toLocaleString()} ${filteredCards.length === 1 ? "memory" : "memories"}`}
                            {!showNeedsSignal && filteredCards.length > renderedCardLimit && (
                                <span className="memory-cards-count-detail">
                                    Showing {renderedCardLimit.toLocaleString()} of {filteredCards.length.toLocaleString()}
                                </span>
                            )}
                        </div>
                    )}
                    {showListSurface && (
                        <div className="memory-cards-overflow">
                            <button
                                type="button"
                                className="ui-action-btn memory-cards-tab memory-cards-overflow-trigger"
                                aria-label="Vault options"
                                aria-haspopup="menu"
                                aria-expanded={showVaultMenu}
                                aria-controls="memory-vault-options"
                                onClick={() => setShowVaultMenu((current) => !current)}
                            >
                                More
                            </button>
                            {showVaultMenu && (
                                <div
                                    id="memory-vault-options"
                                    className="memory-cards-overflow-menu"
                                    role="menu"
                                    aria-label="Memory Vault options"
                                >
                                    {isVaultFeature && needsSignalCards.length > 0 && (
                                        <button
                                            type="button"
                                            role="menuitem"
                                            aria-pressed={showNeedsSignal}
                                            onClick={() => {
                                                setShowNeedsSignal((current) => !current);
                                                setShowVaultMenu(false);
                                            }}
                                        >
                                            Excluded captures ({needsSignalCards.length})
                                        </button>
                                    )}
                                    {!showNeedsSignal && (
                                        <button
                                            type="button"
                                            role="menuitem"
                                            aria-pressed={showConnections}
                                            onClick={() => {
                                                setShowConnections((current) => !current);
                                                setShowVaultMenu(false);
                                            }}
                                        >
                                            Connections
                                        </button>
                                    )}
                                </div>
                            )}
                        </div>
                    )}
                    {showGraphSurface && (
                        <div className="memory-cards-count">
                            {(subgraph?.nodes?.length ?? 0)} nodes · {(subgraph?.edges?.length ?? 0)} links
                        </div>
                    )}
                </div>

                {showListSurface && !showNeedsSignal && (
                <div className="memory-cards-filters">
                    <input
                        type="search"
                        className="memory-cards-search"
                        aria-label="Filter memories by text"
                        placeholder="Filter these memories"
                        value={vaultQuery}
                        onChange={(event) => setVaultQuery(event.target.value)}
                    />
                    <label className="memory-cards-filter">
                        <span className="sr-only">App</span>
                        <div className="memory-cards-filter-control">
                            <select
                                value={appFilter}
                                onChange={(event) => setAppFilter(event.target.value)}
                            >
                                <option value={APP_FILTER_ALL}>All apps</option>
                                {selectableApps.map((name) => (
                                    <option key={name} value={name}>
                                        {name}
                                    </option>
                                ))}
                            </select>
                            <svg className="memory-cards-filter-arrow" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5">
                                <path d="M6 9l6 6 6-6" />
                            </svg>
                        </div>
                    </label>

                    <label className="memory-cards-filter">
                        <span className="sr-only">When</span>
                        <div className="memory-cards-filter-control">
                            <select
                                value={timeFilter}
                                onChange={(event) => setTimeFilter(event.target.value as TimeFilter)}
                            >
                                {TIME_FILTER_OPTIONS.map((option) => (
                                    <option key={option.value} value={option.value}>
                                        {option.label}
                                    </option>
                                ))}
                            </select>
                            <svg className="memory-cards-filter-arrow" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5">
                                <path d="M6 9l6 6 6-6" />
                            </svg>
                        </div>
                    </label>

                    <label className="memory-cards-filter">
                        <span className="sr-only">Activity</span>
                        <div className="memory-cards-filter-control">
                            <select
                                value={perspectiveFilter}
                                onChange={(event) => setPerspectiveFilter(event.target.value as PerspectiveFilter)}
                            >
                                {PERSPECTIVE_FILTER_OPTIONS.map((option) => (
                                    <option key={option.value} value={option.value}>
                                        {option.label}
                                    </option>
                                ))}
                            </select>
                            <svg className="memory-cards-filter-arrow" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5">
                                <path d="M6 9l6 6 6-6" />
                            </svg>
                        </div>
                    </label>
                </div>
                )}

                {showGraphSurface && (
                    <div className="memory-graph-chrome" aria-label="Graph scope">
                    </div>
                )}
            </div>

            <div
                className={`memory-cards-body${
                    showGraphSurface ? " memory-cards-body--graph" : ""
                }${showListSurface ? " memory-cards-body--vault-list" : ""}`}
            >
                {showListSurface && (
                <>
                {showNeedsSignal ? (
                    <section className="memory-cards-state" aria-label="Excluded captures queue">
                        <p>
                            FNDR excluded these captures because they did not contain enough useful context. They do not appear in Search or Ask.
                        </p>
                        <div className="memory-cards-stream">
                            {needsSignalCards.map(({ card, reason }) => (
                                <article className="memory-cards-inline-error" key={card.id}>
                                    <strong>{card.app_name}</strong>
                                    <span> · {new Date(card.timestamp).toLocaleString()}</span>
                                    <p>{reason}</p>
                                </article>
                            ))}
                        </div>
                    </section>
                ) : <>
                {showEmbeddedGraphStrip && (
                <section className="memory-vault-global-graph" aria-label="Connections">
                    {subgraph?.cluster_0_name ? (
                        <div className="memory-vault-cluster-legend" title="Louvain community 0 label">
                            {subgraph.cluster_0_name}
                        </div>
                    ) : null}
                    {graphCoverage === "incomplete" && <p role="status">Some connections are unavailable because their sources cannot be verified.</p>}
                    {graphError && (
                        <div className="memory-cards-inline-error" role="alert">
                            {graphError}
                        </div>
                    )}
                    {(graphLoading || !subgraph) && (subgraph?.nodes?.length ?? 0) === 0 && !graphError && (
                        <div className="memory-vault-graph-strip-loading">
                            <ThinkingIndicator state="searching" size="md" />
                            <p>Loading connections…</p>
                        </div>
                    )}
                    {!graphLoading && subgraph && subgraph.nodes.length === 0 && (
                        <p className="memory-vault-graph-strip-empty">No connections to show yet.</p>
                    )}
                    {(subgraph?.nodes?.length ?? 0) > 0 && (
                        <KnowledgeGraph
                            height={220}
                            maxSimulationTicks={220}
                            showSidePanel={false}
                            showFilters={false}
                            showLegend={false}
                            showZoomControls={false}
                            nodes={fullVizGraphNodes}
                            edges={fullGraphEdges}
                            louvainByNodeId={louvainByNodeId}
                            onNodeClick={(n) => void handleGraphNodeClick(n)}
                            selectedNodeId={selectedGraphNode?.id ?? null}
                            pathNodeIds={pathHighlightIds}
                            highlightNodeIds={hubHighlightIds}
                        />
                    )}
                </section>
                )}
                {loading && cards.length === 0 && (
                    <PanelState kind="loading" title="Loading memories" description="Reading saved memories from this Mac." />
                )}

                {error && filteredCards.length > 0 && (
                    <div className="memory-cards-inline-error">
                        {error}
                    </div>
                )}

                {error && filteredCards.length === 0 && (
                    <PanelState kind="error" title="Memories could not load" description={error} action={{ label: "Try again", onAction: () => setReloadKey((key) => key + 1) }} />
                )}

                {!loading && !error && filteredCards.length === 0 && (
                    <PanelState kind="empty" title={filtersActive ? "No memories match these filters" : "No memories yet"} description={filtersActive ? "Try different search or filter settings." : "New memories will appear after FNDR captures useful screen context."} action={filtersActive ? { label: "Clear filters", onAction: clearFilters } : { label: "Show connections", onAction: () => setShowConnections(true) }} />
                )}

                {filteredCards.length > 0 && (
                    <div className="memory-cards-stream">
                        <VaultDayList
                            days={vaultDays}
                            focusMemoryId={focusMemoryId}
                            onOpen={(c) => setOpenExpandedId(c.id)}
                            onReopen={(c) => void handleReopen(c.id)}
                            reopenPhaseById={reopenPhaseById}
                            reopenNoteById={reopenNoteById}
                        />
                        {filteredCards.length > renderedCardLimit && (
                            <button
                                type="button"
                                className="ui-action-btn memory-cards-load-more"
                                onClick={() =>
                                    setRenderedCardLimit((current) =>
                                        Math.min(current + MEMORY_RENDER_BATCH, filteredCards.length),
                                    )
                                }
                                aria-label={`Show ${Math.min(
                                    MEMORY_RENDER_BATCH,
                                    filteredCards.length - renderedCardLimit,
                                )} more memories`}
                            >
                                Show {Math.min(
                                    MEMORY_RENDER_BATCH,
                                    filteredCards.length - renderedCardLimit,
                                )} more
                            </button>
                        )}
                    </div>
                )}
                </>}
                </>
                )}

                {showGraphSurface && (
                    <div className="memory-graph-layout">
                        {graphCoverage === "incomplete" && <p role="status">Some connections are unavailable because their sources cannot be verified.</p>}
                        {graphError && (
                            <div className="memory-cards-inline-error" role="alert">
                                {graphError}
                            </div>
                        )}
                        {graphLoading && (subgraph?.nodes?.length ?? 0) === 0 && !graphError && (
                            <div className="memory-cards-state">
                                <ThinkingIndicator state="searching" size="md" />
                                <p>Loading knowledge graph...</p>
                            </div>
                        )}
                        {!graphLoading && !graphError && (subgraph?.nodes?.length ?? 0) === 0 && (
                            <div className="memory-cards-state" role="status">
                                <p>No graph nodes yet for this scope.</p>
                                <p className="memory-graph-empty-hint">
                                    Try clearing the project field for the full graph, or capture more context so entities can be extracted.
                                </p>
                                <button type="button" className="ui-action-btn" onClick={() => void handleGraphBackfill()}>
                                    Build graph from existing memories
                                </button>
                            </div>
                        )}
                        {(subgraph?.nodes?.length ?? 0) > 0 && (
                            <div className="memory-graph-stage" style={{ position: "relative" }}>
                                {/* 2D / 3D mode switch: explicit segmented control */}
                                <div className="mg-mode-segmented" role="tablist" aria-label="Graph view mode">
                                    <button
                                        type="button"
                                        role="tab"
                                        aria-selected={!use3DGraph}
                                        onClick={() => setUse3DGraph(false)}
                                    >
                                        2D
                                    </button>
                                    <button
                                        type="button"
                                        role="tab"
                                        aria-selected={use3DGraph}
                                        onClick={() => setUse3DGraph(true)}
                                    >
                                        3D
                                    </button>
                                </div>

                                {!use3DGraph ? (
                                    <KnowledgeGraph
                                        height="100%"
                                        maxSimulationTicks={GRAPH_SIM_MAX_TICKS}
                                        nodes={vizGraphNodes}
                                        edges={subgraph?.edges ?? []}
                                        louvainByNodeId={louvainByNodeId}
                                        onNodeClick={(n) => void handleGraphNodeClick(n)}
                                        selectedNodeId={selectedGraphNode?.id ?? null}
                                        pathNodeIds={pathHighlightIds}
                                        highlightNodeIds={hubHighlightIds}
                                        showLegend={false}
                                        showSidePanel={false}
                                    />
                                ) : (
                                    <GraphErrorBoundary
                                        onReset={() => setUse3DGraph(false)}
                                        fallbackMessage="3D graph failed to render. Switch back to 2D and check the console."
                                    >
                                        <KnowledgeGraph3D
                                            subgraph={subgraph}
                                            louvain={louvainByNodeId}
                                        />
                                    </GraphErrorBoundary>
                                )}
                                {selectedGraphNode && (
                                    <aside className="memory-graph-detail" aria-label="Graph node detail">
                                        <div className="memory-graph-detail-header">
                                            <h3>{graphNodeDetail?.label ?? selectedGraphNode.label}</h3>
                                            <button
                                                type="button"
                                                className="ui-action-btn memory-graph-detail-close"
                                                onClick={handleCloseGraphDetail}
                                                aria-label="Close node detail"
                                            >
                                                Close
                                            </button>
                                        </div>
                                        {graphDetailLoading && <p className="memory-graph-detail-muted">Loading node…</p>}
                                        {!graphDetailLoading && graphNodeDetail && (
                                            <dl className="memory-graph-detail-dl">
                                                <div><dt>Type</dt><dd>{graphNodeDetail.node_type}</dd></div>
                                                <div><dt>Confidence</dt><dd>{graphNodeDetail.confidence.toFixed(2)}</dd></div>
                                                {graphNodeDetail.stale !== undefined && (
                                                    <div><dt>Stale</dt><dd>{graphNodeDetail.stale ? "yes" : "no"}</dd></div>
                                                )}
                                                <div>
                                                    <dt>Source memories</dt>
                                                    <dd>
                                                        {(graphNodeDetail.source_memory_ids ?? []).join(", ")
                                                            || "None"}
                                                    </dd>
                                                </div>
                                            </dl>
                                        )}
                                        <div className="memory-graph-detail-actions">
                                            <button
                                                type="button"
                                                className="ui-action-btn"
                                                onClick={() => setPathFromId(graphNodeDetail?.id ?? selectedGraphNode.id)}
                                            >
                                                Set path start
                                            </button>
                                            {pathFromId
                                                && pathFromId !== (graphNodeDetail?.id ?? selectedGraphNode.id) && (
                                                <button
                                                    type="button"
                                                    className="ui-action-btn"
                                                    onClick={() => void handleFindPathToSelected()}
                                                >
                                                    Find path here
                                                </button>
                                            )}
                                            {graphNodeDetail?.source_memory_ids?.[0] && onOpenMemoryById && (
                                                <button
                                                    type="button"
                                                    className="ui-action-btn"
                                                    onClick={() => onOpenMemoryById(graphNodeDetail.source_memory_ids[0])}
                                                >
                                                    Open linked memory
                                                </button>
                                            )}
                                        </div>
                                        <div className="memory-graph-memory-block">
                                            <h4>Primary memory</h4>
                                            {memoryInspector && (
                                                <p className="memory-graph-detail-muted" aria-label="Review backlog counts">
                                                    Review backlog: {memoryInspector.review_backlog.pending} pending, {memoryInspector.review_backlog.pending_visual_semantics} pending visual semantics, {memoryInspector.review_backlog.review_failed} review failed.
                                                </p>
                                            )}
                                            {memoryInspectorLoading && (
                                                <p className="memory-graph-detail-muted">Loading memory…</p>
                                            )}
                                            {!memoryInspectorLoading && matchingCardForInspector && (
                                                <InsightLayers card={matchingCardForInspector} evalUi={false} />
                                            )}
                                            {!memoryInspectorLoading && memoryInspector && !matchingCardForInspector && (
                                                <p className="memory-graph-memory-context">
                                                    {memoryInspector.memory_context}
                                                </p>
                                            )}
                                            {!memoryInspectorLoading && memoryInspector && (
                                                <PreviousDescriptions rawEvidence={memoryInspector.raw_ocr_evidence} />
                                            )}
                                            {!memoryInspectorLoading && !memoryInspector && (
                                                <p className="memory-graph-detail-muted">
                                                    No linked memory payload for this node.
                                                </p>
                                            )}
                                        </div>
                                    </aside>
                                )}
                            </div>
                        )}
                    </div>
                )}
            </div>

            {(() => {
                if (!openExpandedId) return null;
                const expandedCard = cards.find((c) => c.id === openExpandedId);
                if (!expandedCard) return null;
                const similarOpen = openSimilarIds.has(expandedCard.id);
                const similarSlot = similarOpen ? (
                    <div className="memory-similar-drawer">
                        <div className="memory-similar-heading">Visually similar screens</div>
                        {similarActivityById[expandedCard.id] && (
                            <ActivityTrace
                                trace={similarActivityById[expandedCard.id]}
                                announce={false}
                            />
                        )}
                        {similarLoadingId === expandedCard.id && (
                            <p className="memory-similar-empty" role="status">
                                Comparing local visual features…
                            </p>
                        )}
                        {similarErrorById[expandedCard.id] && (
                            <p className="memory-similar-empty" role="alert">
                                {similarErrorById[expandedCard.id]}
                            </p>
                        )}
                        {similarLoadingId !== expandedCard.id
                            && !similarErrorById[expandedCard.id]
                            && (similarById[expandedCard.id]?.length ?? 0) === 0 && (
                                <p className="memory-similar-empty">
                                    No visually similar screens yet. Older captures may pre-date
                                    the CLIP image embedding wiring.
                                </p>
                            )}
                        {similarLoadingId !== expandedCard.id
                            && !similarErrorById[expandedCard.id]
                            && (similarById[expandedCard.id]?.length ?? 0) > 0 && (
                                <ul className="memory-similar-list">
                                    {similarById[expandedCard.id]!.map((hit) => {
                                        const matchingMemory = cards.find((card) => card.id === hit.id);
                                        const title = matchingMemory?.title
                                            || hit.window_title
                                            || hit.snippet
                                            || hit.text.slice(0, 120);
                                        return (
                                            <li key={hit.id} className="memory-similar-item">
                                                <button
                                                    type="button"
                                                    disabled={!matchingMemory}
                                                    aria-label={
                                                        matchingMemory
                                                            ? `Open visually similar memory: ${title}`
                                                            : `Visually similar capture unavailable: ${title}`
                                                    }
                                                    onClick={() => {
                                                        if (matchingMemory) {
                                                            setOpenExpandedId(matchingMemory.id);
                                                        }
                                                    }}
                                                >
                                                    <div className="memory-similar-meta">
                                                        <span className="memory-similar-app">{hit.app_name}</span>
                                                        <span className="memory-similar-time">
                                                            {new Date(hit.timestamp).toLocaleString()}
                                                        </span>
                                                        <span className="memory-similar-score">
                                                            {(hit.score * 100).toFixed(0)}% visual match
                                                        </span>
                                                    </div>
                                                    <div className="memory-similar-title">{title}</div>
                                                </button>
                                            </li>
                                        );
                                    })}
                                </ul>
                            )}
                    </div>
                ) : null;
                return (
                    <ExpandedMemoryCard
                        card={expandedCard}
                        insightsSlot={
                            <>
                                <InsightLayers card={expandedCard} evalUi={false} />
                                {expandedCard.source_type !== "agent" && <div className="fndr-emc-extra-actions">
                                    <button
                                        type="button"
                                        className="ui-action-btn"
                                        disabled={similarLoadingId === expandedCard.id}
                                        aria-label={
                                            similarLoadingId === expandedCard.id
                                                ? "Finding similar screens"
                                                : similarOpen
                                                ? "Hide similar screens"
                                                : "Find similar screens"
                                        }
                                        onClick={() => void handleToggleVisuallySimilar(expandedCard.id)}
                                    >
                                        {similarLoadingId === expandedCard.id
                                            ? "Finding similar…"
                                            : similarOpen
                                            ? "Hide similar"
                                            : "Find similar screens"}
                                    </button>
                                </div>}
                            </>
                        }
                        similarSlot={expandedCard.source_type === "agent" ? undefined : similarSlot}
                        onClose={() => setOpenExpandedId(null)}
                        onDelete={async (id) => {
                            const deleted = await handleDeleteCard(id);
                            if (deleted) setOpenExpandedId(null);
                            return deleted;
                        }}
                        onOpenRelated={(id) => setOpenExpandedId(id)}
                        onReopen={(c) => void handleReopen(c.id)}
                        reopenStatus={reopenStatusById[expandedCard.id] ?? null}
                    />
                );
            })()}
            {showListSurface && vaultActivity && (
                <div className="memory-cards-activity-trace">
                    <ActivityTrace trace={vaultActivity} />
                </div>
            )}
        </div>
    );
}
