import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { filesThumbnails, type FilesPolicyStamp } from "@/shared/ipc/files";

/** Cached thumbnails are cleared whenever the current privacy policy changes. */
export function useThumbnails(paths: string[], pixels?: number): Record<string, string> {
    const [thumbnails, setThumbnails] = useState<Record<string, string>>({});
    const [ready, setReady] = useState(false);
    const [generation, setGeneration] = useState(0);
    const latest = useRef<FilesPolicyStamp | null>(null);
    const asked = useRef(new Set<string>());
    const key = paths.join("\n");
    useEffect(() => {
        let active = true;
        let unlisten: (() => void) | undefined;
        void Promise.resolve().then(() => listen<FilesPolicyStamp>("privacy-policy-changed", (event) => {
            const previous = latest.current;
            if (previous && previous.session === event.payload.session && event.payload.generation <= previous.generation) return;
            latest.current = event.payload;
            asked.current.clear();
            setThumbnails({});
            setGeneration((value) => value + 1);
        })).then((unsubscribe) => {
            if (!active) { unsubscribe(); return; }
            unlisten = unsubscribe;
            setReady(true);
        }).catch(() => { if (active) setReady(false); });
        return () => { active = false; unlisten?.(); };
    }, []);
    useEffect(() => {
        if (!ready) return;
        let live = true;
        const wanted = paths.filter((path) => !asked.current.has(path));
        if (!wanted.length) return;
        wanted.forEach((path) => asked.current.add(path));
        filesThumbnails(wanted, pixels).then((result) => {
            const stamp = result.policy_stamp;
            const current = latest.current;
            if (!live || !stamp || (current && (stamp.session !== current.session || stamp.generation < current.generation))) return;
            latest.current = stamp;
            setThumbnails((value) => ({ ...value, ...result.value }));
        }).catch(() => wanted.forEach((path) => asked.current.delete(path)));
        return () => { live = false; wanted.forEach((path) => asked.current.delete(path)); };
    }, [key, pixels, ready, generation]);
    return thumbnails;
}
