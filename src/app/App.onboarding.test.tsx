import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";

const getOnboardingState = vi.hoisted(() => vi.fn());
const useSearchMock = vi.hoisted(() => vi.fn());
const searchMemoryCards = vi.hoisted(() => vi.fn());
const resumeWork = vi.hoisted(() => vi.fn());
const recordOnboardingFunnelEvent = vi.hoisted(() => vi.fn().mockResolvedValue(undefined));

vi.mock("./AppPanels", () => ({
    AppPanels: ({
        activePanel,
        onClosePanel,
        memoryVaultFocusId,
    }: {
        activePanel: string | null;
        onClosePanel: () => void;
        memoryVaultFocusId: string | null;
    }) => activePanel
        ? <><button type="button" onClick={onClosePanel}>Close mock panel</button><span data-testid="vault-focus">{memoryVaultFocusId}</span></>
        : null,
}));
vi.mock("@/shared/voice/VoiceOutputSection", () => ({ VoiceOutputSection: () => null }));
vi.mock("./BiometricLockScreen", () => ({
    BiometricLockScreen: ({ onUnlock }: { onUnlock: () => void }) => <button data-testid="biometric-lock" onClick={onUnlock}>Unlock mock</button>,
}));
vi.mock("./HomeHero", () => ({
    HomeHero: ({ onHeroSearch }: { onHeroSearch: (query: string) => void }) => (
        <div data-testid="home">
            <button type="button" onClick={() => onHeroSearch("accessibility")}>Run search</button>
        </div>
    ),
}));
vi.mock("@/domains/search/SearchBar", () => ({ SearchBar: ({ value, onChange, onSubmit }: { value: string; onChange: (value: string) => void; onSubmit: (value: string) => void }) => <div><input aria-label="Search query" value={value} onChange={(event) => onChange(event.target.value)} /><button type="button" onClick={() => onSubmit(value)}>Submit search</button></div> }));
vi.mock("@/domains/search/FilesResults", () => ({ FilesResults: ({ query }: { query: string }) => <div data-testid="files-results">{query}</div> }));
vi.mock("@/domains/timeline/Timeline", () => ({ Timeline: ({ results }: { results: Array<{ id: string }> }) => <div data-testid="memory-timeline">{results.map((result) => <span key={result.id}>{result.id}</span>)}</div> }));
vi.mock("@/domains/workspace/ModelDownloadBanner", () => ({ ModelDownloadBanner: () => null }));
vi.mock("@/domains/workspace/Onboarding", () => ({
    Onboarding: () => <div data-testid="onboarding" />,
}));
vi.mock("@/domains/workspace/SearchHistoryPanel", () => ({
    appendToSearchHistory: vi.fn(),
}));

vi.mock("@/shared/hooks/useSearch", () => ({
    useSearch: useSearchMock,
}));
vi.mock("@/shared/hooks/usePolling", () => ({ usePolling: vi.fn() }));
vi.mock("@/shared/hooks/useTauriEvent", () => ({ useTauriEvent: vi.fn() }));

