import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { MeetingBrief } from "@/shared/ipc/tauri";
import { MeetingBriefCard, startsLabel } from "./MeetingBriefCard";

const ipc = vi.hoisted(() => ({
    nextMeetingBrief: vi.fn(),
    setCalendarMeetingPrep: vi.fn(),
    calendarMeetingPrepState: vi.fn(),
    openCalendarPrivacySettings: vi.fn(),
    resolveWorkSet: vi.fn(),
    listenPrivacyPolicyChanges: vi.fn(),
}));
vi.mock("@/shared/ipc/tauri", () => ipc);

const ready = (overrides: Partial<MeetingBrief> = {}): MeetingBrief => ({
    state: "ready",
    title: "FNDR demo walkthrough",
    startsAt: Date.now() + 10 * 60_000,
    strongMatch: true,
    thread: { key: "FNDR", title: "FNDR" },
    memories: [
        { id: "m1", title: "Voiceover script", appName: "Terminal", timestamp: Date.now() - 5 * 60_000, snippet: "Script for the demo" },
    ],
    ...overrides,
});

describe("MeetingBriefCard", () => {
    beforeEach(() => {
        vi.clearAllMocks();
        ipc.listenPrivacyPolicyChanges.mockResolvedValue(() => {});
    });
    afterEach(cleanup);

    it("labels how soon a meeting starts", () => {
        const now = 1_000_000_000;
        expect(startsLabel(now + 30_000, now)).toBe("Starting now");
        expect(startsLabel(now + 12 * 60_000, now)).toBe("In 12 min");
        expect(startsLabel(now + 90 * 60_000, now)).toBe("In 1 h 30 min");
        expect(startsLabel(now - 4 * 60_000, now)).toBe("Started 4 min ago");
    });

    it("shows the meeting and opens a related memory", async () => {
        ipc.nextMeetingBrief.mockResolvedValue(ready());
        const onOpenMemory = vi.fn();
        render(<MeetingBriefCard onOpenMemory={onOpenMemory} />);
        expect(await screen.findByRole("heading", { name: "FNDR demo walkthrough" })).toBeTruthy();
        fireEvent.click(screen.getByRole("button", { name: "Open memory: Voiceover script" }));
        expect(onOpenMemory).toHaveBeenCalledWith("m1");
    });

    it("says so when nothing relates to the meeting", async () => {
        ipc.nextMeetingBrief.mockResolvedValue(ready({ memories: [], thread: null, strongMatch: false }));
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        expect(await screen.findByText(/No related work found/)).toBeTruthy();
    });

    it("offers the switch when the calendar is off, and turns it on", async () => {
        ipc.nextMeetingBrief
            .mockResolvedValueOnce({ state: "off", title: null, startsAt: null, strongMatch: false, thread: null, memories: [] })
            .mockResolvedValue(ready());
        ipc.setCalendarMeetingPrep.mockResolvedValue({ enabled: true, status: "granted" });
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        fireEvent.click(await screen.findByRole("button", { name: "Turn on meeting prep" }));
        expect(ipc.setCalendarMeetingPrep).toHaveBeenCalledWith(true);
        await waitFor(() => expect(screen.getByRole("heading", { name: "FNDR demo walkthrough" })).toBeTruthy());
    });

    it.each(["not_determined", "granted", "denied", "restricted"] as const)("recovers calendar access for %s only after a click", async (status) => {
        ipc.nextMeetingBrief.mockResolvedValue({ state: "no_access", title: null, startsAt: null, strongMatch: false, thread: null, memories: [] });
        ipc.calendarMeetingPrepState.mockResolvedValue({ enabled: true, status });
        ipc.setCalendarMeetingPrep.mockResolvedValue({ enabled: true, status: "granted" });
        ipc.openCalendarPrivacySettings.mockResolvedValue(undefined);
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        const button = await screen.findByRole("button", { name: "Connect Calendar" });
        expect(ipc.calendarMeetingPrepState).not.toHaveBeenCalled();
        expect(ipc.setCalendarMeetingPrep).not.toHaveBeenCalled();
        fireEvent.click(button);
        await waitFor(() => expect(ipc.calendarMeetingPrepState).toHaveBeenCalledTimes(1));
        await waitFor(() => {
            expect(ipc.setCalendarMeetingPrep).toHaveBeenCalledTimes(status === "not_determined" ? 1 : 0);
            expect(ipc.openCalendarPrivacySettings).toHaveBeenCalledTimes(status === "denied" || status === "restricted" ? 1 : 0);
            if (status === "granted") expect(ipc.nextMeetingBrief).toHaveBeenCalledTimes(2);
        });
    });

    it("refreshes read-only on focus and never requests permission", async () => {
        ipc.nextMeetingBrief.mockResolvedValue({ state: "no_access", title: null, startsAt: null, strongMatch: false, thread: null, memories: [] });
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        await screen.findByRole("button", { name: "Connect Calendar" });
        fireEvent.focus(window);
        await waitFor(() => expect(ipc.nextMeetingBrief).toHaveBeenCalledTimes(2));
        expect(ipc.calendarMeetingPrepState).not.toHaveBeenCalled();
        expect(ipc.setCalendarMeetingPrep).not.toHaveBeenCalled();
    });

    it.each(["ready", "no_meeting", "off", "private"] as const)("does not reload %s on focus", async (state) => {
        ipc.nextMeetingBrief.mockResolvedValue(ready({ state }));
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        await waitFor(() => expect(ipc.nextMeetingBrief).toHaveBeenCalledTimes(1));
        await act(async () => {});
        fireEvent.focus(window);
        expect(ipc.nextMeetingBrief).toHaveBeenCalledTimes(1);
    });

    it("coalesces focus while a no-access refresh is pending and stops after access returns", async () => {
        let finish!: (value: MeetingBrief) => void;
        ipc.nextMeetingBrief.mockResolvedValueOnce(ready({ state: "no_access" }))
            .mockImplementationOnce(() => new Promise<MeetingBrief>((resolve) => { finish = resolve; }));
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        await screen.findByRole("button", { name: "Connect Calendar" });
        fireEvent.focus(window);
        fireEvent.focus(window);
        fireEvent.focus(window);
        expect(ipc.nextMeetingBrief).toHaveBeenCalledTimes(2);
        await act(async () => finish(ready()));
        await screen.findByRole("heading", { name: "FNDR demo walkthrough" });
        fireEvent.focus(window);
        expect(ipc.nextMeetingBrief).toHaveBeenCalledTimes(2);
    });

    it("prevents repeated recovery requests and shows failure", async () => {
        ipc.nextMeetingBrief.mockResolvedValue({ state: "no_access", title: null, startsAt: null, strongMatch: false, thread: null, memories: [] });
        let reject!: (error: Error) => void;
        ipc.calendarMeetingPrepState.mockImplementation(() => new Promise((_, fail) => { reject = fail; }));
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        const button = await screen.findByRole("button", { name: "Connect Calendar" });
        fireEvent.click(button);
        fireEvent.click(button);
        expect(ipc.calendarMeetingPrepState).toHaveBeenCalledTimes(1);
        reject(new Error("native failure"));
        expect(await screen.findByRole("alert")).toHaveTextContent("Calendar access couldn’t be checked");
    });

    it("labels scheduled context without implying attendance or confirmed project membership", async () => {
        ipc.nextMeetingBrief.mockResolvedValue(ready({
            window: { kind: "previous_scheduled_occurrence", fromMs: Date.now() - 86_400_000, throughMs: Date.now() },
            observationsAreHeuristic: true,
        }));
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        expect(await screen.findByText(/Since the previous scheduled occurrence/)).toBeTruthy();
        expect(screen.getByText(/Attendance isn’t assumed/)).toBeTruthy();
        expect(screen.getByText(/Potentially related observations/)).toBeTruthy();
    });

    it("shows attributed source status and opens its original memory", async () => {
        ipc.nextMeetingBrief.mockResolvedValue(ready({ memories: [
            { id: "m1", title: "Authentication migration", appName: "Editor", timestamp: Date.now() - 1000, snippet: "Authentication migration\nStatus: pending\nReview the rollout", sourceCategory: "pending", sourceLine: 2 },
            { id: "m2", title: "Authentication migration", appName: "Editor", timestamp: Date.now() - 500, snippet: "Status: complete", sourceCategory: "complete", sourceLine: 4 },
        ] }));
        const open = vi.fn();
        render(<MeetingBriefCard onOpenMemory={open} />);
        expect(await screen.findByText(/Source says pending/)).toBeTruthy();
        expect(screen.getByText(/Source says complete/)).toBeTruthy();
        expect(screen.getByText(/Current status is unclear/)).toBeTruthy();
        expect(screen.getByText(/Status: pending/)).toHaveTextContent("Review the rollout");
        expect(screen.getByText(/Status: pending/)).toHaveStyle({ whiteSpace: "pre-wrap" });
        fireEvent.click(screen.getAllByRole("button", { name: "Open memory: Authentication migration" })[1]);
        expect(open).toHaveBeenCalledWith("m2");
    });

    it("separates undated related context and opens its source", async () => {
        ipc.nextMeetingBrief.mockResolvedValue(ready({ memories: [
            { id: "dated", title: "Dated source", appName: "Editor", timestamp: Date.now() - 1000, snippet: "A dated observation", sourceCategory: "recorded" },
            { id: "merged", title: "Merged source", appName: "Editor", timestamp: null, snippet: "Authentication migration\nStatus: complete\nDo not deploy yet", sourceCategory: "recorded", sourceLine: 3, sourceSha256: "abc" },
        ] }));
        const open = vi.fn();
        render(<MeetingBriefCard onOpenMemory={open} />);
        expect(await screen.findByText("Related context — capture time unverified")).toBeTruthy();
        expect(screen.getByText(/Do not deploy yet/)).toBeTruthy();
        expect(screen.queryByText(/Source says complete/)).toBeNull();
        fireEvent.click(screen.getByRole("button", { name: "Open memory: Merged source" }));
        expect(open).toHaveBeenCalledWith("merged");
    });

    it("does not assign the dated window to undated-only context", async () => {
        ipc.nextMeetingBrief.mockResolvedValue(ready({
            window: { kind: "previous_scheduled_occurrence", fromMs: 1, throughMs: 2 },
            memories: [{ id: "merged", title: "Merged source", appName: "Editor", timestamp: null, snippet: "Authentication migration", sourceCategory: "recorded" }],
        }));
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        expect(await screen.findByText("Related context — capture time unverified")).toBeTruthy();
        expect(screen.queryByText(/Since the previous scheduled occurrence/)).toBeNull();
    });

    it("clears a displayed brief on privacy change and rejects an older in-flight result", async () => {
        let notify: (stamp: { session: string; generation: number }) => void = () => {};
        ipc.listenPrivacyPolicyChanges.mockImplementation(async (handler) => { notify = handler; return () => {}; });
        let finish: (brief: MeetingBrief) => void = () => {};
        ipc.nextMeetingBrief.mockResolvedValueOnce(ready({ policyStamp: { session: "one", generation: 0 } }))
            .mockImplementationOnce(() => new Promise<MeetingBrief>((resolve) => { finish = resolve; }))
            .mockResolvedValue(ready({ state: "private", memories: [], policyStamp: { session: "one", generation: 2 } }));
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        await screen.findByRole("heading", { name: "FNDR demo walkthrough" });
        await act(async () => notify({ session: "one", generation: 1 }));
        expect(screen.queryByRole("heading", { name: "FNDR demo walkthrough" })).toBeNull();
        await act(async () => notify({ session: "one", generation: 2 }));
        await act(async () => finish(ready({ title: "Stale private title", policyStamp: { session: "one", generation: 0 } })));
        expect(screen.queryByText("Stale private title")).toBeNull();
    });

    it("offers recovery after a failed brief without retaining old content", async () => {
        ipc.nextMeetingBrief.mockRejectedValueOnce(new Error("offline")).mockResolvedValue(ready());
        render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        expect(await screen.findByRole("alert")).toBeTruthy();
        fireEvent.click(screen.getByRole("button", { name: "Try meeting prep again" }));
        expect(await screen.findByRole("heading", { name: "FNDR demo walkthrough" })).toBeTruthy();
    });

    it("renders nothing without a meeting", async () => {
        ipc.nextMeetingBrief.mockResolvedValue({ state: "no_meeting", title: null, startsAt: null, strongMatch: false, thread: null, memories: [] });
        const { container } = render(<MeetingBriefCard onOpenMemory={vi.fn()} />);
        await waitFor(() => expect(ipc.nextMeetingBrief).toHaveBeenCalled());
        expect(container.firstChild).toBeNull();
    });
});
