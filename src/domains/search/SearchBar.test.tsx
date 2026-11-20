import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import type { MemoryCard } from "@/shared/ipc/tauri";
import { SEARCH_SUMMARY } from "@/shared/utils/config";
import { SearchBar } from "./SearchBar";

const ipcMocks = vi.hoisted(() => ({
    searchMemoryCards: vi.fn(),
    summarizeSearch: vi.fn(),
}));

const voiceMocks = vi.hoisted(() => ({
    start: vi.fn(),
    stop: vi.fn(),
    cancel: vi.fn(),
    onPartial: undefined as ((text: string) => void) | undefined,
    onFinal: undefined as ((text: string) => void) | undefined,
}));

vi.mock("@/shared/ipc/tauri", () => ipcMocks);
vi.mock("@/shared/voice/useVoice", () => ({
    useVoice: (options: { onPartial?: (text: string) => void; onFinal?: (text: string) => void }) => {
        voiceMocks.onPartial = options.onPartial;
        voiceMocks.onFinal = options.onFinal;
        return {
            state: { kind: "idle" },
            level: 0,
            isActive: false,
            start: voiceMocks.start,
            stop: voiceMocks.stop,
            cancel: voiceMocks.cancel,
        };
    },
}));

afterEach(() => {
    cleanup();
    vi.useRealTimers();
    vi.clearAllMocks();
    voiceMocks.onPartial = undefined;
    voiceMocks.onFinal = undefined;
});

const defaultProps = {
    value: "",
    submittedValue: "",
    onChange: vi.fn(),
    onSubmit: vi.fn(),
    timeFilter: null,
    onTimeFilterChange: () => {},
    appFilter: null,
    onAppFilterChange: () => {},
    onSetMemoryCardsPanelOpen: () => {},
    appNames: ["Safari"],
    resultCount: 0,
    searchResults: [],
};

function summaryCard(id: string, text: string, coverage = 1): MemoryCard {
    return {
        id,
        title: `Private title ${id}`,
        summary: text,
        action: "Reviewed",
        context: [],
        timestamp: 1,
        app_name: "Private app",
        window_title: "Private window",
        score: 0.9,
        source_count: 1,
        raw_snippets: [text],
        anchor_coverage_score: coverage,
    };
}

