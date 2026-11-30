import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { filesThumbnails, type FilesPolicyStamp } from "@/shared/ipc/files";

/** Cached thumbnails are cleared whenever the current privacy policy changes. */
export function useThumbnails(paths: string[], pixels?: number): Record<string, string> {
    const [thumbnails, setThumbnails] = useState<Record<string, string>>({});
    const [ready, setReady] = useState(false);
    const [generation, setGeneration] = useState(0);
    const latest = useRef<FilesPolicyStamp | null>(null);
    const serial = useRef(0);
    const asked = useRef(new Set<string>());
    const key = paths.join("\n");
    useEffect(() => {
        let active = true;
        let unlisteners: (() => void)[] = [];
        let retry: number | undefined;
        void Promise.resolve().then(() => Promise.all([listen<FilesPolicyStamp>("privacy-policy-changed", (event) => {
            const previous = latest.current;
            if (previous && previous.session === event.payload.session && event.payload.generation <= previous.generation) return;
            latest.current = event.payload;
            ++serial.current;
            asked.current.clear();
            setThumbnails({});
            setGeneration((value) => value + 1);
        }), listen("files://source-changed", () => {
            ++serial.current;
            asked.current.clear();
            setThumbnails({});
            if (retry !== undefined) window.clearTimeout(retry);
            retry = window.setTimeout(() => setGeneration((value) => value + 1), 4000);
        })])).then((unsubscribes) => {
            if (!active) { unsubscribes.forEach((unsubscribe) => unsubscribe()); return; }
            unlisteners = unsubscribes;
            setReady(true);
        }).catch(() => { if (active) setReady(false); });
        return () => { active = false; if (retry !== undefined) window.clearTimeout(retry); unlisteners.forEach((unsubscribe) => unsubscribe()); };
    }, []);
    useEffect(() => {
        if (!ready) return;
        let live = true;
        const requestSerial = serial.current;
        const wanted = paths.filter((path) => !asked.current.has(path));
        if (!wanted.length) return;
        wanted.forEach((path) => asked.current.add(path));
        filesThumbnails(wanted, pixels).then((result) => {
            const stamp = result.policy_stamp;
            const current = latest.current;
            if (!live || requestSerial !== serial.current || !stamp || (current && (stamp.session !== current.session || stamp.generation < current.generation))) return;
            latest.current = stamp;
            setThumbnails((value) => ({ ...value, ...result.value }));
        }).catch(() => wanted.forEach((path) => asked.current.delete(path)));
        return () => { live = false; wanted.forEach((path) => asked.current.delete(path)); };
    }, [key, pixels, ready, generation]);
    return thumbnails;
}
