import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { animate, motion, useMotionValue, useTransform } from "framer-motion";
import { ThinkingOrb } from "thinking-orbs";
import { VoiceBeam } from "voice-glow";

import {
    type MemoryCard,
    NOTCH_HUD_GEOMETRY_EVENT,
    NOTCH_HUD_HOVER_EVENT,
    NOTCH_HUD_DO_EVENT,
    NOTCH_HUD_SUMMON_EVENT,
    type NotchHudGeometry,
    fndrAnswer,
    getNotchHudGeometry,
    listMemoryCards,
    notchHudOpenMemory,
    searchMemoryCards,
    setNotchHudHitRect,
    setNotchHudKeyboard,
} from "@/shared/ipc/tauri";
import { useTauriEvent } from "@/shared/hooks/useTauriEvent";
import { useVoice } from "@/shared/voice/useVoice";

import {
    type NotchStage,
    bodySizeFor,
    bottomRadiusFor,
    fallbackGeometry,
    flareAllowance,
    islandKeepOut,
    notchMetrics,
    stageSpring,
    styleFor,
    topRadiusFor,
} from "./notchMetrics";
import { notchClipPath } from "./notchShape";
import {
    type ConversationTurn,
    answeredQuestions,
    appendTurn,
    conversationQuery,
    resolveTurn,
} from "./notchConversation";
import { NotchOperator } from "./NotchOperator";
import { SegmentedControl } from "@/shared/components/SegmentedControl";
import { computerUseStatus } from "@/shared/ipc/tauri";
import {
    beginActivityTrace,
    recordActivityStep,
    type ActivityTraceSnapshot,
} from "@/shared/activity/activityTrace";
import {
    beginVoiceActivityTrace,
    recordVoiceActivityStep,
    type VoiceActivityEvent,
} from "@/shared/activity/voiceActivityTrace";
import { ActivityTrace } from "@/shared/components/ActivityTrace";
import type { FileHit } from "@/shared/ipc/files";
import { openFileHit } from "@/shared/files/fileActions";
import { fileFolder, fileName, hitPlace, isFileQuery, kindLabel } from "@/shared/files/fileHit";
import { useFileSearch } from "@/shared/files/useFileSearch";

const SEARCH_DEBOUNCE_MS = 200;
/** Files found beside memories (ADR 033). */
const FILE_ROWS = 3;
/** No row highlighted — Enter asks FNDR instead of opening a memory. */
const NO_SELECTION = -1;

const NOTCH_MODE_KEY = "fndr.notch.mode";

function readNotchMode(): "ask" | "do" {
    try {
        return window.localStorage.getItem(NOTCH_MODE_KEY) === "ask" ? "ask" : "do";
    } catch {
        return "do";
    }
}

/**
 * FNDR in the notch: a panel that lives on the display's camera housing,
 * widens under the pointer, and opens into a place to ask FNDR things in plain
 * language — typed or spoken — without a window ever appearing.
 *
 * The window it lives in is fixed at its largest footprint and never resized —
 * everything here animates the *content* inside it, exactly as the macOS
 * original does, because resizing a window per frame jitters against the
 * compositor. The silhouette is a clip path regenerated from the animating
 * width/height (see `notchShape.ts`), and the drawn frame is reported back to
 * Rust so the transparent margin stays click-through.
 */
