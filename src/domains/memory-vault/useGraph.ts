import { useCallback, useLayoutEffect, useRef, useState } from "react";
import {
    findGraphPath,
    getFullGraph,
    getGodNodes,
    getGraphForProject,
    getNodeDetail,
    listenPrivacyPolicyChanges,
    type GraphRead,
    type PrivacyPolicyStamp,
    type InsightGraphSubgraph,
} from "@/shared/ipc/tauri";
import { graphCache } from "./graph/graphCache";

/** Force-directed layout tick cap (product spec). */
export const GRAPH_SIM_MAX_TICKS = 300;

interface LoadOpts {
    mode: "full" | "project";
    projectLabel?: string;
}

function cacheKey(opts: LoadOpts): string {
    if (opts.mode === "project" && opts.projectLabel?.trim()) {
        return `project:${opts.projectLabel.trim()}`;
    }
    return "full";
}

export function useGraph() {
    const [subgraph, setSubgraph] = useState<InsightGraphSubgraph | null>(null);
    const [loading, setLoading] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const [coverage, setCoverage] = useState<"complete" | "incomplete">("complete");
    const [privacyRevision, setPrivacyRevision] = useState(0);
    const lastOptsRef = useRef<LoadOpts | null>(null);
    const watermark = useRef<PrivacyPolicyStamp | null>(null);
    const serial = useRef(0);
    const ready = useRef<Promise<void> | null>(null);

    useLayoutEffect(() => {
        graphCache.clear();
        let live = true;
        let unsubscribe: (() => void) | undefined;
        ready.current = listenPrivacyPolicyChanges((stamp) => {
            const old = watermark.current;
            if (old && old.session === stamp.session && old.generation >= stamp.generation) return;
            watermark.current = stamp;
            ++serial.current;
            graphCache.clear();
            setPrivacyRevision((value) => value + 1);
            setSubgraph(null); setLoading(false); setError(null); setCoverage("incomplete");
        }).then((dispose) => { if (!live) dispose(); else unsubscribe = dispose; });
        return () => { live = false; ++serial.current; graphCache.clear(); unsubscribe?.(); };
    }, []);

    const valid = useCallback(<T,>(result: GraphRead<T>, request: number): boolean => {
        const stamp = result?.policy_stamp;
        const old = watermark.current;
        if (request !== serial.current || !stamp || (old && stamp.session === old.session && stamp.generation < old.generation)) return false;
        if (old && (stamp.session !== old.session || stamp.generation > old.generation)) {
            watermark.current = stamp;
            ++serial.current;
            graphCache.clear();
            setPrivacyRevision((value) => value + 1);
            setSubgraph(null); setLoading(false); setError(null); setCoverage("incomplete");
            return false;
        }
        watermark.current = stamp;
        return true;
    }, []);

    const acceptPolicyStamp = useCallback((stamp: PrivacyPolicyStamp): boolean =>
        valid({ value: null, policy_stamp: stamp, coverage: "incomplete" }, serial.current), [valid]);

    const load = useCallback(async (opts: LoadOpts) => {
        lastOptsRef.current = opts;
        const request = ++serial.current;
        setLoading(true); setError(null);
        try {
            if (!ready.current) throw new Error("Graph privacy listener not ready");
            await ready.current;
            if (request !== serial.current) return;
            const key = cacheKey(opts);
            const result = await graphCache.get(key, async () => {
                const fresh = await (opts.mode === "project" && opts.projectLabel?.trim()
                    ? getGraphForProject(opts.projectLabel.trim()) : getFullGraph());
                if (!valid(fresh, request)) throw new Error("Graph privacy status changed.");
                return fresh;
            });
            if (!valid(result, request)) return;
            setSubgraph(result.value); setCoverage(result.coverage);
        } catch (e) {
            if (request !== serial.current) return;
            setError(e instanceof Error ? e.message : "Graph load failed"); setSubgraph(null);
        } finally { if (request === serial.current) setLoading(false); }
    }, [valid]);

    const refresh = useCallback(async () => {
        const opts = lastOptsRef.current;
        if (!opts) return;
        graphCache.invalidate(cacheKey(opts));
        await load(opts);
    }, [load]);

    const fetchNodeDetail = useCallback(async (id: string) => {
        if (!ready.current) throw new Error("Graph privacy listener not ready");
        await ready.current;
        const request = serial.current;
        const result = await getNodeDetail(id);
        return valid(result, request) ? result.value : null;
    }, [valid]);
    const fetchPath = useCallback(async (from: string, to: string) => {
        if (!ready.current) throw new Error("Graph privacy listener not ready");
        await ready.current;
        const request = serial.current;
        const result = await findGraphPath(from, to);
        return valid(result, request) ? result.value : null;
    }, [valid]);
    const fetchGodNodes = useCallback(async (k: number) => {
        if (!ready.current) throw new Error("Graph privacy listener not ready");
        await ready.current;
        const request = serial.current;
        const result = await getGodNodes(k);
        return valid(result, request) ? result.value : null;
    }, [valid]);
    return { subgraph, loading, error, coverage, privacyRevision, acceptPolicyStamp, load, refresh, fetchNodeDetail, fetchPath, fetchGodNodes };
}
