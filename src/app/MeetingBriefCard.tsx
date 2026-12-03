import { useCallback, useEffect, useRef, useState } from "react";
import {
    calendarMeetingPrepState,
    nextMeetingBrief,
    listenPrivacyPolicyChanges,
    type PrivacyPolicyStamp,
    openCalendarPrivacySettings,
    resolveWorkSet,
    setCalendarMeetingPrep,
    type MeetingBrief,
} from "@/shared/ipc/tauri";
import { pickSet } from "./homeWorkSet";
import { WorkSetOpener, type WorkSetLoad } from "./WorkSetOpener";
import "./MeetingBriefCard.css";

interface MeetingBriefCardProps {
    onOpenMemory: (memoryId: string) => void;
}

const REFRESH_MS = 5 * 60_000;
const TICK_MS = 30_000;

/** How soon the meeting starts, in the words a person would use. */
export function startsLabel(startsAt: number, now: number): string {
    const diff = startsAt - now;
    if (Math.abs(diff) < 60_000) return "Starting now";
    if (diff < 0) return `Started ${Math.round(-diff / 60_000)} min ago`;
    const minutes = Math.round(diff / 60_000);
    if (minutes < 60) return `In ${minutes} min`;
    const hours = Math.floor(minutes / 60);
    const rest = minutes % 60;
    return rest === 0 ? `In ${hours} h` : `In ${hours} h ${rest} min`;
}

function clock(ms: number): string {
    return new Date(ms).toLocaleTimeString("en-US", { hour: "numeric", minute: "2-digit" });
}

function age(ms: number, now: number): string {
    const minutes = Math.max(0, Math.round((now - ms) / 60_000));
    if (minutes < 1) return "just now";
    if (minutes < 60) return `${minutes}m ago`;
    const hours = Math.floor(minutes / 60);
    return hours < 24 ? `${hours}h ago` : `${Math.floor(hours / 24)}d ago`;
}

/**
 * Home's briefing for the next calendar meeting: when it starts and the
 * memories FNDR holds that bear on it, ready to open. Everything is read on
 * this Mac; with the calendar switch off it offers the switch, and with no
 * meeting in the next day it stays out of the way.
 */