vi.mock("@/shared/ipc/onboarding", () => ({
    getOnboardingState,
    recordOnboardingFunnelEvent,
    getAppleModelStatus: vi.fn().mockResolvedValue({ availability: "unsupported_os", enabled: false }),
    listAvailableModels: vi.fn().mockResolvedValue([]),
    getModelDownloadStatus: vi.fn().mockResolvedValue({ state: "idle", model_id: null, filename: null, download_url: null, destination_path: null, temp_path: null, bytes_downloaded: 0, total_bytes: 0, percent: 0, done: false, error: null, logs: [], updated_at_ms: 0 }),
    onDownloadStatus: vi.fn().mockResolvedValue(() => {}),
    saveOnboardingState: vi.fn().mockResolvedValue(undefined),
}));
vi.mock("@/shared/ipc/tauri", () => ({
    searchMemoryCards,
    listenPrivacyPolicyChanges: vi.fn().mockResolvedValue(() => {}),
    nextMeetingBrief: vi.fn().mockResolvedValue({ state: "no_meeting", title: null, startsAt: null, strongMatch: false, thread: null, memories: [] }),
    getActionSettings: vi.fn().mockResolvedValue({ actions_kill_switch: false, confirm_unnamed_apps: false }),
    setActionSettings: vi.fn().mockResolvedValue({ actions_kill_switch: false, confirm_unnamed_apps: false }),
    listActionApprovals: vi.fn().mockResolvedValue([]),
    resolveActionApproval: vi.fn().mockResolvedValue(undefined),
    CAPTURE_STATUS_EVENT: "capture-status",
    OMNIBAR_OPEN_MEMORY_EVENT: "omnibar-open-memory",
    PRIVACY_ALERTS_EVENT: "privacy-alerts",
    fndrQualityStatus: vi.fn().mockResolvedValue({
        stored_count: 0,
        dropped_count: 0,
        flagged_count: 0,
    }),
    getAppNames: vi.fn().mockResolvedValue([]),
    getBlocklist: vi.fn().mockResolvedValue([]),
    getAgentNotesEnabled: vi.fn().mockResolvedValue(false),
    getVerbatimMemoryEnabled: vi.fn().mockResolvedValue(false),
    setVerbatimMemoryEnabled: vi.fn().mockResolvedValue(undefined),
    getMeetingStatus: vi.fn().mockResolvedValue(null),
    getPrivacyAlerts: vi.fn().mockResolvedValue([]),
    onMeetingStatus: vi.fn().mockResolvedValue(() => {}),
    onFndrNotification: vi.fn().mockResolvedValue(() => {}),
    onProactiveSuggestion: vi.fn().mockResolvedValue(() => {}),
    pauseCapture: vi.fn().mockResolvedValue(undefined),
    resumeCapture: vi.fn().mockResolvedValue(undefined),
    setBlocklist: vi.fn().mockResolvedValue(undefined),
    setAgentNotesEnabled: vi.fn().mockResolvedValue(undefined),
    getStatus: vi.fn().mockResolvedValue({
        is_capturing: false,
        is_paused: false,
        ai_model_available: true,
        pipeline: {
            stored_total: 0,
            skipped_total: 0,
        },
    }),
    getFunGreeting: vi.fn().mockResolvedValue("Welcome back to FNDR."),
    resumeWork,
    getTodos: vi.fn().mockResolvedValue([]),
    notchDoSkills: vi.fn().mockResolvedValue([]),
    getNotchDoAutonomy: vi.fn().mockResolvedValue("smooth"),
    setNotchDoAutonomy: vi.fn().mockResolvedValue("smooth"),
    notchDoRuns: vi.fn().mockResolvedValue([]),
    listNamedSets: vi.fn().mockResolvedValue([]),
    routineOffers: vi.fn().mockResolvedValue([]),
    whatChangedSince: vi.fn().mockRejectedValue(new Error("not modeled")),
}));

import App from "./App";

beforeEach(() => {
    localStorage.clear();
    getOnboardingState.mockReset();
    useSearchMock.mockReset();
    searchMemoryCards.mockReset();
    resumeWork.mockReset();
    resumeWork.mockResolvedValue([]);
    useSearchMock.mockReturnValue({
        results: [],
        isLoading: false,
        error: null,
        activityTrace: null,
    });
});

afterEach(() => {
    cleanup();
});

