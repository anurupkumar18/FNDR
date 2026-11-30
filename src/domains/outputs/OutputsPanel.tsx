import { useEffect, useRef, useState } from "react";
import {
    generateDailyOutput,
    getPrivacyPolicyStamp,
    listenPrivacyPolicyChanges,
    type PrivacyPolicyStamp,
    forgetOutputAllowedDestination,
    listOutputAllowedDestinations,
    outputDestinationStatus,
    proposeDailyOutputSend,
    renderDailyOutput,
    resolveDailyOutputSend,
    sendDailyOutputAllowed,
    saveDailyOutput,
    setOutputDestination,
    trustOutputDestination,
    type DailyOutputAllowedDestination,
    type DailyOutputApprovalCard,
    type DailyOutputDestinationStatus,
    type DailyOutputDoc,
    type DailyOutputFormat,
    type DailyOutputKind,
    type DailyOutputTool,
} from "@/shared/ipc/tauri";
import { useModalFocus } from "@/shared/hooks/useModalFocus";
import { PanelHeader } from "@/shared/components/PanelHeader";
import "./OutputsPanel.css";

interface OutputsPanelProps {
    isVisible: boolean;
    onClose: () => void;
    onOpenMemoryById: (memoryId: string) => void;
}

function localDay(offset: number): string {
    const date = new Date();
    date.setDate(date.getDate() + offset);
    return [date.getFullYear(), String(date.getMonth() + 1).padStart(2, "0"), String(date.getDate()).padStart(2, "0")].join("-");
}

function startOfDay(value: string): number {
    const [year, month, day] = value.split("-").map(Number);
    return new Date(year, month - 1, day).getTime();
}

function endOfDay(value: string): number {
    const [year, month, day] = value.split("-").map(Number);
    return new Date(year, month - 1, day + 1).getTime() - 1;
}

function errorText(error: unknown): string {
    return error instanceof Error ? error.message : String(error);
}

const DESTINATIONS = [
    { name: "slack_webhook", label: "Slack webhook URL", type: "url" },
    { name: "linear_api_key", label: "Linear API key", type: "password" },
    { name: "linear_team_id", label: "Linear team ID", type: "text" },
] as const;

const TOOL_LABELS: Record<DailyOutputTool, string> = {
    "outputs.post_slack": "Slack",
    "outputs.create_linear_issue": "Linear",
    "outputs.open_mail_draft": "Mail draft",
};