export function MeetingBriefCard({ onOpenMemory }: MeetingBriefCardProps) {
    const request = useRef(0);
    const actionInProgress = useRef(false);
    const activeLoads = useRef(0);
    const acceptedState = useRef<MeetingBrief["state"] | null>(null);
    const policy = useRef<PrivacyPolicyStamp | undefined>(undefined);
    const [brief, setBrief] = useState<MeetingBrief | null>(null);
    const [now, setNow] = useState(() => Date.now());
    const [busy, setBusy] = useState(false);
    const [error, setError] = useState<string | null>(null);

    const load = useCallback(async () => {
        const id = ++request.current;
        activeLoads.current += 1;
        try {
            const next = await nextMeetingBrief();
            if (id !== request.current) return;
            if (next.policyStamp && policy.current && (
                next.policyStamp.session !== policy.current.session ||
                next.policyStamp.generation !== policy.current.generation
            )) return;
            if (next.policyStamp) policy.current = next.policyStamp;
            acceptedState.current = next.state;
            setBrief(next);
            setError(null);
        } catch {
            if (id !== request.current) return;
            acceptedState.current = null;
            setBrief(null);
            setError("The meeting brief couldn’t be loaded.");
        } finally {
            activeLoads.current -= 1;
        }
    }, []);

    useEffect(() => {
        let disposed = false;
        let unlisten: (() => void) | undefined;
        let refresh: number | undefined;
        void listenPrivacyPolicyChanges((stamp) => {
            if (disposed) return;
            const previous = policy.current;
            if (previous?.session === stamp.session && previous.generation >= stamp.generation) return;
            policy.current = stamp;
            ++request.current;
            acceptedState.current = null;
            setBrief(null);
            setError(null);
            void load();
        }).then((dispose) => {
            if (disposed) { dispose(); return; }
            unlisten = dispose;
            void load();
            refresh = window.setInterval(() => void load(), REFRESH_MS);
        }).catch(() => {
            if (!disposed) setError("The meeting brief couldn’t be loaded.");
        });
        const onFocus = () => {
            if (acceptedState.current === "no_access" && activeLoads.current === 0 && !actionInProgress.current) void load();
        };
        window.addEventListener("focus", onFocus);
        const tick = window.setInterval(() => setNow(Date.now()), TICK_MS);
        return () => {
            disposed = true;
            ++request.current;
            unlisten?.();
            window.removeEventListener("focus", onFocus);
            window.clearInterval(refresh);
            window.clearInterval(tick);
        };
    }, [load]);

    const recoverAccess = async (off: boolean) => {
        if (actionInProgress.current) return;
        actionInProgress.current = true;
        setBusy(true);
        setError(null);
        try {
            const state = off ? null : await calendarMeetingPrepState();
            if (off || state?.status === "not_determined") {
                const next = await setCalendarMeetingPrep(true);
                await load();
                if (!next.enabled) setError("Calendar access wasn’t granted. Check Calendar access and try again.");
            } else if (state?.status === "granted") {
                await load();
            } else {
                await openCalendarPrivacySettings();
            }
        } catch {
            setError("Calendar access couldn’t be checked. Try again.");
        } finally {
            actionInProgress.current = false;
            setBusy(false);
        }
    };

    if (!brief) return error ? (
        <section className="meeting-brief" aria-label="Meeting prep">
            <p role="alert" className="meeting-brief-error">{error}</p>
            <div className="meeting-brief-actions">
                <button type="button" onClick={() => void load()}>Try meeting prep again</button>
            </div>
        </section>
    ) : null;
    if (brief.state === "private" || brief.state === "no_meeting") return null;

    if (brief.state === "off" || brief.state === "no_access") {
        const off = brief.state === "off";
        return (
            <section className="meeting-brief is-offer" aria-labelledby="meeting-brief-title">
                <p className="meeting-brief-eyebrow">Meeting prep</p>
                <h2 id="meeting-brief-title">{off ? "Walk into meetings prepared" : "FNDR can’t read your calendar yet"}</h2>
                <p className="meeting-brief-note">
                    {off
                        ? "FNDR reads your calendar on this Mac and gathers what you’ve worked on that relates to your next meeting. Nothing leaves your device."
                        : "Connect Calendar so FNDR can prepare you for your next meeting."}
                </p>
                <div className="meeting-brief-actions">
                    <button type="button" className="is-primary" disabled={busy} onClick={() => void recoverAccess(off)}>
                        {off ? "Turn on meeting prep" : "Connect Calendar"}
                    </button>
                </div>
                {error && <p role="alert" className="meeting-brief-error">{error}</p>}
            </section>
        );
    }

    const title = brief.title ?? "Upcoming meeting";
    const startsAt = brief.startsAt ?? now;
    const soon = startsAt - now <= 15 * 60_000;
    const memoryIds = brief.memories.map((memory) => memory.id);
    const datedMemories = brief.memories.filter((memory) => memory.timestamp !== null);
    const undatedMemories = brief.memories.filter((memory) => memory.timestamp === null);
    const mixedStatuses = brief.memories.some((memory) => memory.sourceCategory === "pending") && brief.memories.some((memory) => memory.sourceCategory === "complete");
    const openAll: WorkSetLoad = async () => {
        const resolution = await resolveWorkSet(title);
        const set = pickSet(resolution, memoryIds);
        if (set) return set.items;
        return { why: resolution.kind === "none" ? resolution.value.why : "FNDR found no places to reopen for this meeting." };
    };

    return (
        <section className={`meeting-brief${soon ? " is-soon" : ""}`} aria-labelledby="meeting-brief-title">
            <div className="meeting-brief-head">
                <div>
                    <p className="meeting-brief-eyebrow">Next meeting</p>
                    <h2 id="meeting-brief-title">{title}</h2>
                    <p className="meeting-brief-time">{clock(startsAt)}</p>
                </div>
                <span className="meeting-brief-when" role="status">{startsLabel(startsAt, now)}</span>
            </div>

            {brief.memories.length > 0 ? (
                <>
                    {mixedStatuses && <p className="meeting-brief-note">Current status is unclear; these sources may refer to different items or times.</p>}
                    {[
                        { label: brief.observationsAreHeuristic ? "Potentially related observations" : "Related work", items: datedMemories },
                        { label: "Related context — capture time unverified", items: undatedMemories },
                    ].filter((group) => group.items.length > 0).map((group) => (
                        <div key={group.label}>
                            {group.items === datedMemories && brief.window && <p className="meeting-brief-note">
                                {brief.window.kind === "previous_scheduled_occurrence" ? "Since the previous scheduled occurrence" : "Recent work"} · {new Date(brief.window.fromMs).toLocaleDateString(undefined, { month: "short", day: "numeric" })}
                                {brief.window.kind === "previous_scheduled_occurrence" && " · Attendance isn’t assumed"}
                            </p>}
                            <p className="meeting-brief-label">{group.label}{group.items === datedMemories && brief.thread && <> · <strong>{brief.thread.title}</strong></>}</p>
                            <ul className="meeting-brief-list">
                                {group.items.map((memory) => (
                                    <li key={`${memory.id}-${memory.sourceSha256 ?? "capture"}-${memory.sourceLine ?? 0}-${memory.snippet}`}>
                                        <button type="button" onClick={() => onOpenMemory(memory.id)} aria-label={`Open memory: ${memory.title}`}>
                                            <span className="meeting-brief-row-top">
                                                <span className="meeting-brief-app">{memory.appName}{memory.sourceCategory && <> · {memory.sourceCategory === "pending" ? "Source says pending" : memory.sourceCategory === "complete" ? "Source says complete" : memory.sourceCategory === "captured_text" ? "Captured text; may contain errors" : "Source recorded"}</>}</span>
                                                {memory.timestamp !== null && <span className="meeting-brief-age">{age(memory.timestamp, now)}</span>}
                                            </span>
                                            <span className="meeting-brief-row-title">{memory.title}</span>
                                            {memory.snippet && <span className="meeting-brief-snippet" style={{ display: "block", whiteSpace: "pre-wrap" }} title={memory.sourceSha256 && memory.sourceLine ? `Source snapshot ${memory.sourceSha256}, line ${memory.sourceLine}` : undefined}>{memory.snippet}</span>}
                                        </button>
                                    </li>
                                ))}
                            </ul>
                        </div>
                    ))}
                    <div className="meeting-brief-actions">
                        <WorkSetOpener name={title} load={openAll} label="Open all for this meeting" />
                    </div>
                </>
            ) : (
                <p className="meeting-brief-note">
                    No related work found in the selected dated sources. A more specific meeting title may help; some source timing or text may be unavailable.
                </p>
            )}
            {error && <p role="alert" className="meeting-brief-error">{error}</p>}
        </section>
    );
}
