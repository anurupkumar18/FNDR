import { useCallback, useEffect, useRef, useState } from "react";
import { getMemoryReviewStatus, retryMemoryReviews, setMemoryReviewEnabled, type MemoryReviewWorkerStatus } from "@/shared/ipc/tauri";

export function MemoryReviewControls({ enabled, technical = false }: { enabled: boolean; technical?: boolean }) {
    const [state, setState] = useState<MemoryReviewWorkerStatus | null>(null);
    const [busy, setBusy] = useState(false);
    const [message, setMessage] = useState<string | null>(null);
    const [error, setError] = useState<string | null>(null);
    const generation = useRef(0);
    const busyRef = useRef(false);
    const refresh = useCallback(async () => {
        const request = ++generation.current;
        try {
            const next = await getMemoryReviewStatus();
            if (request === generation.current) { setState(next); setError(null); }
        } catch {
            if (request === generation.current) setError("Memory review status is unavailable.");
        }
    }, []);
    useEffect(() => {
        if (!enabled) return;
        void refresh();
        const timer = window.setInterval(() => { if (!busyRef.current) void refresh(); }, 15_000);
        return () => { ++generation.current; window.clearInterval(timer); };
    }, [enabled, refresh]);
    const begin = () => {
        if (busyRef.current) return false;
        busyRef.current = true;
        ++generation.current;
        setBusy(true);
        setMessage(null);
        setError(null);
        return true;
    };
    const toggle = async () => {
        if (!state || !begin()) return;
        try {
            const next = await setMemoryReviewEnabled(!state.configured_enabled);
            setState(next);
            setMessage(next.configured_enabled ? "Memory review is on." : "Memory review is off.");
        } catch {
            setError("Could not update memory review. Try again.");
        } finally { busyRef.current = false; setBusy(false); }
    };
    const retry = async () => {
        if (!begin()) return;
        try {
            const result = await retryMemoryReviews();
            setMessage(result.deferred ? "Not completed. Try again when conditions allow." : result.processed > 0
                ? `Checked ${result.processed} ${result.processed === 1 ? "memory" : "memories"}.`
                : "No failed reviews were found in this scan.");
            await refresh();
        } catch {
            setError("Could not retry memory review. Try again.");
        } finally { busyRef.current = false; setBusy(false); }
    };
    return <div aria-busy={busy}>
        <label className="settings-switch-row">
            <span>Improve memory while idle</span>
            <input type="checkbox" role="switch" className="settings-switch" checked={state?.configured_enabled === true}
                aria-disabled={busy || !state} onChange={() => void toggle()} />
        </label>
        <p className="section-hint">Reviews saved memories locally when the Mac and model are available. Turning this off keeps existing memories.</p>
        <p className="section-hint">{!state ? "Checking status…" : !state.configured_enabled ? "Off" : state.pressure_blocked ? "Waiting for available resources" : "On"}
            {state && state.last_scan_at_ms > 0 && Number.isFinite(new Date(state.last_scan_at_ms).getTime()) ? ` · Last checked ${new Date(state.last_scan_at_ms).toLocaleString()}` : ""}</p>
        {technical && state && <p className="section-hint">Last scan: {state.pending_in_last_scan} pending · {state.retry_in_last_scan} retry · {state.quarantined_in_last_scan} quarantined · {state.completed_in_last_scan} changed · {state.unchanged_in_last_scan} unchanged</p>}
        {state && <button type="button" className="ui-action-btn btn-secondary" aria-disabled={busy} onClick={() => void retry()}>Try failed reviews again</button>}
        {message && <p className="section-hint" role="status">{message}</p>}
        {error && <p className="settings-message settings-message--error" role="alert">{error}</p>}
        {!state && error && <button type="button" className="ui-action-btn btn-secondary" onClick={() => void refresh()}>Refresh status</button>}
    </div>;
}
