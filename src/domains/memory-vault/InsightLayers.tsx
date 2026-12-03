import type { MemoryCard } from "@/shared/ipc/tauri";
import { isMetaOcrNarration, isUnverifiedCapture } from "./MemoryCard";
import "./InsightLayers.css";

/** Insight slots stay in a consistent order when they have useful content. */
const SLOTS = [
    { label: "What happened", field: "insight_what_happened" },
    { label: "Why it mattered", field: "insight_why_mattered" },
    { label: "What changed", field: "insight_what_changed" },
    { label: "Thread", field: "insight_context_thread" },
] as const;

/** Empty or rejected insight rows stay out of the memory card. */
export function InsightLayers({ card, evalUi = false }: { card: MemoryCard; evalUi?: boolean }) {
    const unreviewed = isUnverifiedCapture(card);
    const descriptions = [card.title, card.insight_what_happened, card.insight_why_mattered, card.insight_what_changed, card.insight_context_thread, card.display_summary, card.internal_context, card.summary]
        .map((value) => value?.trim() ?? "")
        .filter((value, index, all) => value && all.indexOf(value) === index);
    if (unreviewed) {
        return descriptions.length ? <details className="insight-layers" onClick={(event) => event.stopPropagation()}>
            <summary>Saved description (unverified)</summary>
            {descriptions.map((value) => <p className="insight-value" key={value}>{value}</p>)}
        </details> : null;
    }
    const ic = card.insight_card_confidence ?? 0;
    const low = ic > 0 && ic < 0.4;

    const categories = card.topic_categories?.filter((c) => c.trim()) ?? [];

    return (
        <div className={`insight-layers${low ? " insight-layers--low-conf" : ""}`}>
            {low && <div className="insight-meta-row"><div className="insight-low-badge">Low insight confidence</div></div>}
            {SLOTS.map((slot) => {
                const raw = (card as unknown as Record<string, unknown>)[slot.field];
                const trimmed = typeof raw === "string" ? raw.trim() : "";
                // Strip meta-OCR narration ("The OCR text indicates…") so the
                // panel never dresses up a noisy raw extraction as an insight.
                const value = trimmed && !isMetaOcrNarration(trimmed) ? trimmed : "";
                if (!value) return null;
                return (
                    <div
                        className="insight-row"
                        key={slot.label}
                    >
                        <span className="insight-label">{slot.label}</span>
                        <p className="insight-value">{value}</p>
                    </div>
                );
            })}
            {categories.length > 0 && (
                <div className="insight-categories">
                    {categories.slice(0, 6).map((c) => (
                        <span className="insight-category-chip" key={c}>
                            {c}
                        </span>
                    ))}
                </div>
            )}
            {evalUi && card.insight_spans_json?.trim() && (
                <details className="insight-spans-debug" onClick={(e) => e.stopPropagation()}>
                    <summary>Salience spans (debug)</summary>
                    <pre className="insight-spans-pre">{card.insight_spans_json}</pre>
                </details>
            )}
        </div>
    );
}