describe("SearchBar", () => {
    it("renders input and forwards changes", () => {
        const onChange = vi.fn();
        render(<SearchBar {...defaultProps} onChange={onChange} />);
        const input = screen.getByRole("textbox", { name: /search memories/i });
        fireEvent.change(input, { target: { value: "oauth" } });
        expect(onChange).toHaveBeenCalledWith("oauth");
    });

    it("submits only when Enter is pressed", () => {
        const onSubmit = vi.fn();
        render(<SearchBar {...defaultProps} value="oauth flow" onSubmit={onSubmit} />);
        const input = screen.getByRole("textbox", { name: /search memories/i });
        fireEvent.keyDown(input, { key: "Enter", code: "Enter" });
        expect(onSubmit).toHaveBeenCalledTimes(1);
    });

    it("renders the voice button", () => {
        render(<SearchBar {...defaultProps} />);
        expect(screen.getByRole("button", { name: "Start voice input" })).toBeInTheDocument();
    });

    it("uses the shared voice session and leaves partial and final transcripts as unsubmitted search text", () => {
        const onChange = vi.fn();
        const onSubmit = vi.fn();
        render(<SearchBar {...defaultProps} onChange={onChange} onSubmit={onSubmit} />);

        fireEvent.click(screen.getByRole("button", { name: "Start voice input" }));
        expect(voiceMocks.start).toHaveBeenCalledOnce();

        act(() => voiceMocks.onPartial?.("project notes"));
        act(() => voiceMocks.onFinal?.("project notes from yesterday"));

        expect(onChange).toHaveBeenNthCalledWith(1, "project notes");
        expect(onChange).toHaveBeenLastCalledWith("project notes from yesterday");
        expect(onSubmit).not.toHaveBeenCalled();
    });

    it("shows the disabled hint and disables the input", () => {
        render(
            <SearchBar
                {...defaultProps}
                disabled={true}
                disabledHint="Waiting for backend"
            />
        );

        expect(screen.getByText(/waiting for backend/i)).toBeInTheDocument();
        expect(screen.getByRole("textbox")).toBeDisabled();
    });

    it("leaves Cmd+K to the command palette and only clears a focused search", () => {
        const onChange = vi.fn();
        const onSubmit = vi.fn();
        render(<SearchBar {...defaultProps} value="oauth" onChange={onChange} onSubmit={onSubmit} />);
        const input = screen.getByRole("textbox", { name: /search memories/i });

        fireEvent.keyDown(window, { key: "k", metaKey: true });
        expect(input).not.toHaveFocus();
        expect(onChange).not.toHaveBeenCalled();

        fireEvent.keyDown(window, { key: "Escape" });
        expect(onChange).not.toHaveBeenCalled();

        input.focus();
        fireEvent.keyDown(window, { key: "Escape" });
        expect(onChange).toHaveBeenCalledWith("");
        expect(onSubmit).toHaveBeenCalledWith("");
    });

    it("labels both filters and announces a grammatically correct result count", () => {
        render(
            <SearchBar
                {...defaultProps}
                submittedValue="oauth"
                resultCount={1}
                timeFilter="24h"
                appFilter="Safari"
            />
        );

        expect(screen.getByRole("combobox", { name: "Time range" })).toHaveValue("24h");
        expect(screen.getByRole("combobox", { name: "App" })).toHaveValue("Safari");
        expect(screen.getByRole("status", { name: "Search result count" })).toHaveTextContent(
            "1 result"
        );
    });

    it("announces that edited text has not been searched yet", () => {
        render(
            <SearchBar
                {...defaultProps}
                value="oauth refresh"
                submittedValue="oauth"
            />
        );

        expect(screen.getByText("Press Enter to search")).toHaveAttribute("role", "status");
    });

    it("traces the observed summary workflow without exposing search evidence", async () => {
        vi.useFakeTimers();
        let resolveSummary: ((value: string) => void) | undefined;
        ipcMocks.summarizeSearch.mockReturnValue(new Promise<string>((resolve) => {
            resolveSummary = resolve;
        }));
        const privateQuery = "oauth migration";
        const privateSnippet = "oauth migration private evidence";

        render(
            <SearchBar
                {...defaultProps}
                submittedValue={privateQuery}
                resultCount={2}
                searchResults={[
                    summaryCard("one", privateSnippet),
                    summaryCard("two", `${privateSnippet} two`),
                ]}
            />,
        );

        const trace = screen.getByRole("region", { name: "Search summary activity" });
        expect(within(trace).getByText("Waiting for search results to settle")).toBeInTheDocument();
        expect(screen.queryByText("Synthesizing memories...")).not.toBeInTheDocument();

        await act(async () => {
            await vi.advanceTimersByTimeAsync(SEARCH_SUMMARY.delayMs);
        });

        expect(within(trace).getByText("Requesting grounded summary")).toBeInTheDocument();
        fireEvent.click(within(trace).getByRole("button", { name: "Show Search summary activity details" }));
        expect(within(trace).getByText("Search-result settle delay completed")).toBeInTheDocument();
        expect(within(trace).getByText("Evaluated evidence coverage")).toBeInTheDocument();
        expect(within(trace).getByText(/2 of 2 memories met coverage/i)).toBeInTheDocument();
        expect(trace).not.toHaveTextContent(privateQuery);
        expect(trace).not.toHaveTextContent(privateSnippet);
        expect(trace).not.toHaveTextContent("Private title");

        await act(async () => {
            resolveSummary?.("OAuth migration is grounded in OAuth migration evidence.");
            await Promise.resolve();
        });

        expect(within(trace).getAllByText("Summary ready")).toHaveLength(2);
        expect(screen.getByText("OAuth migration is grounded in OAuth migration evidence.")).toBeInTheDocument();
    });

    it("keeps an observed skipped result when evidence coverage is insufficient", async () => {
        vi.useFakeTimers();
        render(
            <SearchBar
                {...defaultProps}
                submittedValue="oauth migration"
                resultCount={2}
                searchResults={[
                    summaryCard("one", "private unrelated evidence", 0),
                    summaryCard("two", "another private unrelated item", 0),
                ]}
            />,
        );

        await act(async () => {
            await vi.advanceTimersByTimeAsync(SEARCH_SUMMARY.delayMs);
        });

        const trace = screen.getByRole("region", { name: "Search summary activity" });
        expect(within(trace).getByText("Summary skipped: insufficient evidence")).toBeInTheDocument();
        expect(ipcMocks.summarizeSearch).not.toHaveBeenCalled();
        expect(trace).not.toHaveTextContent("private unrelated evidence");
    });

    it("records when a returned summary is withheld by the evidence check", async () => {
        vi.useFakeTimers();
        ipcMocks.summarizeSearch.mockResolvedValue("private unrelated generated content");
        render(
            <SearchBar
                {...defaultProps}
                submittedValue="oauth migration"
                resultCount={2}
                searchResults={[
                    summaryCard("one", "oauth migration evidence one"),
                    summaryCard("two", "oauth migration evidence two"),
                ]}
            />,
        );

        await act(async () => {
            await vi.advanceTimersByTimeAsync(SEARCH_SUMMARY.delayMs);
        });

        const trace = screen.getByRole("region", { name: "Search summary activity" });
        expect(within(trace).getByText("Summary withheld by evidence check")).toBeInTheDocument();
        expect(trace).toHaveAttribute("data-status", "degraded");
        expect(trace).not.toHaveTextContent("private unrelated generated content");
        expect(screen.queryByText("private unrelated generated content")).not.toBeInTheDocument();
    });

    it("shows a sanitized failure when the summary request fails", async () => {
        vi.useFakeTimers();
        const consoleError = vi.spyOn(console, "error").mockImplementation(() => undefined);
        ipcMocks.summarizeSearch.mockRejectedValue(
            new Error("private prompt failed at /Users/private/vault.db"),
        );
        render(
            <SearchBar
                {...defaultProps}
                submittedValue="oauth migration"
                resultCount={2}
                searchResults={[
                    summaryCard("one", "oauth migration evidence one"),
                    summaryCard("two", "oauth migration evidence two"),
                ]}
            />,
        );

        await act(async () => {
            await vi.advanceTimersByTimeAsync(SEARCH_SUMMARY.delayMs);
        });

        const trace = screen.getByRole("region", { name: "Search summary activity" });
        expect(within(trace).getByText("Summary request failed")).toBeInTheDocument();
        expect(trace).not.toHaveTextContent("private prompt");
        expect(trace).not.toHaveTextContent("vault.db");
        expect(consoleError).toHaveBeenCalledWith("Summary generation failed");
        consoleError.mockRestore();
    });
});