export function OutputsPanel({ isVisible, onClose, onOpenMemoryById }: OutputsPanelProps) {
    const dialogRef = useRef<HTMLDivElement>(null);
    const closeRef = useRef<HTMLButtonElement>(null);
    const generation = useRef(0);
    const policy = useRef<PrivacyPolicyStamp | undefined>(undefined);
    const policyReady = useRef<Promise<void>>(Promise.resolve());
    const [kind, setKind] = useState<DailyOutputKind>("standup");
    const [fromDate, setFromDate] = useState(() => localDay(-1));
    const [throughDate, setThroughDate] = useState(() => localDay(-1));
    const [format, setFormat] = useState<DailyOutputFormat>("markdown");
    const [doc, setDoc] = useState<DailyOutputDoc | null>(null);
    const [card, setCard] = useState<DailyOutputApprovalCard | null>(null);
    const [status, setStatus] = useState<DailyOutputDestinationStatus | null>(null);
    const [allowedDestinations, setAllowedDestinations] = useState<DailyOutputAllowedDestination[]>([]);
    const [lastTrustId, setLastTrustId] = useState<string | null>(null);
    const [settings, setSettings] = useState(false);
    const [recipient, setRecipient] = useState("");
    const [values, setValues] = useState<Record<string, string>>({});
    const [busy, setBusy] = useState(false);
    const [error, setError] = useState("");
    const [message, setMessage] = useState("");

    useModalFocus(isVisible, dialogRef, closeRef, onClose);

    useEffect(() => {
        if (!isVisible) return;
        void outputDestinationStatus().then(setStatus).catch(() => setStatus(null));
        void listOutputAllowedDestinations().then(setAllowedDestinations).catch(() => setAllowedDestinations([]));
    }, [isVisible]);

    useEffect(() => {
        let disposed = false;
        let unlisten: (() => void) | undefined;
        let subscribed = false;
        let initialized = false;
        let retryAfterFlight = false;
        let inFlight: Promise<void> | undefined;

        const refresh = () => {
            if (disposed) return;
            if (!subscribed || inFlight) { retryAfterFlight = true; return; }
            const task = getPrivacyPolicyStamp().then((snapshot) => {
                if (disposed) return;
                const observed = policy.current;
                if (observed && observed.session !== snapshot.session) throw new Error("Privacy status changed. Try again.");
                if (!observed || snapshot.generation > observed.generation) policy.current = snapshot;
                initialized = true;
            });
            inFlight = task;
            policyReady.current = task;
            void task.then(() => {
                inFlight = undefined;
                retryAfterFlight = false;
            }, () => {
                inFlight = undefined;
                if (retryAfterFlight && !disposed) { retryAfterFlight = false; refresh(); }
            });
        };

        policyReady.current = listenPrivacyPolicyChanges((stamp) => {
            if (disposed) return;
            const previous = policy.current;
            if (previous?.session === stamp.session && previous.generation >= stamp.generation) {
                if (!initialized) refresh();
                return;
            }
            policy.current = stamp;
            generation.current += 1;
            setDoc(null); setCard(null); setLastTrustId(null);
            if (generation.current > 1) setMessage("Privacy settings changed. Generate the output again.");
            if (!initialized) refresh();
        }).then((dispose) => {
            if (disposed) { dispose(); return; }
            unlisten = dispose;
            subscribed = true;
            refresh();
            return policyReady.current;
        });
        void policyReady.current.catch(() => {});
        return () => { disposed = true; generation.current += 1; unlisten?.(); };
    }, []);

    const invalidate = () => { generation.current += 1; setDoc(null); setCard(null); setLastTrustId(null); setMessage(""); };

    if (!isVisible) return null;

    const changeKind = (next: DailyOutputKind) => {
        invalidate();
        setKind(next);
        setFromDate(localDay(next === "standup" ? -1 : -7));
        setThroughDate(localDay(-1));
    };

    const run = async (action: () => Promise<void>) => {
        setBusy(true);
        setError("");
        setMessage("");
        try {
            await action();
        } catch (cause) {
            setError(errorText(cause));
        } finally {
            setBusy(false);
        }
    };

    const generate = () => void run(async () => {
        const startMs = startOfDay(fromDate);
        const endMs = endOfDay(throughDate);
        if (!Number.isFinite(startMs) || !Number.isFinite(endMs) || endMs <= startMs) {
            throw new Error("Choose an ordered date range.");
        }
        const request = ++generation.current;
        setDoc(null); setCard(null); setLastTrustId(null);
        await policyReady.current;
        if (request !== generation.current) return;
        const result = await generateDailyOutput(kind, startMs, endMs, false);
        const seen = policy.current;
        const stamp = result.policy_stamp;
        if (request !== generation.current) return;
        if (!stamp || !seen || stamp.session !== seen.session || stamp.generation < seen.generation) throw new Error("Privacy status changed. Generate the output again.");
        policy.current = stamp;
        setDoc(result);
    });

    const copy = () => void run(async () => {
        if (!doc) return;
        const request = generation.current;
        const text = await renderDailyOutput(doc.id, format);
        if (request !== generation.current) return;
        await navigator.clipboard.writeText(text);
        if (request === generation.current) setMessage("Copied to clipboard.");
    });

    const save = () => void run(async () => {
        if (!doc) return;
        const request = generation.current;
        const path = await saveDailyOutput(doc.id, format);
        if (path && request === generation.current) setMessage(`Saved to ${path}`);
    });

    const propose = (tool: DailyOutputTool) => void run(async () => {
        if (!doc) return;
        setLastTrustId(null);
        const request = generation.current;
        const to = tool === "outputs.open_mail_draft" ? recipient : undefined;
        const receipt = await sendDailyOutputAllowed(doc.id, tool, to);
        if (request !== generation.current) return;
        if (receipt) {
            setLastTrustId(receipt.trust_id);
            setMessage(receipt.detail);
        } else {
            const proposed = await proposeDailyOutputSend(doc.id, tool, to);
            if (request === generation.current) setCard(proposed);
        }
    });

    const resolve = (approved: boolean) => void run(async () => {
        if (!card) return;
        const approvalId = card.approval_id;
        const request = generation.current;
        setCard(null);
        const receipt = await resolveDailyOutputSend(approvalId, approved);
        if (request !== generation.current) return;
        setLastTrustId(receipt?.trust_id ?? null);
        setMessage(receipt?.detail ?? "Nothing was sent.");
    });

    const trust = () => void run(async () => {
        if (!lastTrustId) return;
        await trustOutputDestination(lastTrustId);
        setAllowedDestinations(await listOutputAllowedDestinations());
        setLastTrustId(null);
        setMessage("This exact destination is now allowed for future sends. Remove it in Destinations.");
    });

    const forget = (key: string) => void run(async () => {
        await forgetOutputAllowedDestination(key);
        setAllowedDestinations(await listOutputAllowedDestinations());
        setMessage("Destination removed from the allow list.");
    });

    const saveSetting = (name: typeof DESTINATIONS[number]["name"]) => void run(async () => {
        await setOutputDestination(name, values[name] ?? "");
        setValues((current) => ({ ...current, [name]: "" }));
        setStatus(await outputDestinationStatus());
        setMessage("Destination setting saved in Keychain.");
    });

    const sourceNumbers = new Map<string, number>();
    for (const section of doc?.sections ?? []) for (const line of section.lines) for (const citation of line.citations) {
        const key = `${citation.kind}:${citation.id}`;
        if (!sourceNumbers.has(key)) sourceNumbers.set(key, sourceNumbers.size + 1);
    }

    return (
        <div className="outputs-page" role="dialog" aria-modal="true" aria-label="Daily outputs" ref={dialogRef}>
            <PanelHeader
                title="Daily outputs"
                subtitle="Work notes from visible memories, with a source on every line."
                closeLabel="Close daily outputs"
                closeRef={closeRef}
                onClose={onClose}
            />
            <main className="outputs-body">
                <div className="outputs-controls">
                    <label>Output
                        <select value={kind} onChange={(event) => changeKind(event.target.value as DailyOutputKind)}>
                            <option value="standup">Standup</option>
                            <option value="weekly_status">Weekly status</option>
                            <option value="timesheet">Timesheet</option>
                        </select>
                    </label>
                    <label>From <input type="date" value={fromDate} onChange={(event) => { invalidate(); setFromDate(event.target.value); }} /></label>
                    <label>Through <input type="date" value={throughDate} onChange={(event) => { invalidate(); setThroughDate(event.target.value); }} /></label>
                    <button type="button" className="ui-action-btn" onClick={() => { invalidate(); const today = localDay(0); setFromDate(today); setThroughDate(today); }}>Today</button>
                    <span>Retained source text stays unchanged.</span>
                    <button type="button" className="rcpt-primary" onClick={generate} disabled={busy}>Generate</button>
                </div>

                {error && <p role="alert" className="outputs-error">{error}</p>}
                {message && <p role="status">{message}</p>}
                {lastTrustId && <button type="button" className="rcpt-quiet" onClick={trust} disabled={busy}>Always allow this destination</button>}

                {doc && <>
                    <div className="outputs-toolbar">
                        <label>Format <select value={format} onChange={(event) => setFormat(event.target.value as DailyOutputFormat)}>
                            <option value="markdown">Markdown</option>
                            <option value="plain_text">Plain text</option>
                            <option value="html">HTML</option>
                        </select></label>
                        <button type="button" className="ui-action-btn" onClick={copy} disabled={busy}>Copy</button>
                        <button type="button" className="ui-action-btn" onClick={save} disabled={busy}>Save file</button>
                    </div>
                    <article className="outputs-doc">
                        {doc.coverage === "partial" && <p>Only a bounded selection is shown; some source text or timing may be unavailable.</p>}
                        {doc.coverage === "text_unavailable" && <p>Some source text or timing was unavailable; permitted capture metadata is shown.</p>}
                        {doc.coverage === "no_eligible_records" && <p>No eligible captures were found in the selected period.</p>}
                        <h3>{doc.title}</h3>
                        {doc.sections.map((section) => <section key={section.heading}>
                            <h4>{section.heading}</h4>
                            {section.lines.length === 0 ? <p>No eligible information found for this section.</p> : <ul>{section.lines.map((line, index) => <li key={`${section.heading}-${index}`}>
                                <span className="outputs-observation">{line.text}</span> {line.citations.map((citation) => {
                                    const number = sourceNumbers.get(`${citation.kind}:${citation.id}`);
                                    return citation.memory_id ?
                                        <button className="outputs-citation" type="button" key={`${citation.kind}-${citation.id}`} onClick={() => onOpenMemoryById(citation.memory_id!)} aria-label={`Open source ${number}`}>[{number}]</button> :
                                        <span className="outputs-citation" key={`${citation.kind}-${citation.id}`}>[{number}]</span>;
                                })}
                            </li>)}</ul>}
                        </section>)}
                    </article>
                    <div className="outputs-toolbar">
                        <label>Mail recipient (optional) <input type="email" value={recipient} onChange={(event) => setRecipient(event.target.value)} /></label>
                        <button type="button" className="ui-action-btn" onClick={() => propose("outputs.open_mail_draft")} disabled={busy}>Open mail draft</button>
                        <button type="button" className="ui-action-btn outputs-external" onClick={() => propose("outputs.post_slack")} disabled={busy}><i className="outputs-dot" aria-hidden="true" />Post to Slack</button>
                        <button type="button" className="ui-action-btn outputs-external" onClick={() => propose("outputs.create_linear_issue")} disabled={busy}><i className="outputs-dot" aria-hidden="true" />Create Linear issue</button>
                    </div>
                </>}

                <button type="button" className="rcpt-quiet outputs-settings-toggle" onClick={() => setSettings(!settings)}>{settings ? "Hide destinations" : "Set up destinations"}</button>
                {settings && <section className="outputs-settings" aria-label="Destinations">
                    <p>Slack and Linear credentials stay in the macOS Keychain. Leave a field empty and save to remove it.</p>
                    {DESTINATIONS.map(({ name, label, type }) => <div key={name} className="outputs-setting">
                        <label>{label} <input type={type} value={values[name] ?? ""} onChange={(event) => setValues((current) => ({ ...current, [name]: event.target.value }))} /></label>
                        <span>{status?.[name] ? "Saved" : "Not set"}</span>
                        <button type="button" className="ui-action-btn" onClick={() => saveSetting(name)} disabled={busy} aria-label={`Save ${label}`}>Save</button>
                    </div>)}
                    <h4>Allowed destinations</h4>
                    {allowedDestinations.length === 0 ? <p>None allowed yet.</p> : allowedDestinations.map((entry) => <div className="outputs-setting" key={entry.key}>
                        <span>{entry.destination} ({TOOL_LABELS[entry.tool]})</span>
                        <button type="button" className="ui-action-btn" onClick={() => forget(entry.key)} disabled={busy} aria-label={`Remove ${entry.destination}`}>Remove</button>
                    </div>)}
                </section>}
            </main>
            {card && <div className="outputs-approval-backdrop"><section className="outputs-approval" role="alertdialog" aria-modal="true" aria-label="Approve output send">
                <h3>{card.action}</h3>
                <p>Destination: <strong>{card.destination}</strong></p>
                <p>{card.bytes} bytes{card.trimmed ? ", trimmed to fit" : ""}</p>
                <pre>{card.body}</pre>
                <div className="outputs-toolbar"><button type="button" className="rcpt-quiet" onClick={() => resolve(false)} disabled={busy}>Cancel send</button><button type="button" className="rcpt-primary" onClick={() => resolve(true)} disabled={busy}>Approve send</button></div>
            </section></div>}
        </div>
    );
}
