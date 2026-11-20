import { useEffect, useRef, useState } from "react";
import {
    MemoryCard,
    searchMemoryCards,
    summarizeSearch,
} from "@/shared/ipc/tauri";
import {
    MEMORY_MENTIONS,
    SEARCH_PLACEHOLDER,
    SEARCH_SUMMARY,
} from "@/shared/utils/config";
import { bubblePurityGate, extractAnchorTerms, scoreAnchorCoverage } from "@/shared/utils/search";
import { PLACEHOLDERS } from "./placeholders";
import { Icon } from "@/shared/components/atoms";
import {
    beginActivityTrace,
    recordActivityStep,
    type ActivityTraceSnapshot,
    type ActivityTraceStep,
} from "@/shared/activity/activityTrace";
import { ActivityTrace } from "@/shared/components/ActivityTrace";
import { VoiceButton } from "@/shared/voice/VoiceButton";
import { VoiceStatus } from "@/shared/voice/VoiceStatus";
import { useVoice } from "@/shared/voice/useVoice";
import "./SearchBar.css";

interface SearchBarProps {
    value: string;
    submittedValue: string;
    onChange: (value: string) => void;
    onSubmit: (value?: string) => void | Promise<void>;
    timeFilter: string | null;
    onTimeFilterChange: (filter: string | null) => void;
    appFilter: string | null;
    onAppFilterChange: (filter: string | null) => void;
    onSetMemoryCardsPanelOpen: (open: boolean) => void;
    appNames: string[];
    resultCount: number;
    searchResults: MemoryCard[];
    disabled?: boolean;
    disabledHint?: string;
}

const PLACEHOLDER_DISPLAY_DURATION = SEARCH_PLACEHOLDER.displayDurationMs;
const PLACEHOLDER_FADE_DURATION = SEARCH_PLACEHOLDER.fadeDurationMs;
const DEFAULT_PLACEHOLDER = "Recall a specific meeting, note, or idea...";

