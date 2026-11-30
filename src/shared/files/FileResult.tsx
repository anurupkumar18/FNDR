import { useEffect, useRef, useState } from "react";
import { filesClip, filesPassage, filesPreview, filesReveal, type FileHit, type FilesPolicyStamp } from "@/shared/ipc/files";
import { listen } from "@tauri-apps/api/event";
import {
    clock,
    excerptParts,
    fileDetails,
    fileFolder,
    fileName,
    hasPreview,
    hitLine,
    hitMoment,
    hitPage,
    hitPlace,
    kindLabel,
    matchReason,
    queryWords,
} from "./fileHit";
import { dragOutHandlers } from "./dragOut";
import "./FileResult.css";

interface FileResultProps {
    hit: FileHit;
    id: string;
    selected: boolean;
    /** Ranked below the strong matches. */
    weaker?: boolean;
    /** Quick Look's thumbnail, as a data URL; the kind shows until it comes. */
    thumbnail?: string;
    onSelect: () => void;
    onOpen: () => void;
    /** Class names of the surface's own result rows, so a file row looks like its neighbours. */
    className?: string;
}

/** One found file: its name, kind and place, the words that matched, where it lives. */
export function FileResult({ hit, id, selected, weaker, thumbnail, onSelect, onOpen, className }: FileResultProps) {
    const place = hitPlace(hit);
    const [failedThumbnail, setFailedThumbnail] = useState<string | null>(null);
    const usableThumbnail = thumbnail && thumbnail !== failedThumbnail ? thumbnail : undefined;
    return (
        <button
            id={id}
            type="button"
            role="option"
            aria-selected={selected}
            data-selected={selected}
            data-weaker={weaker || undefined}
            className={`file-result ${className ?? ""}`}
            data-thumbnail={usableThumbnail !== undefined || undefined}
            onMouseEnter={onSelect}
            onClick={onOpen}
            {...dragOutHandlers(hit.path, usableThumbnail)}
        >
            {usableThumbnail !== undefined && (
                <img className="file-result-thumbnail" src={usableThumbnail} alt="" aria-hidden draggable={false} onError={() => setFailedThumbnail(usableThumbnail)} />
            )}
            <span className="file-result-title">
                <span className="file-result-kind" data-kind={hit.kind}>
                    {kindLabel(hit.kind)}
                </span>
                {fileName(hit.path)}
                {place && <span className="file-result-place">{place}</span>}
            </span>
            {hit.excerpt && (
                <span className="file-result-excerpt">Indexed passage:{" "}
                    {excerptParts(hit.excerpt).map((part, index) =>
                        part.marked ? <mark key={index}>{part.text}</mark> : <span key={index}>{part.text}</span>,
                    )}
                </span>
            )}
            {hit.observed_path_at_ms != null && <span className="file-result-folder">Indexed file result. This path was observed {new Date(hit.observed_path_at_ms).toLocaleDateString()}; the file may have changed.</span>}
            <span className="file-result-folder">{fileFolder(hit.path)}</span>
        </button>
    );
}

/** The words of `text` the query has, marked, for a passage. */
function marked(text: string, words: string[]) {
    if (!words.length) return text;
    const pattern = new RegExp(`(${words.map((word) => word.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")).join("|")})`, "giu");
    return text.split(pattern).map((part, index) => (index % 2 ? <mark key={index}>{part}</mark> : part));
}

/**
 * DigUp's preview pane, at the page or moment: the picture, the matched page
 * or frame; a recording or video played from where it matched; the passage
 * or the lines of code; then what the file is, where it lives (click for
 * Finder) and why it is here.
 */
