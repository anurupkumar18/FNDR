import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";

const mocks = vi.hoisted(() => ({
    acknowledgeScreenGuideMicrophoneStopped: vi.fn(),
    askScreenGuide: vi.fn(),
    cancelScreenGuideTurn: vi.fn(),
    reportScreenGuideState: vi.fn(),
    finishScreenGuideVisual: vi.fn(),
    getScreenGuideCursorPosition: vi.fn(),
    getScreenGuideSettings: vi.fn(),
    getVoiceOutputSettings: vi.fn(),
    onScreenGuideState: vi.fn(),
    onScreenGuideShortcut: vi.fn(),
    onScreenGuideSubmit: vi.fn(),
    screenGuideMicrophoneStarted: vi.fn(),
    setScreenGuideOverlayReady: vi.fn(),
}));

const voice = vi.hoisted(() => ({
    start: vi.fn(),
    stop: vi.fn(),
    cancel: vi.fn(),
    callbacks: null as { onFinal?: (text: string) => void } | null,
}));

const speech = vi.hoisted(() => ({
    cancel: vi.fn(),
    configure: vi.fn(),
    speak: vi.fn(),
}));

vi.mock("@/shared/ipc/tauri", () => mocks);
vi.mock("@/shared/voice/useVoice", () => ({
    useVoice: vi.fn((options) => {
        voice.callbacks = options;
        return {
            state: { kind: "idle" }, level: 0, sessionId: null,
            surface: options.surface, mode: options.mode, isActive: false,
            start: voice.start, stop: voice.stop, cancel: voice.cancel, retry: voice.start,
        };
    }),
}));
vi.mock("@/shared/voice/speechRegistry", () => ({
    installOfflineVoices: vi.fn(),
    speechRegistry: speech,
}));

import { ScreenGuideOverlay } from "../ScreenGuideOverlay";