export function NotchHud() {
    const [geometry, setGeometry] = useState<NotchHudGeometry>(fallbackGeometry);
    const [stage, setStage] = useState<NotchStage>("closed");
    const [hovering, setHovering] = useState(false);
    const [query, setQuery] = useState("");
    const [results, setResults] = useState<MemoryCard[]>([]);
    const [selectedIndex, setSelectedIndex] = useState(NO_SELECTION);
    const [searching, setSearching] = useState(false);
    const [turns, setTurns] = useState<ConversationTurn[]>([]);
    const [recording, setRecording] = useState(false);
    const [transcribing, setTranscribing] = useState(false);
    const [voiceError, setVoiceError] = useState<string | null>(null);
    const [voiceActivityTrace, setVoiceActivityTrace] = useState<ActivityTraceSnapshot | null>(null);
    const [notchActivityTrace, setNotchActivityTrace] = useState<ActivityTraceSnapshot | null>(null);
    const [contentHeight, setContentHeight] = useState<number>(notchMetrics.openHeaderHeight);
    const [mode, setModeState] = useState<"ask" | "do">(readNotchMode);
    const [operateEnabled, setOperateEnabled] = useState(false);

    const inputRef = useRef<HTMLInputElement>(null);
    const contentRef = useRef<HTMLDivElement>(null);
    const threadRef = useRef<HTMLDivElement>(null);
    const hoveringRef = useRef(false);
    const searchSeq = useRef(0);
    const askSeq = useRef(0);
    const previousStage = useRef<NotchStage>("closed");
    const askRef = useRef<(question: string) => void>(() => undefined);
    /** Notch Do's interrupt: true when it stopped a run or cut speech. */
    const doInterruptRef = useRef<(() => boolean) | null>(null);
    const stageRef = useRef<NotchStage>("closed");
    stageRef.current = stage;
    // Read by `ask`, which runs from async callbacks (a finished recording)
    // where the render's own `turns` may already be a generation behind.
    const turnsRef = useRef<ConversationTurn[]>([]);
    turnsRef.current = turns;

    const recordVoiceStep = useCallback((
        event: VoiceActivityEvent,
        atMs = Date.now(),
        durationMs?: number,
    ) => {
        setVoiceActivityTrace((current) => current
            ? recordVoiceActivityStep(current, event, atMs, durationMs)
            : current);
    }, []);

    const onVoiceFinal = useCallback((text: string) => {
        const spoken = text.trim();
        setRecording(false);
        setTranscribing(false);
        if (!spoken) {
            setVoiceError("Nothing came through.");
            recordVoiceStep("no-speech");
            return;
        }
        recordVoiceStep("transcript-ready");
        askRef.current(spoken);
    }, [recordVoiceStep]);

    const {
        start: startVoice,
        stop: stopVoice,
        cancel: cancelVoice,
        state: voiceState,
    } = useVoice({
        surface: "notch_ask",
        mode: "toggle",
        onFinal: onVoiceFinal,
    });

    useEffect(() => {
        if (voiceState.kind !== "error" && voiceState.kind !== "unavailable") return;
        setRecording(false);
        setTranscribing(false);
        setVoiceError(
            voiceState.kind === "unavailable"
                ? "Voice input is not available on this Mac."
                : "Microphone access failed.",
        );
        recordVoiceStep("microphone-failed");
    }, [recordVoiceStep, voiceState]);

    const setMode = useCallback((next: "ask" | "do") => {
        setModeState(next);
        try {
            window.localStorage.setItem(NOTCH_MODE_KEY, next);
        } catch {
            // Storage can be unavailable; the mode just isn't remembered.
        }
    }, []);

    // "Do" appears only once the user has turned on Operate my Mac, and is
    // where the notch opens until the person picks Ask.
    useEffect(() => {
        if (stage !== "open") return;
        let live = true;
        computerUseStatus()
            .then((status) => {
                if (!live) return;
                // Without something to click and type with, Do could only fail.
                const canOperate = status.enabled && Boolean(status.backend);
                setOperateEnabled(canOperate);
                if (!canOperate) setModeState("ask");
            })
            .catch(() => live && setOperateEnabled(false));
        return () => {
            live = false;
        };
    }, [stage]);

    const style = styleFor(geometry.is_physical_notch, geometry.is_island);
    const island = style === "island";
    const closedSize = useMemo(
        () => ({ width: geometry.closed_width, height: geometry.closed_height }),
        [geometry.closed_width, geometry.closed_height]
    );
    const topOffset = style === "notch" ? 0 : geometry.top_gap;
    const conversing = turns.length > 0;
    // MARK: - Target silhouette

    const target = useMemo(() => {
        const body = bodySizeFor(stage, style, closedSize, contentHeight);
        const topRadius = topRadiusFor(stage, style, closedSize.height);
        const bottomRadius = bottomRadiusFor(stage, style, closedSize.height);
        // Hover grows the panel a touch; the open panel is already at its size.
        // The island keeps the hardware's height while it peeks, so it skips it.
        const bump = hovering && stage !== "open" && style !== "island" ? notchMetrics.hoverBump : 0;
        return {
            width: body.width + flareAllowance(topRadius, style) + bump,
            height: body.height + bump,
            topRadius,
            bottomRadius,
        };
    }, [stage, style, closedSize, contentHeight, hovering]);

    const width = useMotionValue(target.width);
    const height = useMotionValue(target.height);
    const topRadius = useMotionValue(target.topRadius);
    const bottomRadius = useMotionValue(target.bottomRadius);

    useEffect(() => {
        const transition = stageSpring(previousStage.current, stage);
        previousStage.current = stage;
        const controls = [
            animate(width, target.width, transition),
            animate(height, target.height, transition),
            animate(topRadius, target.topRadius, transition),
            animate(bottomRadius, target.bottomRadius, transition),
        ];
        return () => controls.forEach((control) => control.stop());
    }, [target, stage, width, height, topRadius, bottomRadius]);

    const clipPath = useTransform(
        [width, height, topRadius, bottomRadius],
        ([currentWidth, currentHeight, currentTop, currentBottom]: number[]) =>
            notchClipPath({
                width: currentWidth,
                height: currentHeight,
                topRadius: currentTop,
                bottomRadius: currentBottom,
                style,
            })
    );

    // An answer is as long as it is, so the panel follows what is actually
    // rendered rather than a row count.
    useEffect(() => {
        const element = contentRef.current;
        if (!element || typeof ResizeObserver === "undefined") {
            return;
        }
        // `offsetHeight` rather than the entry's content box: the panel has to
        // grow by the content's padding too, which `contentRect` leaves out.
        const observer = new ResizeObserver(() => setContentHeight(element.offsetHeight));
        observer.observe(element);
        return () => observer.disconnect();
    }, []);

    // Newest turn in view as answers land. `scrollTo` is optional-called: it
    // does not exist in jsdom, and a missing scroll must not break the panel.
    useEffect(() => {
        const thread = threadRef.current;
        thread?.scrollTo?.({ top: thread.scrollHeight, behavior: "smooth" });
    }, [turns]);

    // MARK: - Click-through tracking
    //
    // macOS routes a click by window frame, not by what is drawn, so the window
    // only stops ignoring the mouse while the cursor is inside this rectangle.

    useEffect(() => {
        let pending: number | null = null;
        const report = () => {
            pending = null;
            const currentWidth = width.get();
            void setNotchHudHitRect({
                x: (geometry.window_width - currentWidth) / 2,
                y: topOffset,
                width: currentWidth,
                height: height.get(),
            }).catch(() => undefined);
        };
        const schedule = () => {
            if (pending !== null) {
                return;
            }
            pending = window.setTimeout(report, notchMetrics.hitRectThrottleMs);
        };
        report();
        const unsubscribe = [width.on("change", schedule), height.on("change", schedule)];
        return () => {
            if (pending !== null) {
                window.clearTimeout(pending);
            }
            unsubscribe.forEach((stop) => stop());
        };
    }, [width, height, geometry.window_width, topOffset]);

    // MARK: - Backend wiring

    useEffect(() => {
        getNotchHudGeometry()
            .then(setGeometry)
            .catch(() => undefined);
    }, []);

    useTauriEvent<NotchHudGeometry>(NOTCH_HUD_GEOMETRY_EVENT, setGeometry);

    useTauriEvent<boolean>(NOTCH_HUD_HOVER_EVENT, (inside) => {
        hoveringRef.current = inside;
        setHovering(inside);
    });

    const closePanel = useCallback(() => {
        void cancelVoice();
        setStage(hoveringRef.current ? "peek" : "closed");
        setQuery("");
        setResults([]);
        setTurns([]);
        setSelectedIndex(NO_SELECTION);
        setSearching(false);
        setRecording(false);
        setTranscribing(false);
        setVoiceError(null);
        setVoiceActivityTrace(null);
        setNotchActivityTrace(null);
        searchSeq.current += 1;
        setContentHeight(notchMetrics.openHeaderHeight);
        void setNotchHudKeyboard(false).catch(() => undefined);
    }, [cancelVoice]);

    const openPanel = useCallback(() => {
        setStage("open");
        void setNotchHudKeyboard(true).catch(() => undefined);
        window.requestAnimationFrame(() => inputRef.current?.focus());
    }, []);

    // Alt+N opens the panel in Do mode, which starts listening (Do shows only
    // once Operate my Mac is on; otherwise this is Ask), and closes it when
    // pressed again. During a Do run it stops the run and leaves the panel on
    // "Stopped"; the next press closes it (ADR 020 amendment, 2026-10-09).
    useTauriEvent<boolean>(NOTCH_HUD_SUMMON_EVENT, (open) => {
        if (stageRef.current === "open" && doInterruptRef.current?.()) return;
        if (!open) {
            closePanel();
            return;
        }
        setModeState("do");
        openPanel();
    });

    // A request typed in the command bar opens Do and is planned there, so it
    // gets the same card, policy, Stop and journal as one spoken here.
    const [handedRequest, setHandedRequest] = useState<{ id: number; text: string } | null>(null);
    useTauriEvent<string>(NOTCH_HUD_DO_EVENT, (text) => {
        if (!text.trim()) return;
        setModeState("do");
        setHandedRequest({ id: Date.now(), text });
        openPanel();
    });

    // Peek follows the pointer; the open panel outlives it, since the cursor
    // leaves the moment the user starts typing.
    useEffect(() => {
        if (stage === "open") {
            return;
        }
        if (hovering) {
            setStage("peek");
            return;
        }
        const timer = window.setTimeout(() => setStage("closed"), notchMetrics.hoverExitGraceMs);
        return () => window.clearTimeout(timer);
    }, [hovering, stage]);

    // MARK: - Browse

    // Live results while typing, so the panel is useful before the model has
    // said anything. Suspended during a conversation — the thread owns the
    // panel then.
    useEffect(() => {
        if (stage !== "open" || conversing) {
            return;
        }
        const trimmed = query.trim();
        const seq = ++searchSeq.current;
        const traceId = `notch-memory-search-${seq}`;
        const startedAt = Date.now();
        setSearching(true);
        if (trimmed) {
            setNotchActivityTrace(recordActivityStep(
                beginActivityTrace({
                    id: traceId,
                    title: "Notch memory search activity",
                    startedAtMs: startedAt,
                }),
                {
                    id: "debounce",
                    label: "Waiting for typing to settle",
                    actor: "Notch search",
                    status: "waiting",
                    evidence: "frontend-event",
                    atMs: startedAt,
                },
            ));
        }
        const timer = window.setTimeout(
            () => {
                const requestedAt = Date.now();
                setNotchActivityTrace((current) => {
                    let next = current?.id === traceId
                        ? current
                        : beginActivityTrace({
                            id: traceId,
                            title: "Notch memory search activity",
                            startedAtMs: requestedAt,
                        });
                    if (trimmed) {
                        next = recordActivityStep(next, {
                            id: "debounce",
                            label: "Typing settled",
                            actor: "Notch search",
                            status: "completed",
                            evidence: "frontend-event",
                            atMs: requestedAt,
                            durationMs: Math.max(0, requestedAt - startedAt),
                        });
                    }
                    return recordActivityStep(next, {
                        id: "request",
                        label: trimmed
                            ? "Requesting local memory matches"
                            : "Requesting recent memories",
                        actor: "Memory search",
                        status: "running",
                        evidence: "ipc-boundary",
                        atMs: requestedAt,
                    });
                });
                const request = isFileQuery(trimmed)
                    ? Promise.resolve([])
                    : trimmed
                    ? searchMemoryCards(trimmed, undefined, undefined, notchMetrics.openMaxRows)
                    : listMemoryCards(notchMetrics.openMaxRows);
                request
                    .then((cards) => {
                        if (searchSeq.current !== seq) {
                            return;
                        }
                        setResults(cards.slice(0, notchMetrics.openMaxRows));
                        setSelectedIndex(NO_SELECTION);
                        setSearching(false);
                        const finishedAt = Date.now();
                        setNotchActivityTrace((current) => {
                            if (current?.id !== traceId) return current;
                            const withRequest = recordActivityStep(current, {
                                id: "request",
                                label: "Memory search request completed",
                                actor: "Memory search",
                                status: "completed",
                                evidence: "ipc-boundary",
                                atMs: finishedAt,
                                durationMs: Math.max(0, finishedAt - requestedAt),
                            });
                            const count = Math.min(cards.length, notchMetrics.openMaxRows);
                            return recordActivityStep(withRequest, {
                                id: "result",
                                label: `Memory search returned ${count} ${count === 1 ? "match" : "matches"}`,
                                actor: "Memory search",
                                status: "completed",
                                evidence: "result-metadata",
                                atMs: finishedAt,
                            });
                        });
                    })
                    .catch(() => {
                        if (searchSeq.current !== seq) {
                            return;
                        }
                        setResults([]);
                        setSearching(false);
                        const failedAt = Date.now();
                        setNotchActivityTrace((current) => current?.id === traceId
                            ? recordActivityStep(current, {
                                id: "request",
                                label: "Memory search request failed",
                                actor: "Memory search",
                                status: "failed",
                                evidence: "ipc-boundary",
                                atMs: failedAt,
                                durationMs: Math.max(0, failedAt - requestedAt),
                            })
                            : current);
                    });
            },
            trimmed ? SEARCH_DEBOUNCE_MS : 0
        );
        return () => window.clearTimeout(timer);
    }, [query, stage, conversing]);

    const files = useFileSearch(query, stage === "open" && !conversing, FILE_ROWS);

    const openFile = useCallback(
        (hit: FileHit | undefined) => {
            if (!hit) {
                return;
            }
            void openFileHit(hit, query).catch(() => undefined);
            closePanel();
        },
        [closePanel, query]
    );

    const openMemory = useCallback(
        (card: MemoryCard | undefined) => {
            if (!card) {
                return;
            }
            void notchHudOpenMemory(card.id).catch(() => undefined);
            closePanel();
        },
        [closePanel]
    );

    // MARK: - Ask

    const ask = useCallback(
        (question: string) => {
            const asked = question.trim();
            if (!asked) {
                return;
            }
            const id = `turn-${++askSeq.current}`;
            const traceId = `notch-answer-${id}`;
            const requestedAt = Date.now();
            const priorQuestions = answeredQuestions(turnsRef.current);
            searchSeq.current += 1;
            setTurns((current) => appendTurn(current, { id, question: asked, status: "thinking" }));
            setQuery("");
            setResults([]);
            setSelectedIndex(NO_SELECTION);
            setSearching(false);
            setNotchActivityTrace(recordActivityStep(
                beginActivityTrace({
                    id: traceId,
                    title: "Notch answer activity",
                    startedAtMs: requestedAt,
                }),
                {
                    id: "request",
                    label: "Requesting an answer from FNDR",
                    actor: "FNDR answer service",
                    status: "running",
                    evidence: "ipc-boundary",
                    atMs: requestedAt,
                },
            ));

            fndrAnswer(conversationQuery(priorQuestions, asked), notchMetrics.answerCardLimit)
                .then((composed) => {
                    setTurns((current) =>
                        resolveTurn(current, id, {
                            status: "answered",
                            answer: composed.answer,
                            cards: composed.cards.slice(0, notchMetrics.answerCardLimit),
                        })
                    );
                    const finishedAt = Date.now();
                    setNotchActivityTrace((current) => {
                        if (current?.id !== traceId) return current;
                        const withRequest = recordActivityStep(current, {
                            id: "request",
                            label: "Answer request completed",
                            actor: "FNDR answer service",
                            status: "completed",
                            evidence: "ipc-boundary",
                            atMs: finishedAt,
                            durationMs: Math.max(0, finishedAt - requestedAt),
                        });
                        const count = composed.cards.length;
                        return recordActivityStep(withRequest, {
                            id: "result",
                            label: `Answer ready with ${count} memory ${count === 1 ? "source" : "sources"}`,
                            actor: "FNDR answer service",
                            status: composed.verify_outcome.kind === "grounded" ? "completed" : "degraded",
                            evidence: "result-metadata",
                            atMs: finishedAt,
                        });
                    });
                })
                .catch((error: unknown) => {
                    setTurns((current) =>
                        resolveTurn(current, id, {
                            status: "failed",
                            error: error instanceof Error ? error.message : String(error),
                        })
                    );
                    const failedAt = Date.now();
                    setNotchActivityTrace((current) => current?.id === traceId
                        ? recordActivityStep(current, {
                            id: "request",
                            label: "Answer request failed",
                            actor: "FNDR answer service",
                            status: "failed",
                            evidence: "ipc-boundary",
                            atMs: failedAt,
                            durationMs: Math.max(0, failedAt - requestedAt),
                        })
                        : current);
                });
        },
        []
    );
    askRef.current = ask;

    // MARK: - Voice

    const toggleVoice = useCallback(async () => {
        setVoiceError(null);
        if (recording) {
            recordVoiceStep("recorder-stop-requested");
            setRecording(false);
            setTranscribing(true);
            recordVoiceStep("recording-stopped");
            recordVoiceStep("transcription-requested");
            await stopVoice();
            return;
        }

        const requestedAt = Date.now();
        setNotchActivityTrace(null);
        setVoiceActivityTrace(beginVoiceActivityTrace("notch", requestedAt));
        await startVoice();
        recordVoiceStep("microphone-connected");
        setRecording(true);
        recordVoiceStep("recording-started");
    }, [recordVoiceStep, recording, startVoice, stopVoice]);

    // MARK: - Keyboard

    const onKeyDown = useCallback(
        (event: React.KeyboardEvent) => {
            if (event.key === "Escape") {
                event.preventDefault();
                // In Do, Esc is Stop while FNDR works or reads out the result.
                if (doInterruptRef.current?.()) return;
                // Esc backs out one layer: first the thread, then the panel.
                if (conversing) {
                    setTurns([]);
                    setContentHeight(notchMetrics.openHeaderHeight);
                    return;
                }
                closePanel();
                return;
            }
            if (event.key === "ArrowDown") {
                event.preventDefault();
                setSelectedIndex((index) => Math.min(index + 1, results.length + files.hits.length - 1));
                return;
            }
            if (event.key === "ArrowUp") {
                event.preventDefault();
                setSelectedIndex((index) => Math.max(index - 1, NO_SELECTION));
                return;
            }
            if (event.key === "Enter") {
                event.preventDefault();
                // A highlighted row opens; otherwise the question goes to FNDR.
                if (selectedIndex !== NO_SELECTION && results[selectedIndex]) {
                    openMemory(results[selectedIndex]);
                    return;
                }
                if (selectedIndex !== NO_SELECTION && files.hits[selectedIndex - results.length]) {
                    openFile(files.hits[selectedIndex - results.length]);
                    return;
                }
                ask(query);
            }
        },
        [ask, closePanel, conversing, files.hits, openFile, openMemory, query, results, selectedIndex]
    );

    const thinking = turns.some((turn) => turn.status === "thinking");
    const busy = searching || thinking || transcribing;

    return (
        <div
            className="notch-root"
            style={{ width: geometry.window_width, height: geometry.window_height }}
        >
            <motion.div
                className="notch-shadow"
                style={{ marginTop: topOffset }}
                animate={{ opacity: stage === "closed" ? 0 : 1 }}
                transition={{ duration: 0.18 }}
            >
                <motion.div
                    className="notch-panel"
                    data-stage={stage}
                    style={{ width, height, clipPath }}
                    onMouseDown={(event) => {
                        if (stage !== "open") {
                            event.preventDefault();
                            openPanel();
                        }
                    }}
                    // Keys are handled once, here: a handler on the input as
                    // well would run twice for every keystroke that bubbles.
                    onKeyDown={onKeyDown}
                >
                    {/* Content dissolves as the silhouette collapses instead of
                        being abruptly clipped by it. */}
                    <motion.div
                        className={island ? "notch-peek is-island" : "notch-peek"}
                        aria-hidden={stage !== "peek"}
                        animate={{
                            opacity: stage === "peek" ? 1 : 0,
                            filter: stage === "peek" ? "blur(0px)" : "blur(12px)",
                            scale: stage === "peek" ? 1 : 0.86,
                        }}
                        transition={{ duration: 0.2 }}
                    >
                        {island ? (
                            // Compact island: a glyph either side of the camera.
                            <div
                                className="notch-island-row"
                                style={{
                                    gridTemplateColumns: `1fr ${closedSize.width}px 1fr`,
                                    width: closedSize.width + notchMetrics.islandPeekFlankWidth * 2,
                                }}
                            >
                                <span className="notch-mark" aria-hidden="true" />
                                <span />
                                <span className="notch-peek-label">FNDR</span>
                            </div>
                        ) : (
                            <>
                                <span className="notch-mark" aria-hidden="true" />
                                <span className="notch-peek-label">Ask FNDR</span>
                                <span className="notch-peek-hint">click</span>
                            </>
                        )}
                    </motion.div>

                    <motion.div
                        className="notch-open"
                        aria-hidden={stage !== "open"}
                        style={{
                            width: notchMetrics.openWidth,
                            paddingLeft: island
                                ? notchMetrics.islandContentInset
                                : notchMetrics.openContentInset + target.topRadius,
                            paddingRight: island
                                ? notchMetrics.islandContentInset
                                : notchMetrics.openContentInset + target.topRadius,
                            pointerEvents: stage === "open" ? "auto" : "none",
                        }}
                        animate={{
                            opacity: stage === "open" ? 1 : 0,
                            filter: stage === "open" ? "blur(0px)" : "blur(30px)",
                            scale: stage === "open" ? 1 : 0.4,
                        }}
                        transition={{ duration: 0.22 }}
                    >
                        <div
                            ref={contentRef}
                            className="notch-content"
                            style={island ? { paddingBottom: notchMetrics.islandContentBottomPadding } : undefined}
                        >
                            {island ? (
                                // The camera sits in the middle of this row, so
                                // nothing is drawn under it; the controls flank it.
                                <div
                                    className="notch-island-row notch-island-bar"
                                    style={{
                                        gridTemplateColumns: `1fr ${islandKeepOut(closedSize.width)}px 1fr`,
                                        height: closedSize.height,
                                    }}
                                >
                                    {operateEnabled ? (
                                        <SegmentedControl
                                            className="notch-mode-toggle"
                                            ariaLabel="Notch mode"
                                            value={mode}
                                            onChange={setMode}
                                            options={[
                                                { value: "ask", label: "Ask" },
                                                { value: "do", label: "Do" },
                                            ]}
                                        />
                                    ) : (
                                        <span className="notch-island-title">Ask FNDR</span>
                                    )}
                                    <span />
                                    <span className="notch-island-status">
                                        <span
                                            className={busy ? "notch-mark notch-mark-busy" : "notch-mark"}
                                            aria-hidden="true"
                                        />
                                        FNDR
                                    </span>
                                </div>
                            ) : null}
                            {operateEnabled && !island ? (
                                <SegmentedControl
                                    className="notch-mode-toggle"
                                    ariaLabel="Notch mode"
                                    value={mode}
                                    onChange={setMode}
                                    options={[
                                        { value: "ask", label: "Ask" },
                                        { value: "do", label: "Do" },
                                    ]}
                                />
                            ) : null}
                            {mode === "do" && operateEnabled ? (
                                <NotchOperator
                                    active={stage === "open"}
                                    interruptRef={doInterruptRef}
                                    request={handedRequest}
                                />
                            ) : (
                            <>
                            <VoiceBeam
                                processing={busy}
                                theme="dark"
                                active={stage === "open"}
                            >
                                <div className="notch-input-row">
                                    <span
                                        className={
                                            busy ? "notch-mark notch-mark-busy" : "notch-mark"
                                        }
                                        aria-hidden="true"
                                    />
                                    <input
                                        ref={inputRef}
                                        className="notch-input"
                                        value={query}
                                        placeholder={
                                            conversing ? "Ask a follow-up" : "Ask FNDR anything"
                                        }
                                        aria-label="Ask FNDR"
                                        spellCheck={false}
                                        onChange={(event) => setQuery(event.target.value)}
                                    />
                                    <button
                                        type="button"
                                        className={
                                            recording
                                                ? "notch-mic notch-mic-recording"
                                                : "notch-mic"
                                        }
                                        aria-label={recording ? "Stop and send" : "Speak to FNDR"}
                                        aria-pressed={recording}
                                        onClick={() => void toggleVoice()}
                                    >
                                        <svg viewBox="0 0 24 24" aria-hidden="true">
                                            <rect x="9" y="3" width="6" height="11" rx="3" />
                                            <path d="M5 11a7 7 0 0 0 14 0" />
                                            <path d="M12 18v3" />
                                        </svg>
                                    </button>
                                </div>
                            </VoiceBeam>

                            {voiceError ? (
                                <p
                                    className="notch-voice-error"
                                    role={voiceActivityTrace ? undefined : "status"}
                                >
                                    {voiceError}
                                </p>
                            ) : null}

                            {voiceActivityTrace ? (
                                <ActivityTrace
                                    trace={voiceActivityTrace}
                                    className="notch-voice-trace"
                                    showDetails={false}
                                />
                            ) : null}

                            {notchActivityTrace ? (
                                <ActivityTrace
                                    trace={notchActivityTrace}
                                    className="notch-activity-trace"
                                />
                            ) : null}

                            {conversing ? (
                                <div ref={threadRef} className="notch-thread">
                                    {turns.map((turn) => (
                                        <div key={turn.id} className="notch-turn">
                                            <p className="notch-question">{turn.question}</p>
                                            {turn.status === "thinking" ? (
                                                <p className="notch-thinking" role="status">
                                                    <ThinkingOrb
                                                        state="searching"
                                                        size={20}
                                                        theme="dark"
                                                    />
                                                    Reading your memory
                                                </p>
                                            ) : null}
                                            {turn.status === "answered" ? (
                                                <p className="notch-answer">{turn.answer}</p>
                                            ) : null}
                                            {turn.status === "failed" ? (
                                                <p className="notch-answer notch-answer-failed">
                                                    {turn.error}
                                                </p>
                                            ) : null}
                                            {turn.cards && turn.cards.length > 0 ? (
                                                <div className="notch-cites">
                                                    {turn.cards.map((card) => (
                                                        <button
                                                            key={card.id}
                                                            type="button"
                                                            className="notch-cite"
                                                            onClick={() => openMemory(card)}
                                                        >
                                                            {card.app_name} · {card.title}
                                                        </button>
                                                    ))}
                                                </div>
                                            ) : null}
                                        </div>
                                    ))}
                                </div>
                            ) : null}

                            {!conversing && results.length + files.hits.length > 0 ? (
                                <div className="notch-results" role="listbox">
                                    {results.map((card, index) => (
                                        <button
                                            key={card.id}
                                            type="button"
                                            role="option"
                                            aria-selected={index === selectedIndex}
                                            className={
                                                index === selectedIndex
                                                    ? "notch-row notch-row-selected"
                                                    : "notch-row"
                                            }
                                            onMouseEnter={() => setSelectedIndex(index)}
                                            onClick={() => openMemory(card)}
                                        >
                                            <span className="notch-row-title">{card.title}</span>
                                            <span className="notch-row-meta">{card.app_name}</span>
                                        </button>
                                    ))}
                                    {files.hits.map((hit, offset) => {
                                        const index = results.length + offset;
                                        const place = hitPlace(hit);
                                        return (
                                            <button
                                                key={`${hit.path}-${hit.segment_id}`}
                                                type="button"
                                                role="option"
                                                aria-selected={index === selectedIndex}
                                                className={
                                                    index === selectedIndex
                                                        ? "notch-row notch-row-selected"
                                                        : "notch-row"
                                                }
                                                onMouseEnter={() => setSelectedIndex(index)}
                                                onClick={() => openFile(hit)}
                                            >
                                                <span className="notch-row-title">
                                                    {fileName(hit.path)}
                                                    {place ? ` · ${place}` : ""}
                                                </span>
                                                <span className="notch-row-meta">
                                                    {kindLabel(hit.kind)} · {fileFolder(hit.path)}
                                                </span>
                                            </button>
                                        );
                                    })}
                                </div>
                            ) : null}

                            <p className="notch-footer">
                                <span>⏎ ask</span>
                                {!conversing && results.length + files.hits.length > 0 ? <span>↓ browse</span> : null}
                                <span>esc {conversing ? "clear" : "close"}</span>
                            </p>
                            </>
                            )}
                        </div>
                    </motion.div>
                </motion.div>
            </motion.div>
        </div>
    );
}
