import { useCallback, useEffect, useReducer, useRef, useState } from "react";
import {
    type ScreenGuideCursorPosition,
    type ScreenGuideSettings,
    acknowledgeScreenGuideMicrophoneStopped,
    askScreenGuide,
    cancelScreenGuideTurn,
    finishScreenGuideVisual,
    getScreenGuideCursorPosition,
    getScreenGuideSettings,
    getVoiceOutputSettings,
    onScreenGuideState,
    onScreenGuideShortcut,
    onScreenGuideSubmit,
    reportScreenGuideState,
    screenGuideMicrophoneStarted,
    setScreenGuideOverlayReady,
} from "@/shared/ipc/tauri";
import { useVoice } from "@/shared/voice/useVoice";
import type { SpeechProviderId } from "@/shared/voice/speechProvider";
import { installOfflineVoices, speechRegistry } from "@/shared/voice/speechRegistry";
import { ActivityTrace } from "@/shared/components/ActivityTrace";
import {
    finishScreenGuideActivity,
    recordScreenGuideActivity,
    recordScreenGuideFrontendActivity,
    initialScreenGuideState,
    screenGuideReducer,
    screenGuideErrorMessage,
    toScreenGuideHistory,
} from "./screenGuideState";
import type { ActivityTraceSnapshot } from "@/shared/activity/activityTrace";
import "./ScreenGuideOverlay.css";

const MIN_ANSWER_VISIBLE_MS = 9_000;
const MAX_ANSWER_VISIBLE_MS = 20_000;
const READING_MS_PER_WORD = 300;
const ERROR_VISIBLE_MS = 3_500;
const MAX_RECORDING_MS = 60_000;
const VISUAL_FINISH_ATTEMPTS = 3;
const VISUAL_FINISH_RETRY_MS = 150;
// Covers a screenshot plus local VLM and LLM inference, which can genuinely
// take a while on an 8 GB Mac under memory pressure.
const ASK_TIMEOUT_MS = 45_000;

/** Races `promise` against `timeoutMs`. On timeout, tells the backend to give
 *  up on `generation` (a harmless no-op if it already finished) and rejects
 *  with a message the existing error UI already knows how to show, instead
 *  of leaving the caller awaiting a call that may never settle. */
function withScreenGuideTimeout<T>(
    promise: Promise<T>,
    timeoutMs: number,
    generation: number,
    timeoutMessage: string,
): Promise<T> {
    return new Promise<T>((resolve, reject) => {
        const timer = setTimeout(() => {
            void cancelScreenGuideTurn(generation).catch(() => undefined);
            reject(new Error(timeoutMessage));
        }, timeoutMs);
        promise.then(
            (value) => {
                clearTimeout(timer);
                resolve(value);
            },
            (reason: unknown) => {
                clearTimeout(timer);
                reject(reason);
            },
        );
    });
}

function answerVisibleMs(answer: string): number {
    const wordCount = answer.trim().split(/\s+/u).filter(Boolean).length;
    return Math.max(
        MIN_ANSWER_VISIBLE_MS,
        Math.min(MAX_ANSWER_VISIBLE_MS, wordCount * READING_MS_PER_WORD),
    );
}