describe("ScreenGuideOverlay", () => {
    let shortcutHandler: ((payload: { action: "press" | "release" | "cancel"; generation: number }) => void) | null;
    let submitHandler: ((payload: { text: string; generation: number }) => void) | null;
    let stateHandler: ((payload: {
        phase: "idle" | "listening" | "transcribing" | "thinking" | "answer" | "error";
        message?: string | null; generation: number;
        activity_stage?: "verifying_target" | "reading_text"; target_app?: string | null;
    }) => void) | null;

    beforeEach(() => {
        shortcutHandler = null;
        submitHandler = null;
        stateHandler = null;
        for (const mock of Object.values(mocks)) mock.mockReset();
        voice.start.mockReset().mockResolvedValue(undefined);
        voice.stop.mockReset().mockResolvedValue(undefined);
        voice.cancel.mockReset().mockResolvedValue(undefined);
        voice.callbacks = null;
        speech.cancel.mockReset();
        speech.configure.mockReset();
        speech.speak.mockReset().mockResolvedValue({ spoken: true, provider: "local_neural" });
        mocks.getScreenGuideSettings.mockResolvedValue({ enabled: true, shortcut: "Control+Alt+Space", speak_responses: true, show_cursor: true });
        mocks.getScreenGuideCursorPosition.mockResolvedValue({ x: 40, y: 50 });
        mocks.getVoiceOutputSettings.mockResolvedValue({
            provider: "local_neural",
            system_voice: "",
            neural_voice: "af_bella",
            rate: 1,
        });
        mocks.onScreenGuideShortcut.mockImplementation(async (handler) => { shortcutHandler = handler; return vi.fn(); });
        mocks.onScreenGuideSubmit.mockImplementation(async (handler) => { submitHandler = handler; return vi.fn(); });
        mocks.onScreenGuideState.mockImplementation(async (handler) => { stateHandler = handler; return vi.fn(); });
        mocks.askScreenGuide.mockResolvedValue({ answer: "Use Save.", point_cue: null });
        mocks.finishScreenGuideVisual.mockResolvedValue(true);
        mocks.screenGuideMicrophoneStarted.mockResolvedValue(undefined);
        mocks.acknowledgeScreenGuideMicrophoneStopped.mockResolvedValue(true);
        mocks.setScreenGuideOverlayReady.mockResolvedValue(undefined);
        mocks.cancelScreenGuideTurn.mockResolvedValue(undefined);
        mocks.reportScreenGuideState.mockResolvedValue(undefined);
    });

    afterEach(() => cleanup());

    async function mount() {
        const result = render(<ScreenGuideOverlay />);
        await waitFor(() => expect(shortcutHandler).not.toBeNull());
        return result;
    }

    it("marks the hidden overlay ready only after its native listeners mount", async () => {
        const { unmount } = await mount();
        await waitFor(() => expect(mocks.setScreenGuideOverlayReady).toHaveBeenCalledWith(true));
        expect(mocks.onScreenGuideShortcut).toHaveBeenCalledTimes(1);
        expect(mocks.onScreenGuideSubmit).toHaveBeenCalledTimes(1);
        expect(mocks.onScreenGuideState).toHaveBeenCalledTimes(1);
        unmount();
        await waitFor(() => expect(mocks.setScreenGuideOverlayReady).toHaveBeenCalledWith(false));
    });

    it("starts the shared push-to-talk session after a shortcut press", async () => {
        await mount();
        voice.cancel.mockClear();
        act(() => shortcutHandler?.({ action: "press", generation: 1 }));
        await waitFor(() => expect(voice.start).toHaveBeenCalledTimes(1));
        await waitFor(() => expect(mocks.screenGuideMicrophoneStarted).toHaveBeenCalledWith(1));
        expect(screen.getByText("Listening…")).toBeInTheDocument();
    });

    it("stops the shared session and preserves the native overlay acknowledgement", async () => {
        await mount();
        act(() => shortcutHandler?.({ action: "press", generation: 1 }));
        await waitFor(() => expect(voice.start).toHaveBeenCalledTimes(1));
        act(() => shortcutHandler?.({ action: "release", generation: 1 }));
        await waitFor(() => expect(voice.stop).toHaveBeenCalledTimes(1));
        expect(mocks.acknowledgeScreenGuideMicrophoneStopped).toHaveBeenCalledWith(1);
        expect(screen.getByText("Transcribing on this Mac…")).toBeInTheDocument();
    });

    it("routes a shared final transcript into the existing Screen Guide question flow", async () => {
        await mount();
        act(() => shortcutHandler?.({ action: "press", generation: 7 }));
        await waitFor(() => expect(voice.start).toHaveBeenCalledTimes(1));
        act(() => shortcutHandler?.({ action: "release", generation: 7 }));
        act(() => voice.callbacks?.onFinal?.("Where is Save?"));
        await waitFor(() => expect(mocks.askScreenGuide).toHaveBeenCalledWith("Where is Save?", 7, []));
        expect(await screen.findByText("Use Save.")).toBeInTheDocument();
        expect(mocks.acknowledgeScreenGuideMicrophoneStopped).toHaveBeenCalledWith(7);
    });

    it("speaks a completed answer through the selected shared voice provider", async () => {
        await mount();
        await waitFor(() => expect(speech.configure).toHaveBeenCalledWith({
            preferred: "local_neural",
            voice: undefined,
            rate: 1,
        }));

        act(() => submitHandler?.({ text: "Where is Save?", generation: 12 }));

        await waitFor(() => expect(speech.speak).toHaveBeenCalledWith("Use Save."));
    });

    it("interrupts a spoken answer when a newer Screen Guide request begins", async () => {
        await mount();
        act(() => submitHandler?.({ text: "Where is Save?", generation: 12 }));
        await waitFor(() => expect(speech.speak).toHaveBeenCalledWith("Use Save."));
        speech.cancel.mockClear();

        act(() => shortcutHandler?.({ action: "press", generation: 13 }));

        await waitFor(() => expect(speech.cancel).toHaveBeenCalledTimes(1));
    });

    it("cancels a shared session without allowing a late transcript to ask a question", async () => {
        await mount();
        act(() => shortcutHandler?.({ action: "press", generation: 1 }));
        await waitFor(() => expect(voice.start).toHaveBeenCalledTimes(1));
        voice.cancel.mockClear();
        act(() => shortcutHandler?.({ action: "cancel", generation: 1 }));
        act(() => voice.callbacks?.onFinal?.("Where is Save?"));
        await waitFor(() => expect(voice.cancel).toHaveBeenCalledTimes(1));
        expect(mocks.askScreenGuide).not.toHaveBeenCalled();
        expect(mocks.acknowledgeScreenGuideMicrophoneStopped).toHaveBeenCalledWith(1);
    });

    it("lets a newer shortcut press supersede the active shared session", async () => {
        await mount();
        act(() => shortcutHandler?.({ action: "press", generation: 1 }));
        await waitFor(() => expect(voice.start).toHaveBeenCalledTimes(1));
        voice.cancel.mockClear();
        act(() => shortcutHandler?.({ action: "press", generation: 2 }));
        await waitFor(() => expect(voice.cancel).toHaveBeenCalledTimes(1));
        await waitFor(() => expect(voice.start).toHaveBeenCalledTimes(2));
        expect(mocks.acknowledgeScreenGuideMicrophoneStopped).toHaveBeenCalledWith(1);
    });

    it("does not start voice when Screen Guide is turned off", async () => {
        mocks.getScreenGuideSettings.mockResolvedValue({ enabled: false, shortcut: "Control+Alt+Space", speak_responses: true, show_cursor: true });
        await mount();
        act(() => shortcutHandler?.({ action: "press", generation: 41 }));
        expect(await screen.findByRole("alert")).toHaveTextContent("Screen Guide is turned off.");
        expect(voice.start).not.toHaveBeenCalled();
        expect(mocks.acknowledgeScreenGuideMicrophoneStopped).toHaveBeenCalledWith(41);
    });

    it("keeps typed questions and backend activity behavior intact", async () => {
        let rejectAsk: ((reason: Error) => void) | null = null;
        mocks.askScreenGuide.mockReturnValue(new Promise((_, reject) => { rejectAsk = reject; }));
        await mount();
        act(() => submitHandler?.({ text: "private question text", generation: 9 }));
        act(() => stateHandler?.({ phase: "thinking", message: "Verifying the target window: Google Chrome…", generation: 9, activity_stage: "verifying_target", target_app: "Google Chrome" }));
        expect(screen.getByText("Verifying the target window")).toBeInTheDocument();
        expect(screen.queryByText("private question text")).not.toBeInTheDocument();
        await act(async () => { rejectAsk?.(new Error("macOS did not finish exposing its active window")); await Promise.resolve(); });
        expect(await screen.findByRole("alert")).toHaveTextContent("macOS did not finish exposing its active window");
    });

    it("auto-hides only the completed visual turn", async () => {
        vi.useFakeTimers();
        try {
            render(<ScreenGuideOverlay />);
            await act(async () => { await vi.runAllTicks(); });
            act(() => submitHandler?.({ text: "Where is Save?", generation: 1 }));
            await act(async () => { await vi.runAllTicks(); });
            await act(async () => { await vi.advanceTimersByTimeAsync(9_000); });
            expect(mocks.finishScreenGuideVisual).toHaveBeenCalledWith(1);
        } finally {
            vi.useRealTimers();
        }
    });
});
