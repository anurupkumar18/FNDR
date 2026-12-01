import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { fndrAnswer, fndrAnswerStop, listenPrivacyPolicyChanges, type ComposedAnswer, type ConversationScope, type MemoryCard, type PrivacyPolicyStamp } from "@/shared/ipc/tauri";
import { useModalFocus } from "@/shared/hooks/useModalFocus";
import { PanelState } from "@/shared/components/PanelState";
import { PanelHeader } from "@/shared/components/PanelHeader";
import { OpenSourceButton } from "@/shared/components/OpenSourceButton";
import { Investigation } from "./Investigation";
import "./AskPanel.css";

const ANSWER_TIMEOUT_MS = 60_000;
const EXAMPLES = [
    "What was the Rust borrow error I fixed this week?",
    "What chunk size did the chunking paper recommend?",
    "When is the alpha dry run?",
];

type SourcePeek = { turnId: number; card: MemoryCard; quote: string | null; line: number | null };

type Turn = { id: number; question: string } & (
    | { kind: "asking" }
    | { kind: "answer"; answer: ComposedAnswer }
    | { kind: "error"; message: string }
    | { kind: "stopped" }
);

interface AskPanelProps {
    isVisible: boolean;
    onClose: () => void;
    onOpenMemoryById: (id: string) => void;
}

function outcomeLabel(answer: ComposedAnswer): string {
    if (answer.observations_only) return answer.observations?.length ? "Source observations" : "No matching observations";
    if (answer.verify_outcome.kind === "not_enough_evidence" || isModelRefusal(answer.answer)) return "No answer established";
    if (answer.verify_outcome.kind === "partial_answer") return "Partial answer";
    const n = answer.cards.length;
    return `Related ${n === 1 ? "memory" : "memories"}: ${n}`;
}

function isModelRefusal(text: string): boolean {
    return text.trim() === "I couldn't find that in your memories.";
}

function sourceTime(card: MemoryCard): string {
    if (!Number.isFinite(card.timestamp) || card.timestamp <= 0) return "Memory time unavailable";
    const d = new Date(card.timestamp);
    if (Number.isNaN(d.getTime())) return "Memory time unavailable";
    return `Memory time: ${d.toLocaleDateString(undefined, { weekday: "short", month: "short", day: "numeric" })} · ${d.toLocaleTimeString(undefined, { hour: "numeric", minute: "2-digit" })}`;
}

function sourceApp(card: MemoryCard): string {
    const app = card.app_name.trim();
    if (app.toLowerCase() === "com.apple.mobilesms") return "Messages";
    return !app || /^(?:[a-z0-9-]+\.){2,}[a-z0-9-]+$/i.test(app) ? "App" : app;
}

function savedDescription(card: MemoryCard): string | null {
    const title = card.title.trim();
    return !title || /^(?:[a-z0-9-]+\.){2,}[a-z0-9-]+$/i.test(title) ? null : title;
}

function relatedCards(answer: ComposedAnswer): MemoryCard[] {
    const seen = new Set<string>();
    return answer.cards.filter((card) => {
        if (!card.id || seen.has(card.id)) return false;
        seen.add(card.id);
        return true;
    }).slice(0, 5);
}

class ClientAnswerTimeout extends Error {}

/** A session-only thread over the existing on-device, read-only answer service.
 * Previous replies stay visible but are never treated as retrieval evidence. */