export function ScreenGuideOverlay() {
    const [state, dispatch] = useReducer(screenGuideReducer, initialScreenGuideState);
    const [activityTrace, setActivityTrace] = useState<ActivityTraceSnapshot | null>(null);
    const [cursorOrigin, setCursorOrigin] = useState<ScreenGuideCursorPosition | null>(null);
    const stateRef = useRef(state);
    const settingsRef = useRef<ScreenGuideSettings | null>(null);
    const pressActiveRef = useRef(false);
    const cursorAtPressRef = useRef<ScreenGuideCursorPosition | null>(null);
    const dismissTimerRef = useRef<number | null>(null);
    const recordingTimerRef = useRef<number | null>(null);
    const voiceGenerationRef = useRef<number | null>(null);
    const voiceStartGenerationRef = useRef<number | null>(null);
    const requestIdRef = useRef(0);
    const interactionEpochRef = useRef(0);
    const mountedRef = useRef(true);
    stateRef.current = state;

    const clearDismissTimer = useCallback(() => {
        if (dismissTimerRef.current !== null) {
            window.clearTimeout(dismissTimerRef.current);
            dismissTimerRef.current = null;
        }
    }, []);

    const prepareVoiceOutput = useCallback(async () => {
        installOfflineVoices(speechRegistry);
        try {
            const settings = await getVoiceOutputSettings();
            speechRegistry.configure({
                preferred: settings.provider === "auto"
                    ? "auto"
                    : settings.provider as SpeechProviderId,
                voice: settings.system_voice || undefined,
                rate: settings.rate,
            });
        } catch {
            // The registry still has its saved/default voice as a safe fallback.
        }
    }, []);

    const clearRecordingTimer = useCallback(() => {
        if (recordingTimerRef.current !== null) {
            window.clearTimeout(recordingTimerRef.current);
            recordingTimerRef.current = null;
        }
    }, []);

    const acknowledgeStopped = useCallback((generation: number) => {
        void acknowledgeScreenGuideMicrophoneStopped(generation).catch(() => undefined);
    }, []);

    const finishVisual = useCallback(async (requestId: number): Promise<boolean> => {
        for (let attempt = 0; attempt < VISUAL_FINISH_ATTEMPTS; attempt += 1) {
            if (!mountedRef.current || requestId !== requestIdRef.current) return false;
            try {
                if (await finishScreenGuideVisual(requestId)) return true;
            } catch {
                // A transient native window error is retried below.
            }
            if (attempt === VISUAL_FINISH_ATTEMPTS - 1) return false;
            await new Promise<void>((resolve) => {
                window.setTimeout(resolve, VISUAL_FINISH_RETRY_MS);
            });
        }
        return false;
    }, []);

    const hideAfter = useCallback((delayMs: number, requestId: number) => {
        clearDismissTimer();
        dismissTimerRef.current = window.setTimeout(() => {
            dismissTimerRef.current = null;
            if (requestId !== requestIdRef.current) return;
            void finishVisual(requestId).then((finished) => {
                if (!finished || !mountedRef.current || requestId !== requestIdRef.current) return;
                dispatch({ type: "idle" });
                setCursorOrigin(null);
            });
        }, delayMs);
    }, [clearDismissTimer, finishVisual]);

    const fail = useCallback((message: string) => {
        if (!mountedRef.current) return;
        dispatch({ type: "failed", message });
        hideAfter(ERROR_VISIBLE_MS, requestIdRef.current);
    }, [hideAfter]);

    const refreshSettings = useCallback(async () => {
        try {
            const settings = await getScreenGuideSettings();
            settingsRef.current = settings;
            return settings;
        } catch {
            return settingsRef.current;
        }
    }, []);

    const askQuestion = useCallback(async (
        rawQuestion: string,
        requestId: number,
        preferredCursor: ScreenGuideCursorPosition | null = null,
        interactionEpoch = interactionEpochRef.current,
    ) => {
        if (
            requestId !== requestIdRef.current ||
            interactionEpoch !== interactionEpochRef.current
        ) return;
        const question = rawQuestion.trim();
        if (!question) {
            fail("I didn’t catch a question. Try again.");
            return;
        }

        clearDismissTimer();
        dispatch({ type: "thinking", question });

        const settings = await refreshSettings();
        if (
            requestId !== requestIdRef.current ||
            interactionEpoch !== interactionEpochRef.current
        ) return;
        if (settings && !settings.enabled) {
            fail("Screen Guide is turned off.");
            return;
        }

        const cursorPromise = settings?.show_cursor
            ? preferredCursor
                ? Promise.resolve(preferredCursor)
                : getScreenGuideCursorPosition().catch(() => null)
            : Promise.resolve(null);

        try {
            const [response, origin] = await withScreenGuideTimeout(
                Promise.all([
                    askScreenGuide(
                        question,
                        requestId,
                        toScreenGuideHistory(stateRef.current.exchanges),
                    ),
                    cursorPromise,
                ]),
                ASK_TIMEOUT_MS,
                requestId,
                "Screen Guide took too long to answer and was cancelled. Try again.",
            );
            if (
                !mountedRef.current ||
                requestId !== requestIdRef.current ||
                interactionEpoch !== interactionEpochRef.current
            ) return;
            setCursorOrigin(origin);
            dispatch({ type: "answered", question, response });
            if (settings?.speak_responses) {
                void prepareVoiceOutput().then(() => {
                    if (
                        !mountedRef.current ||
                        requestId !== requestIdRef.current ||
                        interactionEpoch !== interactionEpochRef.current
                    ) return;
                    void speechRegistry.speak(response.answer);
                });
            }
            hideAfter(answerVisibleMs(response.answer), requestId);
        } catch (reason) {
            if (
                requestId === requestIdRef.current &&
                interactionEpoch === interactionEpochRef.current
            ) {
                fail(screenGuideErrorMessage(reason, "Screen Guide could not answer that."));
            }
        }
    }, [clearDismissTimer, fail, hideAfter, prepareVoiceOutput, refreshSettings]);

    const onVoiceFinal = useCallback((text: string) => {
        const requestId = voiceGenerationRef.current;
        if (requestId === null || requestId !== requestIdRef.current) return;
        const interactionEpoch = interactionEpochRef.current;
        voiceGenerationRef.current = null;
        pressActiveRef.current = false;
        clearRecordingTimer();
        acknowledgeStopped(requestId);
        setActivityTrace((current) => recordScreenGuideFrontendActivity(current, {
            stage: "voice_recording",
            generation: requestId,
            status: "completed",
            atMs: Date.now(),
        }));
        setActivityTrace((current) => recordScreenGuideFrontendActivity(current, {
            stage: "voice_transcription",
            generation: requestId,
            status: "completed",
            atMs: Date.now(),
        }));
        void askQuestion(text, requestId, cursorAtPressRef.current, interactionEpoch);
    }, [acknowledgeStopped, askQuestion, clearRecordingTimer]);

    const {
        start: startVoice,
        stop: stopVoice,
        cancel: cancelVoice,
        state: voiceState,
    } = useVoice({
        surface: "screen_guide",
        mode: "push_to_talk",
        onFinal: onVoiceFinal,
    });

    const beginRecording = useCallback(async (requestId: number, interactionEpoch: number) => {
        if (pressActiveRef.current || voiceStartGenerationRef.current !== null) return;
        pressActiveRef.current = true;
        clearDismissTimer();
        dispatch({ type: "listening" });

        const settings = await refreshSettings();
        if (requestId !== requestIdRef.current || interactionEpoch !== interactionEpochRef.current) return;
        if (settings && !settings.enabled) {
            pressActiveRef.current = false;
            acknowledgeStopped(requestId);
            fail("Screen Guide is turned off.");
            return;
        }

        cursorAtPressRef.current = null;
        if (settings?.show_cursor) {
            void getScreenGuideCursorPosition()
                .then((position) => {
                    if (
                        requestId === requestIdRef.current &&
                        interactionEpoch === interactionEpochRef.current
                    ) cursorAtPressRef.current = position;
                })
                .catch(() => undefined);
        }

        setActivityTrace((current) => recordScreenGuideFrontendActivity(current, {
            stage: "microphone_access",
            generation: requestId,
            status: "running",
            atMs: Date.now(),
        }));
        voiceStartGenerationRef.current = requestId;
        await startVoice();
        if (voiceStartGenerationRef.current === requestId) voiceStartGenerationRef.current = null;
        if (
            !mountedRef.current ||
            requestId !== requestIdRef.current ||
            interactionEpoch !== interactionEpochRef.current
        ) {
            void cancelVoice();
            return;
        }
        voiceGenerationRef.current = requestId;
        if (!pressActiveRef.current) {
            void stopVoice();
            acknowledgeStopped(requestId);
            return;
        }
        setActivityTrace((current) => recordScreenGuideFrontendActivity(current, {
            stage: "microphone_access",
            generation: requestId,
            status: "completed",
            atMs: Date.now(),
        }));
        setActivityTrace((current) => recordScreenGuideFrontendActivity(current, {
            stage: "voice_recording",
            generation: requestId,
            status: "running",
            atMs: Date.now(),
        }));
        try {
            await screenGuideMicrophoneStarted(requestId);
        } catch {
            voiceGenerationRef.current = null;
            pressActiveRef.current = false;
            void cancelVoice();
            acknowledgeStopped(requestId);
            fail("Microphone recording was cancelled for safety.");
            return;
        }
        if (!pressActiveRef.current || requestId !== requestIdRef.current) return;
        recordingTimerRef.current = window.setTimeout(() => {
            recordingTimerRef.current = null;
            pressActiveRef.current = false;
            void stopVoice();
            acknowledgeStopped(requestId);
        }, MAX_RECORDING_MS);
    }, [acknowledgeStopped, cancelVoice, clearDismissTimer, fail, refreshSettings, startVoice, stopVoice]);

    const endRecording = useCallback((generation: number) => {
        pressActiveRef.current = false;
        clearRecordingTimer();
        if (voiceGenerationRef.current === generation) {
            dispatch({ type: "transcribing" });
            setActivityTrace((current) => recordScreenGuideFrontendActivity(current, {
                stage: "voice_transcription",
                generation,
                status: "running",
                atMs: Date.now(),
            }));
            void stopVoice();
            acknowledgeStopped(generation);
        }
    }, [acknowledgeStopped, clearRecordingTimer, stopVoice]);

    const cancelInteraction = useCallback(async (
        nextRequestId: number | null = null,
        stoppedGeneration: number | null = null,
    ) => {
        interactionEpochRef.current += 1;
        requestIdRef.current = nextRequestId ?? -1;
        cursorAtPressRef.current = null;
        pressActiveRef.current = false;
        voiceGenerationRef.current = null;
        clearDismissTimer();
        clearRecordingTimer();
        speechRegistry.cancel();
        await cancelVoice();
        if (stoppedGeneration !== null) acknowledgeStopped(stoppedGeneration);
        if (mountedRef.current) {
            dispatch({ type: "idle" });
            setActivityTrace(null);
            setCursorOrigin(null);
        }
    }, [acknowledgeStopped, cancelVoice, clearDismissTimer, clearRecordingTimer]);

    useEffect(() => {
        mountedRef.current = true;
        void refreshSettings();
        void prepareVoiceOutput();
        return () => {
            mountedRef.current = false;
            speechRegistry.cancel();
        };
    }, [prepareVoiceOutput, refreshSettings]);

    useEffect(() => {
        if (voiceState.kind !== "error" && voiceState.kind !== "unavailable") return;
        const requestId = voiceGenerationRef.current ?? voiceStartGenerationRef.current;
        if (requestId === null || requestId !== requestIdRef.current) return;
        voiceGenerationRef.current = null;
        voiceStartGenerationRef.current = null;
        pressActiveRef.current = false;
        clearRecordingTimer();
        acknowledgeStopped(requestId);
        fail(voiceState.message);
    }, [acknowledgeStopped, clearRecordingTimer, fail, voiceState]);

    useEffect(() => {
        let active = true;
        const disposers: Array<() => void> = [];
        let readyAttempt: Promise<void> | null = null;

        void (async () => {
            try {
                const disposeShortcut = await onScreenGuideShortcut(({ action, generation }) => {
                    if (!active) return;
                    switch (action) {
                        case "press":
                            if (generation <= requestIdRef.current) return;
                            void cancelInteraction(
                                generation,
                                requestIdRef.current > 0 ? requestIdRef.current : null,
                            ).then(() => beginRecording(generation, interactionEpochRef.current));
                            break;
                        case "release":
                            if (generation === requestIdRef.current) endRecording(generation);
                            break;
                        case "cancel":
                            if (generation >= requestIdRef.current) {
                                cancelInteraction(generation, generation);
                            }
                            break;
                    }
                });
                if (!active) {
                    disposeShortcut();
                    return;
                }
                disposers.push(disposeShortcut);

                const disposeSubmit = await onScreenGuideSubmit(({ text, generation }) => {
                    if (active && generation > requestIdRef.current) {
                        cancelInteraction(generation, generation);
                        void askQuestion(text, generation, null, interactionEpochRef.current);
                    }
                });
                if (!active) {
                    disposeSubmit();
                    return;
                }
                disposers.push(disposeSubmit);

                const disposeState = await onScreenGuideState((nextStatus) => {
                    if (!active || nextStatus.generation !== requestIdRef.current) return;
                    const activityStage = nextStatus.activity_stage;
                    if (activityStage) {
                        setActivityTrace((current) => recordScreenGuideActivity(current, {
                            stage: activityStage,
                            targetApp: nextStatus.target_app?.trim() || null,
                            generation: nextStatus.generation,
                            atMs: Date.now(),
                        }));
                    } else if (nextStatus.phase === "idle") {
                        setActivityTrace(null);
                    } else if (nextStatus.phase === "error") {
                        setActivityTrace((current) =>
                            finishScreenGuideActivity(current, "failed", Date.now()));
                    } else if (nextStatus.phase === "answer") {
                        setActivityTrace((current) =>
                            finishScreenGuideActivity(current, "completed", Date.now()));
                    }
                });
                if (!active) {
                    disposeState();
                    return;
                }
                disposers.push(disposeState);
                readyAttempt = setScreenGuideOverlayReady(true);
                await readyAttempt;
            } catch {
                if (active) {
                    void setScreenGuideOverlayReady(false).catch(() => undefined);
                }
            }
        })();

        return () => {
            active = false;
            cancelInteraction();
            for (const dispose of disposers) dispose();
            const markNotReady = readyAttempt
                ? readyAttempt.catch(() => undefined).then(() => setScreenGuideOverlayReady(false))
                : setScreenGuideOverlayReady(false);
            void markNotReady.catch(() => undefined);
        };
    }, [askQuestion, beginRecording, cancelInteraction, endRecording]);

    useEffect(() => {
        const message = state.phase === "answer" ? "Answer ready" : state.message;
        void reportScreenGuideState({
            phase: state.phase,
            message,
            generation: requestIdRef.current,
        }).catch(() => undefined);
    }, [state.message, state.phase]);

    useEffect(() => {
        if (state.phase === "error") {
            setActivityTrace((current) =>
                finishScreenGuideActivity(current, "failed", Date.now()));
        } else if (state.phase === "answer") {
            setActivityTrace((current) =>
                finishScreenGuideActivity(current, "completed", Date.now()));
        }
    }, [state.phase]);

    if (state.phase === "idle") return null;

    const cue = state.pointCue;
    const target = cue
        ? {
              x: cue.x * window.innerWidth,
              y: cue.y * window.innerHeight,
              labelOnLeft: cue.x >= 0.7,
              labelAbove: cue.y >= 0.78,
          }
        : null;

    return (
        <div className={`sg-overlay sg-overlay--${state.phase}`} aria-atomic="true">
            <div className="sg-overlay-card">
                {state.phase === "listening" && (
                    <span className="sg-overlay-wave" aria-hidden="true">
                        <i /><i /><i /><i />
                    </span>
                )}
                {(state.phase === "transcribing" || state.phase === "thinking") && (
                    <span className="sg-overlay-spinner" aria-hidden="true" />
                )}
                <div className="sg-overlay-copy">
                    <span className="sg-overlay-eyebrow">Screen Guide</span>
                    {activityTrace && (
                        <ActivityTrace
                            trace={activityTrace}
                            className="sg-overlay-activity"
                            announce={state.phase !== "answer" && state.phase !== "error"}
                            showDetails={false}
                        />
                    )}
                    {state.phase === "answer" ? (
                        <p role="status" aria-live="polite">{state.answer}</p>
                    ) : activityTrace && state.phase === "thinking" ? (
                        <small className="sg-overlay-detail">
                            Observable system stage only; prompt and screen contents stay hidden.
                        </small>
                    ) : (
                        <strong
                            role={state.phase === "error" ? "alert" : activityTrace ? undefined : "status"}
                            aria-live={state.phase === "error" ? "assertive" : activityTrace ? undefined : "polite"}
                        >
                            {state.message}
                        </strong>
                    )}
                </div>
            </div>

            {target && (
                <div
                    className={`sg-guidance-cursor${target.labelOnLeft ? " is-right-edge" : ""}${target.labelAbove ? " is-bottom-edge" : ""}`}
                    data-label-placement={`${target.labelOnLeft ? "left" : "right"}-${target.labelAbove ? "above" : "below"}`}
                    aria-hidden="true"
                    style={{
                        left: target.x,
                        top: target.y,
                        "--sg-cursor-from-x": `${(cursorOrigin?.x ?? target.x) - target.x}px`,
                        "--sg-cursor-from-y": `${(cursorOrigin?.y ?? target.y) - target.y}px`,
                    } as React.CSSProperties}
                >
                    <span className="sg-guidance-triangle" />
                    {cue?.label && <span className="sg-guidance-label">{cue.label}</span>}
                </div>
            )}
        </div>
    );
}