export function FilePreview({ hit, query = "", onClose }: { hit: FileHit; query?: string; onClose: () => void }) {
    const [imageResult, setImageResult] = useState<{ hit: FileHit; value: string } | null>(null);
    const image = imageResult?.hit === hit ? imageResult.value : null;
    const [failed, setFailed] = useState(false);
    const [passageResult, setPassageResult] = useState<{ hit: FileHit; text: string } | null>(null);
    const passage = passageResult?.hit === hit ? passageResult.text : null;
    const [passageUnavailable, setPassageUnavailable] = useState(false);
    const [clipResult, setClipResult] = useState<{ hit: FileHit; value: string } | null>(null);
    const clip = clipResult?.hit === hit ? clipResult.value : null;
    const [clipState, setClipState] = useState<"idle" | "loading" | "failed">("idle");
    const [policyReadyFor, setPolicyReadyFor] = useState<FileHit | null>(null);
    const policyReady = policyReadyFor === hit;
    const policySerial = useRef(0);
    const policyWatermark = useRef<FilesPolicyStamp | null>(null);
    const moment = hitMoment(hit);
    const playable = (hit.kind === "audio" || hit.kind === "video") && moment !== undefined;
    const textual = hit.kind === "code" || hit.kind === "doc" || hit.kind === "pdf";

    useEffect(() => {
        let live = true;
        let unlisteners: (() => void)[] = [];
        policyWatermark.current = null;
        const serial = ++policySerial.current;
        const valid = (stamp?: FilesPolicyStamp) => {
            const newest = policyWatermark.current;
            if (!live || policySerial.current !== serial || !stamp || (newest && (stamp.session !== newest.session || stamp.generation < newest.generation))) return false;
            policyWatermark.current = stamp;
            return true;
        };
        setImageResult(null);
        setFailed(false);
        setClipResult(null);
        setClipState("idle");
        setPassageResult(null);
        setPassageUnavailable(false);
        setPolicyReadyFor(null);
        const clearSource = () => {
            ++policySerial.current;
            setImageResult(null);
            setClipResult(null);
            setPassageResult(null);
            setPassageUnavailable(true);
            setPolicyReadyFor(null);
        };
        void Promise.resolve().then(() => Promise.all([listen<FilesPolicyStamp>("privacy-policy-changed", (event) => {
            const previous = policyWatermark.current;
            if (previous && previous.session === event.payload.session && event.payload.generation <= previous.generation) return;
            policyWatermark.current = event.payload;
            clearSource();
        }), listen("files://source-changed", clearSource)])).then((unsubscribes) => {
            if (!live) { unsubscribes.forEach((unsubscribe) => unsubscribe()); return; }
            unlisteners = unsubscribes;
            if (policySerial.current !== serial) return;
            setPolicyReadyFor(hit);
            if (hasPreview(hit.kind)) {
                void filesPreview(hit.path, hit.kind, hitPage(hit), moment)
                    .then((result) => { if (valid(result.policy_stamp)) setImageResult({ hit, value: result.value }); })
                    .catch(() => { if (live) setFailed(true); });
            }
            if (textual) {
                void filesPassage(hit.path, hit.segment_id, hit.provenance)
                    .then((result) => {
                        if (!valid(result.policy_stamp)) return;
                        setPassageResult(result.text === null ? null : { hit, text: result.text });
                        setPassageUnavailable(result.text === null);
                    }).catch(() => { if (live) setPassageUnavailable(true); });
            }
        }).catch(() => { if (live) { setFailed(true); setPassageUnavailable(true); } });
        return () => {
            live = false;
            ++policySerial.current;
            unlisteners.forEach((unsubscribe) => unsubscribe());
        };
    }, [hit]);

    // A clip that arrives after the preview moved to another file is dropped.
    const shown = useRef(hit);
    shown.current = hit;
    const play = () => {
        if (moment === undefined || !policyReady) return;
        const asked = hit;
        const serial = policySerial.current;
        setClipState("loading");
        filesClip(hit.path, hit.kind, moment)
            .then((result) => {
                const stamp = result.policy_stamp;
                const newest = policyWatermark.current;
                if (shown.current !== asked || policySerial.current !== serial || !stamp || (newest && (stamp.session !== newest.session || stamp.generation < newest.generation))) return;
                policyWatermark.current = stamp;
                setClipResult({ hit: asked, value: result.value });
                setClipState("idle");
            })
            .catch(() => shown.current === asked && setClipState("failed"));
    };

    const words = queryWords(query);
    const firstLine = hit.kind === "code" && hit.segment === "lines" ? Math.max(1, Math.round(hit.loc ?? 1)) : null;
    const focus = hitLine(hit);
    const span = moment !== undefined ? `${clock(moment)} – ${clock(hit.loc_end ?? moment + 30)}` : null;

    return (
        <div className="file-preview" role="region" aria-label={`Preview of ${fileName(hit.path)}`}>
            <div className="file-preview-header">
                <span>
                    {fileName(hit.path)}
                    {hitPlace(hit) && <span className="file-result-place">{hitPlace(hit)}</span>}
                </span>
                <button type="button" className="file-preview-close" onClick={onClose} aria-label="Close preview">
                    ×
                </button>
            </div>
            {image && <img className="file-preview-image" src={image} alt="" />}
            {!image && !failed && hasPreview(hit.kind) && (
                <div className="file-preview-loading" aria-hidden />
            )}
            {playable && (
                <div className="file-preview-play">
                    {clip ? (
                        hit.kind === "video" ? (
                            <video className="file-preview-media" src={clip} controls autoPlay />
                        ) : (
                            <audio className="file-preview-media" src={clip} controls autoPlay />
                        )
                    ) : (
                        <button type="button" className="file-preview-button" onClick={play} disabled={clipState === "loading" || !policyReady}>
                            {clipState === "loading" ? "Getting it ready…" : `Play from ${clock(moment)}`}
                        </button>
                    )}
                    {span && <span className="file-preview-span">{span}</span>}
                    {clipState === "failed" && <span className="file-preview-span">It won’t play here. Open the file instead.</span>}
                </div>
            )}
            {passage && <span className="file-preview-span">Indexed passage</span>}
            {passage && firstLine !== null ? (
                <pre className="file-preview-code" aria-label="The lines that matched">
                    {passage.split("\n").map((line, index) => (
                        <span key={index} className="file-preview-line" data-focus={firstLine + index === focus || undefined}>
                            <span className="file-preview-number">{firstLine + index}</span>
                            {marked(line, words)}
                            {"\n"}
                        </span>
                    ))}
                </pre>
            ) : passage ? (
                <p className="file-preview-text">{marked(passage, words)}</p>
            ) : null}
            {textual && passageUnavailable && (
                <p className="file-preview-text">This passage is no longer available. Search again for the current file.</p>
            )}
            {failed && !passage && !playable && !textual && (
                <p className="file-preview-text">
                    {hit.excerpt ? excerptParts(hit.excerpt).map((part) => part.text).join("") : "No preview for this file."}
                </p>
            )}
            <div className="file-preview-about">
                <button
                    type="button"
                    className="file-preview-folder"
                    title="Show in Finder"
                    onClick={() => void filesReveal(hit.path).catch(() => undefined)}
                >
                    {fileFolder(hit.path)}
                </button>
                <span>{fileDetails(hit)}</span>
                <span className="file-preview-why">{matchReason(hit)}</span>
                {hit.excerpt && !textual && !passage && (
                    <span className="file-preview-excerpt">
                        {excerptParts(hit.excerpt).map((part, index) =>
                            part.marked ? <mark key={index}>{part.text}</mark> : <span key={index}>{part.text}</span>,
                        )}
                    </span>
                )}
            </div>
        </div>
    );
}
