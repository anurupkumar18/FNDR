interface PreviousDescription {
    at: number;
    summary: string;
    context: string;
}

function historyFromEvidence(value: unknown): PreviousDescription[] {
    if (!value || typeof value !== "object") return [];
    const parsed = (value as Record<string, unknown>).parsed_raw_evidence;
    if (!parsed || typeof parsed !== "object") return [];
    const history = (parsed as Record<string, unknown>).review_history;
    if (!Array.isArray(history)) return [];
    return history.slice(-5).reverse().flatMap((item): PreviousDescription[] => {
        if (!item || typeof item !== "object") return [];
        const entry = item as Record<string, unknown>;
        if (entry.interpretation !== "derived_unverified" || !entry.previous || typeof entry.previous !== "object") return [];
        const previous = entry.previous as Record<string, unknown>;
        const summary = typeof previous.display_summary === "string" ? previous.display_summary.slice(0, 1000).trim() : "";
        const context = typeof previous.memory_context === "string" ? previous.memory_context.slice(0, 1000).trim() : "";
        if (!summary && !context) return [];
        const at = typeof entry.at_ms === "number" && Number.isFinite(entry.at_ms) ? entry.at_ms : 0;
        return [{ at, summary, context }];
    });
}

export function PreviousDescriptions({ rawEvidence }: { rawEvidence: unknown }) {
    const history = historyFromEvidence(rawEvidence);
    if (!history.length) return null;
    return <details>
        <summary>Previous descriptions</summary>
        <p className="memory-graph-detail-muted">These are earlier generated descriptions, not source text. They were not independently verified.</p>
        {history.map((entry, index) => <div key={`${entry.at}-${index}`} className="memory-graph-memory-context">
            <p>{entry.at > 0 && Number.isFinite(new Date(entry.at).getTime()) ? `Reviewed ${new Date(entry.at).toLocaleString()}` : "Review date unavailable"}</p>
            {entry.summary && <p>{entry.summary}</p>}
            {entry.context && entry.context !== entry.summary && <p>{entry.context}</p>}
        </div>)}
    </details>;
}