export function SearchBar({
    value,
    submittedValue,
    onChange,
    onSubmit,
    timeFilter,
    onTimeFilterChange,
    appFilter,
    onAppFilterChange,
    appNames,
    resultCount,
    searchResults,
    disabled = false,
    disabledHint,
}: SearchBarProps) {
    const [summary, setSummary] = useState<string | null>(null);
    const [summaryActivityTrace, setSummaryActivityTrace] = useState<ActivityTraceSnapshot | null>(null);
    const [placeholderIndex, setPlaceholderIndex] = useState(0);
    const [placeholderVisible, setPlaceholderVisible] = useState(true);

    const inputRef = useRef<HTMLTextAreaElement>(null);
    const summaryRequestRef = useRef(0);
    const hasQuery = submittedValue.trim().length > 0;
    const hasPendingSubmit = value.trim() !== submittedValue.trim();
    const showMetaRow = hasQuery;
    const hasInput = value.length > 0;
    const activePlaceholder =
        PLACEHOLDERS[placeholderIndex % Math.max(PLACEHOLDERS.length, 1)] ?? DEFAULT_PLACEHOLDER;
    const showAnimatedPlaceholder = !hasInput;
    const uniqueAppNames = Array.from(
        new Set(appNames.map((name) => name.trim()).filter(Boolean))
    );

    const atMemoryMatch = /@memory\s+(.+)/i.exec(value);
    const atMemoryQuery = atMemoryMatch?.[1]?.trim() ?? "";
    const [memoryMentionHits, setMemoryMentionHits] = useState<MemoryCard[]>([]);
    const [memoryMentionBusy, setMemoryMentionBusy] = useState(false);
    const [memoryMentionError, setMemoryMentionError] = useState(false);

    const voice = useVoice({
        surface: "home_search",
        mode: "toggle",
        onPartial: updateVoiceDraft,
        onFinal: updateVoiceDraft,
    });

    function updateVoiceDraft(text: string) {
        onChange(text);
        window.requestAnimationFrame(() => inputRef.current?.focus());
    }

    useEffect(() => {
        if (!atMemoryQuery || atMemoryQuery.length < MEMORY_MENTIONS.minQueryLength) {
            setMemoryMentionHits([]);
            setMemoryMentionBusy(false);
            setMemoryMentionError(false);
            return;
        }
        let cancelled = false;
        const timer = window.setTimeout(() => {
            void (async () => {
                setMemoryMentionBusy(true);
                setMemoryMentionError(false);
                try {
                    const hits = await searchMemoryCards(
                        atMemoryQuery,
                        undefined,
                        undefined,
                        MEMORY_MENTIONS.limit
                    );
                    if (!cancelled) {
                        setMemoryMentionHits(hits);
                    }
                } catch {
                    if (!cancelled) {
                        setMemoryMentionHits([]);
                        setMemoryMentionError(true);
                    }
                } finally {
                    if (!cancelled) {
                        setMemoryMentionBusy(false);
                    }
                }
            })();
        }, MEMORY_MENTIONS.debounceMs);
        return () => {
            cancelled = true;
            window.clearTimeout(timer);
        };
    }, [atMemoryQuery, value]);

    useEffect(() => {
        if (PLACEHOLDERS.length <= 1 || hasInput) {
            return;
        }

        let swapTimer: number | undefined;
        const displayTimer = window.setTimeout(() => {
            setPlaceholderVisible(false);
            swapTimer = window.setTimeout(() => {
                setPlaceholderIndex((index) => (index + 1) % PLACEHOLDERS.length);
                setPlaceholderVisible(true);
            }, PLACEHOLDER_FADE_DURATION);
        }, PLACEHOLDER_DISPLAY_DURATION);

        return () => {
            window.clearTimeout(displayTimer);
            if (swapTimer !== undefined) {
                window.clearTimeout(swapTimer);
            }
        };
    }, [hasInput, placeholderIndex]);

    useEffect(() => {
        const activeValue = submittedValue.trim();
        const requestId = ++summaryRequestRef.current;

        if (!activeValue || resultCount === 0) {
            setSummary(null);
            setSummaryActivityTrace(null);
            return;
        }

        let cancelled = false;
        setSummary(null);
        const startedAt = Date.now();
        const traceId = `search-summary-${requestId}`;
        setSummaryActivityTrace(recordActivityStep(
            beginActivityTrace({
                id: traceId,
                title: "Search summary activity",
                startedAtMs: startedAt,
            }),
            {
                id: "settle-delay",
                label: "Waiting for search results to settle",
                actor: "Search summary scheduler",
                status: "waiting",
                evidence: "frontend-event",
                atMs: startedAt,
            },
        ));

        const recordSummaryStep = (step: ActivityTraceStep) => {
            setSummaryActivityTrace((current) => current?.id === traceId
                ? recordActivityStep(current, step)
                : current);
        };

        const timer = window.setTimeout(async () => {
            const latestResults = searchResults;
            if (cancelled || requestId !== summaryRequestRef.current) {
                return;
            }

            const delayCompletedAt = Date.now();
            recordSummaryStep({
                id: "settle-delay",
                label: "Search-result settle delay completed",
                actor: "Search summary scheduler",
                status: "completed",
                evidence: "frontend-event",
                atMs: delayCompletedAt,
                durationMs: delayCompletedAt - startedAt,
            });

            if (latestResults.length === 0) {
                recordSummaryStep({
                    id: "result",
                    label: "Summary skipped: no retrieved memories",
                    actor: "Search evidence gate",
                    status: "completed",
                    evidence: "result-metadata",
                    atMs: Date.now(),
                    detail: "0 memories available",
                });
                return;
            }

            let requestStartedAt: number | null = null;
            try {
                const coverageStartedAt = Date.now();
                recordSummaryStep({
                    id: "coverage",
                    label: "Evaluating evidence coverage",
                    actor: "Search evidence gate",
                    status: "running",
                    evidence: "frontend-event",
                    atMs: coverageStartedAt,
                });
                const anchorTerms = extractAnchorTerms(activeValue);
                const topicalCards = latestResults
                    .map((result) => {
                        const fallbackText = [
                            result.title,
                            result.display_summary ?? result.summary,
                            result.summary,
                            ...(result.raw_snippets ?? []),
                        ]
                            .filter(Boolean)
                            .join(" ");
                        const coverage = result.anchor_coverage_score
                            ?? scoreAnchorCoverage(fallbackText, anchorTerms);
                        return { result, coverage };
                    })
                    .filter((item) => item.coverage >= SEARCH_SUMMARY.coverageFloor)
                    .slice(0, SEARCH_SUMMARY.maxCards);

                const coverageCompletedAt = Date.now();
                recordSummaryStep({
                    id: "coverage",
                    label: "Evaluated evidence coverage",
                    actor: "Search evidence gate",
                    status: "completed",
                    evidence: "result-metadata",
                    atMs: coverageCompletedAt,
                    durationMs: coverageCompletedAt - coverageStartedAt,
                    detail: `${topicalCards.length} of ${latestResults.length} memories met coverage`,
                });

                if (topicalCards.length < 2) {
                    setSummary(null);
                    recordSummaryStep({
                        id: "result",
                        label: "Summary skipped: insufficient evidence",
                        actor: "Search evidence gate",
                        status: "completed",
                        evidence: "result-metadata",
                        atMs: Date.now(),
                        detail: `${topicalCards.length} qualifying memories; 2 required`,
                    });
                    return;
                }

                const snippets = topicalCards
                    .flatMap(({ result }) => {
                        const evidence = (result.raw_snippets ?? [])
                            .map((snippet) => snippet.trim())
                            .filter(Boolean)
                            .slice(0, SEARCH_SUMMARY.snippetsPerCard);
                        if (evidence.length === 0) {
                            const fallback = (result.display_summary ?? result.summary ?? "").trim();
                            return fallback
                                ? [{ memoryId: result.id, score: result.score, appName: result.app_name, snippet: fallback }]
                                : [];
                        }
                        return evidence.map((snippet) => ({
                            memoryId: result.id,
                            score: result.score,
                            appName: result.app_name,
                            snippet,
                        }));
                    })
                    .slice(0, SEARCH_SUMMARY.maxSnippets)
                    .map(
                        (item) =>
                            `[id:${item.memoryId}][score:${item.score.toFixed(3)}][app:${item.appName}] ${item.snippet}`
                    );

                if (snippets.length < 2) {
                    setSummary(null);
                    recordSummaryStep({
                        id: "result",
                        label: "Summary skipped: insufficient evidence",
                        actor: "Search evidence gate",
                        status: "completed",
                        evidence: "result-metadata",
                        atMs: Date.now(),
                        detail: `${snippets.length} evidence items; 2 required`,
                    });
                    return;
                }

                requestStartedAt = Date.now();
                recordSummaryStep({
                    id: "summary-request",
                    label: "Requesting grounded summary",
                    actor: "Local summary service",
                    status: "running",
                    evidence: "ipc-boundary",
                    atMs: requestStartedAt,
                });
                const aiSummary = await summarizeSearch(activeValue, snippets);
                if (cancelled || requestId !== summaryRequestRef.current) {
                    return;
                }
                const requestCompletedAt = Date.now();
                recordSummaryStep({
                    id: "summary-request",
                    label: "Summary request completed",
                    actor: "Local summary service",
                    status: "completed",
                    evidence: "ipc-boundary",
                    atMs: requestCompletedAt,
                    durationMs: requestCompletedAt - requestStartedAt,
                });
                if (!aiSummary?.trim()) {
                    setSummary(null);
                    recordSummaryStep({
                        id: "result",
                        label: "Summary withheld: no usable result",
                        actor: "Search evidence gate",
                        status: "degraded",
                        evidence: "result-metadata",
                        atMs: Date.now(),
                    });
                    return;
                }

                const purity = bubblePurityGate(aiSummary, anchorTerms);
                if (!purity.pass) {
                    setSummary(null);
                    recordSummaryStep({
                        id: "result",
                        label: "Summary withheld by evidence check",
                        actor: "Search evidence gate",
                        status: "degraded",
                        evidence: "result-metadata",
                        atMs: Date.now(),
                    });
                    return;
                }
                setSummary(aiSummary);
                recordSummaryStep({
                    id: "result",
                    label: "Summary ready",
                    actor: "Search evidence gate",
                    status: "completed",
                    evidence: "result-metadata",
                    atMs: Date.now(),
                });
            } catch {
                if (cancelled || requestId !== summaryRequestRef.current) {
                    return;
                }
                console.error("Summary generation failed");
                setSummary(null);
                const failedAt = Date.now();
                recordSummaryStep({
                    id: requestStartedAt === null ? "summary-preparation" : "summary-request",
                    label: requestStartedAt === null
                        ? "Summary preparation failed"
                        : "Summary request failed",
                    actor: requestStartedAt === null
                        ? "Search evidence gate"
                        : "Local summary service",
                    status: "failed",
                    evidence: requestStartedAt === null
                        ? "frontend-event"
                        : "ipc-boundary",
                    atMs: failedAt,
                    durationMs: requestStartedAt === null
                        ? undefined
                        : failedAt - requestStartedAt,
                });
            }
        }, SEARCH_SUMMARY.delayMs);

        return () => {
            cancelled = true;
            window.clearTimeout(timer);
        };
    }, [appFilter, resultCount, searchResults, submittedValue, timeFilter]);
    
    useEffect(() => {
        const handleKeydown = (event: KeyboardEvent) => {
            if (
                event.key === "Escape"
                && !disabled
                && document.activeElement === inputRef.current
            ) {
                onChange("");
                onSubmit("");
            }
        };

        window.addEventListener("keydown", handleKeydown);
        return () => window.removeEventListener("keydown", handleKeydown);
    }, [disabled, onChange, onSubmit]);

    return (
        <div className="search-panel">
            {disabled && disabledHint && (
                <p className="search-disabled-hint" role="status">
                    {disabledHint}
                </p>
            )}

            <div className="search-bar" role="search">
                <div className="search-input-group">
                    <svg className="search-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                        <circle cx="11" cy="11" r="8" />
                        <path d="M21 21l-4.35-4.35" />
                    </svg>

                    <div className="search-input-wrap">
                        <textarea
                            id="fndr-search-input"
                            ref={inputRef}
                            rows={1}
                            wrap="off"
                            value={value}
                            onChange={(e) => onChange(e.target.value.replace(/\r?\n/g, " "))}
                            onKeyDown={(e) => {
                                if (e.key === "Enter") {
                                    e.preventDefault();
                                    if (!disabled) {
                                        onSubmit();
                                    }
                                }
                            }}
                            placeholder={showAnimatedPlaceholder ? "" : activePlaceholder}
                            className="search-input search-input-cycling search-input-scrollable"
                            autoComplete="off"
                            disabled={disabled}
                            aria-disabled={disabled}
                            aria-label="Search memories"
                            enterKeyHint="search"
                            spellCheck={false}
                        />
                        <span
                            className="search-placeholder-overlay"
                            aria-hidden="true"
                            style={{
                                opacity: showAnimatedPlaceholder ? (placeholderVisible ? 1 : 0) : 0,
                                transform: showAnimatedPlaceholder
                                    ? placeholderVisible
                                        ? "translateY(-50%)"
                                        : "translateY(calc(-50% + 6px))"
                                    : "translateY(-50%)",
                                transition: `opacity ${PLACEHOLDER_FADE_DURATION}ms ease, transform ${PLACEHOLDER_FADE_DURATION}ms ease`,
                            }}
                        >
                            {activePlaceholder}
                        </span>
                    </div>

                    <VoiceButton
                        mode={voice.mode}
                        state={voice.state}
                        isActive={voice.isActive}
                        disabled={disabled}
                        onStart={voice.start}
                        onStop={voice.stop}
                        className="voice-btn"
                    />

                    {value && (
                        <button
                            className="search-clear"
                            onClick={() => {
                                onChange("");
                                onSubmit("");
                                window.requestAnimationFrame(() => inputRef.current?.focus());
                            }}
                            aria-label="Clear search"
                            disabled={disabled}
                        >
                            ×
                        </button>
                    )}
                </div>
                {atMemoryQuery.length >= MEMORY_MENTIONS.minQueryLength && (
                    <div className="memory-mention-popover" role="region" aria-label="Memory suggestions">
                        {memoryMentionBusy ? (
                            <div className="memory-mention-loading" role="status">Searching saved memories…</div>
                        ) : memoryMentionError ? (
                            <div className="memory-mention-empty" role="status">
                                Memory suggestions are unavailable. Keep typing or press Enter to search.
                            </div>
                        ) : memoryMentionHits.length === 0 ? (
                            <div className="memory-mention-empty" role="status">No matching saved memories</div>
                        ) : (
                            memoryMentionHits.map((h) => (
                                <button
                                    key={h.id}
                                    type="button"
                                    className="memory-mention-item"
                                    onClick={() => {
                                        const stamp = new Date(h.timestamp).toISOString();
                                        const block = `[memory ${h.app_name} @ ${stamp}] ${h.summary.slice(0, 200)}`;
                                        onChange(value.replace(/@memory\s+.*/i, block));
                                        window.requestAnimationFrame(() => inputRef.current?.focus());
                                    }}
                                >
                                    <span className="memory-mention-title">{h.title}</span>
                                    <span className="memory-mention-snippet">{h.summary.slice(0, 120)}</span>
                                </button>
                            ))
                        )}
                    </div>
                )}
            </div>

            {showMetaRow && (
                <div className="search-meta-row">
                    <div className="search-filters">
                        <div className="select-wrapper">
                            <svg className="filter-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                                <circle cx="12" cy="12" r="8" />
                                <path d="M12 8v4l2.5 2.5" />
                            </svg>
                            <select
                                value={timeFilter || ""}
                                onChange={(e) => onTimeFilterChange(e.target.value || null)}
                                className={`filter-select ${timeFilter ? "active" : ""}`}
                                disabled={disabled}
                                aria-label="Time range"
                            >
                                <option value="">All time</option>
                                <option value="1h">Last hour</option>
                                <option value="24h">Last 24 hours</option>
                                <option value="7d">Last 7 days</option>
                            </select>
                            <svg className="select-arrow" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5">
                                <path d="M6 9l6 6 6-6" />
                            </svg>
                        </div>

                        <div className="select-wrapper">
                            <svg className="filter-icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2">
                                <path d="M4 6h7v5H4zM13 6h7v5h-7zM4 13h7v5H4zM13 13h7v5h-7z" />
                            </svg>
                            <select
                                value={appFilter || ""}
                                onChange={(e) => onAppFilterChange(e.target.value || null)}
                                className={`filter-select ${appFilter ? "active" : ""}`}
                                disabled={disabled}
                                aria-label="App"
                            >
                                <option value="">All apps</option>
                                {uniqueAppNames.map((name) => (
                                    <option key={name} value={name}>{name}</option>
                                ))}
                            </select>
                            <svg className="select-arrow" viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2.5">
                                <path d="M6 9l6 6 6-6" />
                            </svg>
                        </div>
                    </div>

                    <div
                        className="result-count"
                        role="status"
                        aria-live="polite"
                        aria-label="Search result count"
                    >
                        {resultCount === 1 ? "1 result" : `${resultCount} results`}
                    </div>
                </div>
            )}

            {hasPendingSubmit && (
                <div className="voice-status" role="status">
                    Press Enter to search
                </div>
            )}

            {voice.state.kind !== "idle" && (
                <VoiceStatus
                    state={voice.state}
                    level={voice.level}
                    onRetry={voice.retry}
                    onCancel={voice.cancel}
                />
            )}

            {hasQuery && resultCount > 0 && summaryActivityTrace && (
                <ActivityTrace
                    trace={summaryActivityTrace}
                    className="search-summary-trace"
                    announce={!summary}
                />
            )}

            {hasQuery && resultCount > 0 && summary && (
                <div className="summary-bubble" aria-live="polite">
                    <p className="summary-text">
                        <span className="summary-icon"><Icon name="lightbulb" size={15} /></span>
                        {summary}
                    </p>
                </div>
            )}
        </div>
    );
}