describe("App onboarding gate", () => {
    const completedOnboarding = {
        step: "complete",
        biometric_enabled: false,
        screen_permission: true,
        accessibility_permission: false,
        model_downloaded: false,
        model_id: null,
        display_name: "Ada",
    };

    it("opens the workspace after completed onboarding when the optional model was skipped", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);

        render(<App />);

        expect(await screen.findByTestId("home")).toBeInTheDocument();
        expect(screen.queryByTestId("onboarding")).not.toBeInTheDocument();
    });

    it("records only that a deliberate search was submitted", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);
        render(<App />);
        fireEvent.click(await screen.findByRole("button", { name: "Run search" }));
        expect(recordOnboardingFunnelEvent).toHaveBeenCalledWith("search_submitted");
    });

    it("shows recent work on Home after onboarding", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);
        resumeWork.mockResolvedValue([{
            title: "Parser",
            last_state: "Fixed weekday aliases",
            age_minutes: 12,
            next_steps: [],
            suggested_next_steps: [],
            evidence: ["parser-memory"],
            pack: { items: [], dropped_for_budget: 0, estimated_tokens: 0 },
        }]);

        render(<App />);

        expect(await screen.findByRole("heading", { name: "Pick up where you left off" })).toBeInTheDocument();
        expect(await screen.findByText("Fixed weekday aliases")).toBeInTheDocument();
        fireEvent.click(screen.getByRole("button", { name: "View latest source for Parser" }));
        expect(screen.getByTestId("vault-focus")).toHaveTextContent("parser-memory");
        expect(screen.queryByRole("heading", { name: "Pick up where you left off" })).not.toBeInTheDocument();
        fireEvent.click(screen.getByRole("button", { name: "Close mock panel" }));
        await waitFor(() => expect(resumeWork).toHaveBeenCalledTimes(2));
    });

    it("does not load recent work before onboarding or biometric unlock", async () => {
        getOnboardingState.mockResolvedValueOnce({ ...completedOnboarding, step: "welcome" });
        const setup = render(<App />);
        await screen.findByTestId("onboarding");
        expect(resumeWork).not.toHaveBeenCalled();
        setup.unmount();

        getOnboardingState.mockResolvedValueOnce({ ...completedOnboarding, biometric_enabled: true });
        render(<App />);
        await screen.findByTestId("biometric-lock");
        expect(resumeWork).not.toHaveBeenCalled();
        fireEvent.click(screen.getByRole("button", { name: "Unlock mock" }));
        await waitFor(() => expect(resumeWork).toHaveBeenCalledOnce());
    });

    it("makes Home inert behind a full-screen panel and restores shell focus after close", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);
        render(<App />);

        const sidebarButton = await screen.findByRole("button", { name: "Open sidebar" });
        fireEvent.click(sidebarButton);
        fireEvent.click(screen.getByRole("button", { name: "Memory Vault" }));

        const background = document.querySelector(".app-background-layer");
        await waitFor(() => expect(background).toHaveAttribute("inert"));

        fireEvent.click(screen.getByRole("button", { name: "Close mock panel" }));
        await waitFor(() => expect(background).not.toHaveAttribute("inert"));
        await waitFor(() => expect(sidebarButton).toHaveFocus());
    });

    it("groups the five destinations and Labs in the sidebar", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);
        render(<App />);

        fireEvent.click(await screen.findByRole("button", { name: "Open sidebar" }));

        expect(screen.getByText("Navigate")).toBeInTheDocument();
        expect(screen.getByText("Labs (experimental)")).toBeInTheDocument();
        expect(screen.getByRole("button", { name: "Home" })).toBeInTheDocument();
        expect(screen.getByRole("button", { name: "Search & Ask FNDR" })).toBeInTheDocument();
        expect(screen.getByRole("button", { name: "Memory Vault" })).toBeInTheDocument();
        expect(screen.getByRole("button", { name: "FNDR Review" })).toBeInTheDocument();
        expect(screen.getByRole("button", { name: "Trust & Settings" })).toBeInTheDocument();
        expect(screen.getByRole("button", { name: "Screen Guide" })).toBeInTheDocument();
        expect(screen.getByRole("button", { name: "Hermes Agent" })).toBeInTheDocument();
        expect(screen.getByRole("button", { name: "Stats" })).toBeInTheDocument();
        expect(screen.getByRole("button", { name: "To-dos" })).toBeInTheDocument();
        expect(screen.queryByRole("button", { name: "FNDR Wrapped" })).not.toBeInTheDocument();
        expect(screen.getByRole("button", { name: "Privacy Activity" })).toBeInTheDocument();
        expect(screen.queryByRole("button", { name: "Engine diagnostics" })).toBeNull();

        fireEvent.click(screen.getByRole("button", { name: "Trust & Settings" }));
        expect(await screen.findByRole("dialog", { name: /^settings$/i })).toBeInTheDocument();
    });

    it("reveals Engine diagnostics only after Developer Mode is enabled", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);
        render(<App />);

        fireEvent.click(await screen.findByRole("button", { name: "Open sidebar" }));
        fireEvent.click(screen.getByRole("button", { name: "Trust & Settings" }));
        fireEvent.click(await screen.findByRole("button", { name: "Enable Developer Mode" }));
        fireEvent.click(screen.getByRole("button", { name: /close settings/i }));

        fireEvent.click(screen.getByRole("button", { name: "Open sidebar" }));
        expect(screen.getByRole("button", { name: "Engine diagnostics" })).toBeInTheDocument();
    });

    it("marks only the submitted-search layout for narrow-screen chrome clearance", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);
        render(<App />);

        await screen.findByTestId("home");
        const main = document.querySelector(".app-main");
        expect(main).not.toHaveClass("has-active-search");

        fireEvent.click(screen.getByRole("button", { name: "Run search" }));

        await waitFor(() => expect(main).toHaveClass("has-active-search"));
    });

    it("keeps diagnostic traces out of ordinary search results", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);
        useSearchMock.mockReturnValue({
            results: [],
            isLoading: true,
            error: null,
            activityTrace: {
                id: "search-7",
                title: "Memory search activity",
                status: "running",
                startedAtMs: 1,
                finishedAtMs: null,
                steps: [{
                    id: "retrieval",
                    label: "Requesting memory search",
                    actor: "FNDR search service",
                    status: "running",
                    evidence: "ipc-boundary",
                    atMs: 1,
                }],
            },
        });

        render(<App />);
        fireEvent.click(await screen.findByRole("button", { name: "Run search" }));

        expect(screen.queryByLabelText("Memory search activity")).toBeNull();
        expect(screen.getByTestId("memory-timeline")).toBeInTheDocument();
    });

    it("keeps memory search errors visible without an empty-results message", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);
        useSearchMock.mockReturnValue({ results: [], isLoading: false, error: "Search unavailable. Try again.", activityTrace: null });
        render(<App />);
        fireEvent.click(await screen.findByRole("button", { name: "Run search" }));
        expect(screen.getByRole("alert")).toHaveTextContent("Search unavailable. Try again.");
        expect(screen.queryByTestId("memory-timeline")).toBeNull();
    });

    it("limits file and code scopes to Files, ignoring stale memory responses", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);
        const actual = await vi.importActual<typeof import("@/shared/hooks/useSearch")>("@/shared/hooks/useSearch");
        useSearchMock.mockImplementation(actual.useSearch);
        let finish: (value: unknown[]) => void = () => {};
        searchMemoryCards.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }))
            .mockResolvedValue([{ id: "fresh-memory", matched_routes: [] }]);
        render(<App />);
        fireEvent.click(await screen.findByRole("button", { name: "Run search" }));
        await waitFor(() => expect(searchMemoryCards).toHaveBeenCalledTimes(1));
        const submit = (value: string) => {
            fireEvent.change(screen.getByLabelText("Search query"), { target: { value } });
            fireEvent.click(screen.getByRole("button", { name: "Submit search" }));
        };
        submit("file: copper orchid");
        expect(screen.getByTestId("files-results")).toHaveTextContent("file: copper orchid");
        expect(screen.queryByTestId("memory-timeline")).toBeNull();
        expect(screen.queryByLabelText("Memory search activity")).toBeNull();
        await act(async () => finish([{ id: "stale-memory", matched_routes: [] }]));
        expect(screen.queryByText("stale-memory")).toBeNull();
        submit("code: refresh");
        expect(screen.getByTestId("files-results")).toHaveTextContent("code: refresh");
        expect(screen.queryByTestId("memory-timeline")).toBeNull();
        expect(searchMemoryCards).toHaveBeenCalledTimes(1);
        submit("ordinary topic");
        await waitFor(() => expect(searchMemoryCards).toHaveBeenCalledTimes(2));
        expect(await screen.findByText("fresh-memory")).toBeInTheDocument();
    });

    it("makes the workspace inert behind Settings and restores its trigger after Escape", async () => {
        getOnboardingState.mockResolvedValue(completedOnboarding);
        const nativeFocus = HTMLElement.prototype.focus;
        const focusSpy = vi.spyOn(HTMLElement.prototype, "focus").mockImplementation(function (
            this: HTMLElement,
            options?: FocusOptions,
        ) {
            if (this.closest("[inert]")) return;
            nativeFocus.call(this, options);
        });
        render(<App />);

        const settingsButton = await screen.findByRole("button", { name: /open settings/i });
        const background = document.querySelector(".app-background-layer");
        expect(background).not.toHaveAttribute("inert");

        fireEvent.click(settingsButton);

        expect(await screen.findByRole("dialog", { name: /^settings$/i })).toBeInTheDocument();
        await waitFor(() => expect(background).toHaveAttribute("inert"));
        await waitFor(() => expect(screen.getByRole("button", { name: /close settings/i })).toHaveFocus());

        fireEvent.keyDown(document, { key: "Escape" });

        await waitFor(() => expect(screen.queryByRole("dialog", { name: /^settings$/i })).toBeNull());
        await waitFor(() => expect(background).not.toHaveAttribute("inert"));
        await waitFor(() => expect(settingsButton).toHaveFocus());
        focusSpy.mockRestore();
    });
});