export function AskPanel({ isVisible, onClose, onOpenMemoryById }: AskPanelProps) {
    const [draft, setDraft] = useState("");
    const [turns, setTurns] = useState<Turn[]>([]);
    const [peek, setPeek] = useState<SourcePeek | null>(null);
    const peekTrigger = useRef<HTMLButtonElement | null>(null);
    const [investigation, setInvestigation] = useState<{ id: number; goal: string } | null>(null);
    const investigationSeq = useRef(0);
    const seq = useRef(0);
    const active = useRef<{ id: number; abandon: () => void } | null>(null);
    const chatId = useRef(crypto.randomUUID());
    const scope = useRef<ConversationScope | undefined>(undefined);
    const policyStamp = useRef<PrivacyPolicyStamp | undefined>(undefined);
    const policyReady = useRef<Promise<void>>(Promise.resolve());
    const dialogRef = useRef<HTMLDivElement>(null);
    const inputRef = useRef<HTMLTextAreaElement>(null);
    const scrollRef = useRef<HTMLDivElement>(null);
    const followThread = useRef(true);
    const asking = turns.some((turn) => turn.kind === "asking");
    useModalFocus(isVisible, dialogRef, inputRef, onClose);

    useLayoutEffect(() => {
        let disposed = false;
        let unlisten: (() => void) | undefined;
        policyReady.current = listenPrivacyPolicyChanges((stamp) => {
            const previous = policyStamp.current;
            if (previous?.session === stamp.session && previous.generation >= stamp.generation) return;
            policyStamp.current = stamp;
            ++seq.current;
            active.current?.abandon();
            active.current = null;
            scope.current = undefined;
            setPeek(null);
            peekTrigger.current = null;
            setTurns((current) => current.map((turn) => ({ id: turn.id, question: turn.question, kind: "error", message: "Privacy settings changed. Ask again to check current sources." })));
        }).then((dispose) => {
            if (disposed) dispose(); else unlisten = dispose;
        });
        void policyReady.current.catch(() => {});
        return () => { disposed = true; unlisten?.(); };
    }, []);

    useEffect(() => {
        if (!isVisible) setInvestigation(null);
    }, [isVisible]);

    useEffect(() => () => {
        ++seq.current;
        active.current?.abandon();
        active.current = null;
    }, []);

    useEffect(() => {
        const scroller = scrollRef.current;
        if (scroller && followThread.current) scroller.scrollTop = scroller.scrollHeight;
    }, [turns, isVisible]);

    const abandon = () => {
        const request = active.current;
        ++seq.current;
        active.current = null;
        request?.abandon();
        return request?.id;
    };

    const newChat = () => {
        abandon();
        scope.current = undefined;
        chatId.current = crypto.randomUUID();
        setTurns([]);
        setPeek(null);
        peekTrigger.current = null;
        setInvestigation(null);
        setDraft("");
        followThread.current = true;
        inputRef.current?.focus();
    };

    const stopWaiting = () => {
        const id = abandon();
        setTurns((current) => current.map((turn) => turn.id === id ? { id, question: turn.question, kind: "stopped" } : turn));
        inputRef.current?.focus();
    };

    const ask = async (text: string, retryId?: number) => {
        const question = text.trim();
        if (!question || active.current) return;
        setInvestigation(null);
        setPeek(null);
        const id = ++seq.current;
        const turnId = retryId ?? id;
        const runId = crypto.randomUUID();
        const currentChat = chatId.current;
        let timer: number | undefined;
        const waiting = new Promise<never>((_, reject) => {
            timer = window.setTimeout(() => { void fndrAnswerStop(currentChat, runId).catch(() => {}); reject(new ClientAnswerTimeout()); }, ANSWER_TIMEOUT_MS);
            active.current = { id: turnId, abandon: () => { void fndrAnswerStop(currentChat, runId).catch(() => {}); reject(new Error("Stopped waiting")); } };
        });
        const updateTurn = (turn: Turn) => setTurns((current) => current.map((entry) => entry.id === turnId ? turn : entry));
        const pending: Turn = { id: turnId, question, kind: "asking" };
        setTurns((current) => retryId === undefined ? [...current, pending] : current.map((turn) => turn.id === retryId ? pending : turn));
        if (retryId === undefined) setDraft("");
        followThread.current = true;
        try {
            const result = await Promise.race([fndrAnswer(question, undefined, { chat_id: currentChat, run_id: runId, scope: scope.current, isCurrent: () => id === seq.current, ready: policyReady.current }), waiting]);
            if (id !== seq.current) return;
            const seen = policyStamp.current;
            const stamp = result.policy_stamp;
            if (stamp && seen && (stamp.session !== seen.session || stamp.generation < seen.generation)) {
                throw new Error("Privacy settings changed.");
            }
            if (stamp && (!seen || stamp.session !== seen.session || stamp.generation > seen.generation)) policyStamp.current = stamp;
            if (result.verify_outcome.kind !== "not_enough_evidence") {
                scope.current = result.conversation_scope ?? undefined;
            }
            updateTurn({ id: turnId, question, kind: "answer", answer: result });
        } catch (err) {
            if (id !== seq.current) return;
            const timedOut = err instanceof ClientAnswerTimeout;
            updateTurn({ id: turnId, question, kind: "error", message: timedOut
                ? "FNDR took too long to answer. Try a shorter question."
                : "FNDR couldn't answer right now. Try again in a moment." });
        } finally {
            window.clearTimeout(timer);
            if (id === seq.current) active.current = null;
        }
    };

    const investigateGoal = (text: string) => {
        const goal = text.trim();
        if (!goal || active.current) return;
        setInvestigation({ id: ++investigationSeq.current, goal });
        followThread.current = true;
    };

    if (!isVisible) return null;

    return (
        <div ref={dialogRef} className="ask-page" role="dialog" aria-modal="true" aria-label="Search and Ask FNDR">
            <PanelHeader title="Search & Ask FNDR" subtitle="On-device and read-only."
                actions={<button type="button" className="ask-new-chat" onClick={newChat}>New chat</button>}
                closeLabel="Close Ask FNDR" onClose={onClose} />
            <main className="ask-workspace">
                <div ref={scrollRef} className="ask-scroll" onScroll={(event) => {
                    const el = event.currentTarget;
                    followThread.current = el.scrollHeight - el.scrollTop - el.clientHeight < 100;
                }}>
                    <div className={`ask-thread${turns.length === 0 ? " ask-thread--empty" : ""}`}>
                        {!investigation && turns.length === 0 && <section className="ask-welcome">
                            <span className="ask-mark" aria-hidden="true">fndr.</span>
                            <h3>Where did we leave off?</h3>
                            <p>Find a thought, revisit a decision, or pick up a loose thread.<br />Find related memories and inspect their captured text.</p>
                            <div className="ask-examples" aria-label="Example questions">
                                {EXAMPLES.map((example) => <button key={example} type="button" className="ask-example" onClick={() => void ask(example)}>{example}</button>)}
                            </div>
                        </section>}
                        {investigation && <Investigation key={investigation.id} goal={investigation.goal}
                            onDismiss={() => setInvestigation(null)} onOpenMemoryById={onOpenMemoryById} />}
                        {!investigation && <div className="ask-messages" role="log" aria-label="Conversation" aria-live="polite" aria-relevant="additions text">
                            {turns.map((turn) => <article key={turn.id} className="ask-exchange" aria-label={`Exchange: ${turn.question}`}>
                                <div className="ask-user-message"><span className="ask-speaker">You</span><p>{turn.question}</p></div>
                                <div className="ask-assistant-message">
                                    <span className="ask-speaker">FNDR</span>
                                    {turn.kind === "asking" && <PanelState kind="loading" title="Searching memories" description="Checking local memories for grounded evidence." />}
                                    {turn.kind === "error" && <PanelState kind="error" title="Ask FNDR could not answer" description={turn.message}
                                        action={asking ? undefined : { label: "Try again", onAction: () => void ask(turn.question, turn.id) }} />}
                                    {turn.kind === "stopped" && <p className="ask-hint">Stopped waiting. The local request may still finish; its reply will not be added.</p>}
                                    {turn.kind === "answer" && <div className="ask-result">
                                        <p className="ask-answer">{isModelRefusal(turn.answer.answer) ? "I couldn’t establish an answer from these search results." : turn.answer.answer}</p>
                                        {turn.answer.observations_only ? turn.answer.observations?.map((observation, index) => {
                                            const source = turn.answer.cards.find((card) => observation.memory_ids.includes(card.id));
                                            return <div key={`${observation.source_sha256}-${observation.line}-${index}`} className="ask-observation">
                                                <p><strong>{observation.label}:</strong> “{observation.quote}” {source && <button type="button" className="ask-citation" aria-label={`Show source ${index + 1}`} onClick={(event) => { peekTrigger.current = event.currentTarget; setPeek({ turnId: turn.id, card: source, quote: observation.quote, line: observation.line }); }}>[{index + 1}]</button>}</p>
                                            </div>;
                                        }) : turn.answer.verify_outcome.kind !== "not_enough_evidence" && !isModelRefusal(turn.answer.answer) && <p className="ask-hint">The answer is not independently verified.</p>}
                                        <div className={`ask-outcome ask-outcome--${turn.answer.verify_outcome.kind}`}>{outcomeLabel(turn.answer)}</div>
                                        <button type="button" className="ask-investigate" disabled={asking}
                                            onClick={() => investigateGoal(turn.question)}>Investigate this further</button>
                                        {relatedCards(turn.answer).length > 0 && <details className="ask-sources">
                                            <summary>Related results ({relatedCards(turn.answer).length})</summary>
                                            <p className="ask-hint">These results are not necessarily evidence for the answer.</p>
                                            <div className="ask-source-list">{relatedCards(turn.answer).map((card) => <button type="button" className="ask-source" key={card.id} onClick={(event) => {
                                                peekTrigger.current = event.currentTarget;
                                                const statement = turn.answer.evidence.source_statements?.find((item) => item.memory_ids.includes(card.id));
                                                setPeek({ turnId: turn.id, card, quote: statement?.quote ?? null, line: statement?.line ?? null });
                                            }}>
                                                <span className="ask-source-title">Related memory · {sourceApp(card)}{savedDescription(card) ? ` · Saved description: ${savedDescription(card)}` : " capture"}</span>
                                                <span className="ask-source-meta">{sourceTime(card)}</span>
                                            </button>)}</div>
                                        </details>}
                                        {peek?.turnId === turn.id && <section className="ask-source-peek" aria-label="Source details">
                                            <div className="ask-source-peek-head"><strong>{peek.quote ? "Source observation" : "Related memory"} · {sourceApp(peek.card)}</strong><button type="button" className="ask-peek-close" onClick={() => { setPeek(null); peekTrigger.current?.focus(); }} aria-label="Close source details">×</button></div>
                                            {savedDescription(peek.card) && <p className="ask-hint">Saved description: {savedDescription(peek.card)}</p>}
                                            <p className="ask-source-meta">{sourceTime(peek.card)} · Statement time unavailable{peek.line ? ` · Line ${peek.line}` : ""}</p>
                                            {peek.quote ? <p className="ask-source-quote">“{peek.quote}”</p> : <p className="ask-hint">No retained source quote was returned with this result.</p>}
                                            {peek.card.reopen_target ? <OpenSourceButton memoryId={peek.card.id} label="Open original" /> : <button type="button" className="ask-investigate" onClick={() => onOpenMemoryById(peek.card.id)}>Open memory</button>}
                                        </section>}
                                    </div>}
                                </div>
                            </article>)}
                        </div>}
                    </div>
                </div>
                <div className="ask-composer-area">
                    <form className="ask-form" onSubmit={(event) => { event.preventDefault(); void ask(draft); }}>
                        <textarea ref={inputRef} className="ask-input" aria-label="Search or ask FNDR" aria-describedby="ask-context-note"
                            placeholder={turns.length ? "Ask another question about your memories…" : "Search or ask about anything you've worked on…"}
                            value={draft} rows={2} onChange={(event) => setDraft(event.target.value)}
                            onKeyDown={(event) => {
                                if (event.key === "Enter" && !event.shiftKey && !event.nativeEvent.isComposing && event.keyCode !== 229) {
                                    event.preventDefault(); void ask(draft);
                                }
                            }} />
                        <div className="ask-form-footer">
                            <span className="ask-local-label">Local memories only</span>
                            <button type="button" className="ask-investigate" disabled={!draft.trim() || asking}
                                onClick={() => investigateGoal(draft)}>Investigate</button>
                            {asking ? <button type="button" className="ask-submit" onClick={stopWaiting}>Stop</button>
                                : <button type="submit" className="ask-submit" disabled={!draft.trim()} aria-label="Search & Ask">
                                    <span>Send</span><svg viewBox="0 0 24 24" width="16" height="16" fill="none" stroke="currentColor" strokeWidth="2" aria-hidden="true"><path d="M12 19V5m-6 6 6-6 6 6" /></svg>
                                </button>}
                        </div>
                    </form>
                    <p id="ask-context-note" className="ask-composer-note">Follow-up questions can use the previous question’s topic.</p>
                    <p className="ask-session-note">This thread stays in this window until New chat or reload. Shift + Enter for a new line.</p>
                </div>
            </main>
        </div>
    );
}
