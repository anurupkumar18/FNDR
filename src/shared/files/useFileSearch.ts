import { useEffect, useRef, useState } from "react";
import { filesSearch, type FileHit, type FileKind, type FilesPolicyStamp, type FilesSemanticStatus } from "@/shared/ipc/files";
import { listen } from "@tauri-apps/api/event";

/** The meaning search waits for typing to pause; word matches show at once. */
const PAUSE_MS = 250;

/**
 * "words": instant word matches while typing. "meaning": the full search.
 * "words_only": the full search ran on words alone (no model yet).
 */
export type FileSearchPhase = "words" | "meaning" | "words_only";

/**
 * Files search beside a memory search, the way DigUp answers: word matches
 * on every keystroke, then the full search once typing pauses. Its own
 * sequence, and quiet failure: a failed refinement keeps same-query word
 * matches. Without either result, an optional or disabled service stays empty.
 */
export function useFileSearch(query: string, enabled: boolean, limit: number, kinds?: FileKind[], observationContext?: string, timeFilter?: string | null, appFilter?: string | null) {
    const [hits, setHits] = useState<FileHit[]>([]);
    const [strong, setStrong] = useState(0);
    const [searching, setSearching] = useState(false);
    const [phase, setPhase] = useState<FileSearchPhase | null>(null);
    const [observationCoverageIncomplete, setObservationCoverageIncomplete] = useState(false);
    const [semanticStatus, setSemanticStatus] = useState<FilesSemanticStatus | null>(null);
    const seq = useRef(0);

    useEffect(() => {
        const trimmed = query.trim();
        const current = ++seq.current;
        let final = false;
        let wordsReady = false;
        let semanticFailed = false;
        let active = true;
        let newest: FilesPolicyStamp | null = null;
        let unlisten: (() => void) | undefined;
        let timer: number | undefined;
        const valid = (stamp?: FilesPolicyStamp) => stamp !== undefined &&
            (newest === null || (stamp.session === newest.session && stamp.generation >= newest.generation));
        if (!enabled || !trimmed) {
            setHits([]);
            setStrong(0);
            setSearching(false);
            setPhase(null);
            setSemanticStatus(null);
            setObservationCoverageIncomplete(false);
            return;
        }
        setHits([]);
        setStrong(0);
        setSemanticStatus(null);
        setObservationCoverageIncomplete(false);
        setSearching(true);
        void Promise.resolve().then(() => listen<FilesPolicyStamp>("privacy-policy-changed", (event) => {
            if (newest && newest.session === event.payload.session && event.payload.generation <= newest.generation) return;
            newest = event.payload;
            ++seq.current;
            setHits([]);
            setStrong(0);
            setSearching(false);
            setPhase(null);
            setSemanticStatus(null);
            setObservationCoverageIncomplete(false);
        })).then((unsubscribe) => {
            if (!active) { unsubscribe(); return; }
            unlisten = unsubscribe;
            (observationContext === undefined && !timeFilter && !appFilter ? filesSearch(trimmed, kinds, limit, true) : filesSearch(trimmed, kinds, limit, true, observationContext, timeFilter, appFilter))
                .then((result) => {
                    if (seq.current !== current || final || !valid(result.policy_stamp)) return;
                    newest = result.policy_stamp ?? null;
                    wordsReady = true;
                    setHits(result.hits);
                    setStrong(result.strong);
                    setObservationCoverageIncomplete(result.observation_coverage_incomplete ?? false);
                    setPhase(semanticFailed ? "words_only" : "words");
                }).catch(() => undefined);
            timer = window.setTimeout(() => {
                (observationContext === undefined && !timeFilter && !appFilter ? filesSearch(trimmed, kinds, limit) : filesSearch(trimmed, kinds, limit, undefined, observationContext, timeFilter, appFilter))
                    .then((result) => {
                        if (seq.current !== current || !valid(result.policy_stamp)) return;
                        newest = result.policy_stamp ?? null;
                        final = true;
                        setHits(result.hits);
                        setStrong(result.strong);
                        setObservationCoverageIncomplete(result.observation_coverage_incomplete ?? false);
                        setSemanticStatus(result.semantic_status ?? null);
                        setPhase(result.meaning ? "meaning" : "words_only");
                        setSearching(false);
                    }).catch(() => {
                        if (seq.current !== current) return;
                        semanticFailed = true;
                        if (wordsReady) setPhase("words_only");
                        else { setHits([]); setStrong(0); setPhase(null); }
                        setSearching(false);
                    });
            }, PAUSE_MS);
        }).catch(() => { if (active) setSearching(false); });
        return () => {
            active = false;
            if (timer !== undefined) window.clearTimeout(timer);
            unlisten?.();
            ++seq.current;
        };
    }, [query, enabled, limit, kinds, observationContext, timeFilter, appFilter]);

    return { hits, strong, searching, phase, semanticStatus, observationCoverageIncomplete };
}
