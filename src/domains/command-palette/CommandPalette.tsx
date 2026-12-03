// Inspired by CC's BashTool permission gating + command dispatch pattern.
// A global Cmd+K palette that surfaces every action in FNDR with fuzzy search,
// keyboard navigation, and a confirmation gate for destructive operations.
import { useCallback, useEffect, useRef, useState } from "react";
import { motion } from "framer-motion";
import { open as shellOpen } from "@tauri-apps/plugin-shell";
import { motionTokens } from "@/shared/motion";
import {
    MemoryCard,
    deleteMemory,
    openOmnibar,
    pauseCapture,
    resumeCapture,
    toggleNotchHud,
} from "@/shared/ipc/tauri";
import { Icon, type IconName } from "@/shared/components/atoms";
import "./CommandPalette.css";

// ── Types ─────────────────────────────────────────────────────────────────────

type CommandCategory = "navigate" | "smart" | "memory" | "capture" | "destructive";

interface Command {
    id: string;
    label: string;
    description: string;
    category: CommandCategory;
    keywords?: string[];
    // Requires confirmation before executing (mirrors CC's permission gate)
    requiresConfirm?: boolean;
    confirmMessage?: string;
    // Only shown when a memory is selected
    memoryOnly?: boolean;
    // Shown only when no query is active
    globalOnly?: boolean;
    /** The global shortcut that does the same thing outside the palette. */
    shortcut?: string;
    run: (ctx: CommandContext) => void | Promise<void>;
}

/** Same icons as the sidebar, so a destination looks the same in both. */
const COMMAND_ICONS: Partial<Record<string, IconName>> = {
    "go-home": "home",
    "ask-fndr": "search",
    wrapped: "calendar",
    "hermes-agent": "bot",
    "screen-guide": "pointer",
    "notch-do": "zap",
    "find-files": "hard-drive",
    "memory-cards": "archive",
    "knowledge-graph": "network",
    "daily-outputs": "file-text",
    "trust-settings": "shield",
    stats: "bar-chart",
    "engine-metrics": "cpu",
    "privacy-proof": "eye-off",
    todo: "check-square",
    meetings: "mic",
    "pause-capture": "eye-off",
    "resume-capture": "monitor",
    "open-url": "globe",
    "find-similar": "sparkles",
    "delete-memory": "trash",
};

interface CommandContext {
    selectedMemory: MemoryCard | null;
    query: string;
    onOpenPanel: (panel: PanelKey) => void;
    onSearch: (q: string) => void;
    onSearchApp: (app: string) => void;
    onClearSearch: () => void;
    onDeleteMemory: (id: string) => void;
    onGoHome: () => void;
    onOpenSettings: () => void;
    isCapturePaused: boolean;
}

export type PanelKey =
    | "memoryCards"
    | "knowledgeGraph"
    | "stats"
    | "todo"
    | "meeting"
    | "dailySummary"
    | "outputs"
    | "wrapped"
    | "searchHistory"
    | "focusSession"
    | "ask"
    | "timeTracking"
    | "focusMode"
    | "screenGuide"
    | "engineMetrics"
    | "privacyProof"
    | "agent";

// Alpha mode deliberately exposes only the evidence-bearing paths. The full
// registry remains intact for later milestones; this list is the single source
// of truth for the reduced command palette.
export const DEMO_COMMAND_IDS = [
    "go-home",
    "ask-fndr",
    "notch-do",
    "find-files",
    "memory-cards",
    "daily-outputs",
    "trust-settings",
    "screen-guide",
    "hermes-agent",
    "stats",
    "todo",
    "wrapped",
    "privacy-proof",
    "engine-metrics",
    "pause-capture",
    "resume-capture",
] as const;

export function isDemoCommand(commandId: string): boolean {
    return (DEMO_COMMAND_IDS as readonly string[]).includes(commandId);
}

// ── Command registry ──────────────────────────────────────────────────────────

const COMMANDS: Command[] = [
    // Navigate
    {
        id: "go-home",
        label: "Home",
        description: "Back to your greeting and universal memory search",
        category: "navigate",
        keywords: ["home", "start", "timeline", "recent"],
        run: ({ onGoHome }) => onGoHome(),
    },
    {
        id: "ask-fndr",
        label: "Search & Ask FNDR",
        description: "Search local memories or get a cited answer from the same evidence",
        category: "navigate",
        keywords: ["search", "ask", "question", "answer", "context"],
        run: ({ onOpenPanel }) => onOpenPanel("ask"),
    },
    {
        id: "notch-do",
        label: "Notch Do",
        description: "Say or type what to do on your Mac; FNDR plans it in the notch",
        category: "navigate",
        keywords: ["notch", "do", "act", "operate", "voice", "automate", "computer"],
        shortcut: "⌥N",
        run: async () => { await toggleNotchHud(); },
    },
    {
        id: "find-files",
        label: "Find files",
        description: "Search files on this Mac by name or by what is inside them",
        category: "navigate",
        keywords: ["files", "finder", "documents", "pdf", "spotlight", "open"],
        shortcut: "⌥Space",
        run: async () => { await openOmnibar(); },
    },
    {
        id: "wrapped",
        label: "FNDR Review",
        description: "Review captured activity by day, week, or month",
        category: "navigate",
        keywords: ["day", "month", "summary", "week", "recap", "wrapped", "review"],
        run: ({ onOpenPanel }) => onOpenPanel("wrapped"),
    },
    {
        id: "focus-session",
        label: "Focus Session",
        description: "See what you're working on right now",
        category: "navigate",
        keywords: ["context", "current", "active", "now"],
        run: ({ onOpenPanel }) => onOpenPanel("focusSession"),
    },
    {
        id: "hermes-agent",
        label: "Hermes Agent",
        description: "Chat with the FNDR agent on Ollama, OpenRouter, or your ChatGPT plan",
        category: "navigate",
        keywords: ["hermes", "agent", "chatgpt", "codex", "openai", "assistant"],
        run: ({ onOpenPanel }) => onOpenPanel("agent"),
    },
    {
        id: "screen-guide",
        label: "Screen Guide",
        description: "Ask about the main display with voice or text",
        category: "navigate",
        keywords: ["screen", "voice", "cursor", "help", "guide"],
        run: ({ onOpenPanel }) => onOpenPanel("screenGuide"),
    },
    {
        id: "memory-cards",
        label: "Memory Vault",
        description: "Browse and review memories captured from your activity",
        category: "navigate",
        keywords: ["browse", "all", "cards", "memories", "vault"],
        run: ({ onOpenPanel }) => onOpenPanel("memoryCards"),
    },
    {
        id: "knowledge-graph",
        label: "Knowledge Graph",
        description: "Explore hierarchical memory connections",
        category: "navigate",
        keywords: ["graph", "knowledge", "hierarchy", "connections", "second brain"],
        run: ({ onOpenPanel }) => onOpenPanel("knowledgeGraph"),
    },
    {
        id: "daily-outputs",
        label: "Daily outputs",
        description: "Make a cited standup, weekly status or timesheet",
        category: "navigate",
        keywords: ["standup", "timesheet", "weekly", "status", "export"],
        run: ({ onOpenPanel }) => onOpenPanel("outputs"),
    },
    {
        id: "trust-settings",
        label: "Trust & Settings",
        description: "Manage capture, privacy, permissions, models, and appearance",
        category: "navigate",
        keywords: ["settings", "trust", "privacy", "capture", "permissions", "models"],
        run: ({ onOpenSettings }) => onOpenSettings(),
    },
    {
        id: "search-history",
        label: "Search History",
        description: "Re-run a previous query",
        category: "navigate",
        keywords: ["history", "previous", "past", "recent"],
        run: ({ onOpenPanel }) => onOpenPanel("searchHistory"),
    },
    {
        id: "time-tracking",
        label: "Time Tracking",
        description: "See today's screen-time breakdown by app",
        category: "smart",
        keywords: ["time", "usage", "productivity", "apps", "screen"],
        run: ({ onOpenPanel }) => onOpenPanel("timeTracking"),
    },
    {
        id: "focus-mode",
        label: "Focus Mode",
        description: "Set a focus task — FNDR alerts you when you drift",
        category: "smart",
        keywords: ["focus", "drift", "distraction", "task", "goal"],
        run: ({ onOpenPanel }) => onOpenPanel("focusMode"),
    },
    {
        id: "stats",
        label: "Stats",
        description: "Review capture activity, rhythms, and signal quality",
        category: "navigate",
        keywords: ["statistics", "data", "analytics", "usage"],
        run: ({ onOpenPanel }) => onOpenPanel("stats"),
    },
    {
        id: "engine-metrics",
        label: "Engine diagnostics",
        description: "Developer troubleshooting for capture, search, and system performance",
        category: "navigate",
        keywords: ["metrics", "performance", "latency", "p50", "p95", "pipeline"],
        run: ({ onOpenPanel }) => onOpenPanel("engineMetrics"),
    },
    {
        id: "privacy-proof",
        label: "Privacy Activity",
        description: "Review this app session's capture skips and recorded network activity",
        category: "navigate",
        keywords: ["privacy", "proof", "egress", "skip", "blocklist"],
        run: ({ onOpenPanel }) => onOpenPanel("privacyProof"),
    },
    {
        id: "todo",
        label: "To-dos",
        description: "View tasks, reminders and follow-ups",
        category: "navigate",
        keywords: ["task", "todo", "reminder", "followup"],
        run: ({ onOpenPanel }) => onOpenPanel("todo"),
    },
    {
        id: "meetings",
        label: "Meeting Recorder",
        description: "Record and transcribe a meeting",
        category: "navigate",
        keywords: ["record", "transcript", "zoom", "call", "audio"],
        run: ({ onOpenPanel }) => onOpenPanel("meeting"),
    },
    // Smart / search
    {
        id: "search-coding",
        label: "Find: Code sessions",
        description: "Search all coding activity",
        category: "smart",
        keywords: ["code", "editor", "programming", "find"],
        run: ({ onSearch }) => onSearch("function class import export const def"),
    },
    {
        id: "search-errors",
        label: "Find: Errors & bugs",
        description: "Surface recent debugging sessions",
        category: "smart",
        keywords: ["error", "bug", "exception", "debug", "traceback"],
        run: ({ onSearch }) => onSearch("error exception failed traceback stack trace"),
    },
    {
        id: "search-meetings",
        label: "Find: Meeting context",
        description: "Search meeting and call captures",
        category: "smart",
        keywords: ["meeting", "zoom", "call", "agenda", "notes"],
        run: ({ onSearch }) => onSearch("meeting zoom meet teams call agenda"),
    },
    {
        id: "search-reading",
        label: "Find: Articles I read",
        description: "Surface browser reading sessions",
        category: "smart",
        keywords: ["article", "blog", "reading", "browser"],
        run: ({ onSearch }) => onSearch("article blog post read reading research"),
    },
    {
        id: "clear-search",
        label: "Clear search",
        description: "Reset the current query and filters",
        category: "navigate",
        keywords: ["reset", "clear", "home"],
        run: ({ onClearSearch }) => onClearSearch(),
    },
    // Capture controls
    {
        id: "pause-capture",
        label: "Pause capture",
        description: "Stop new screen capture until you explicitly resume",
        category: "capture",
        keywords: ["pause", "stop", "privacy", "incognito"],
        requiresConfirm: true,
        confirmMessage: "Pause screen capture? FNDR will stay paused after relaunch until you resume.",
        run: async () => { await pauseCapture(); },
    },
    {
        id: "resume-capture",
        label: "Resume capture",
        description: "Resume screen recording",
        category: "capture",
        keywords: ["resume", "start", "record"],
        run: async () => { await resumeCapture(); },
    },
    // Memory-specific (only shown when a memory is selected)
    {
        id: "open-url",
        label: "Open URL",
        description: "Open this memory's URL in the browser",
        category: "memory",
        memoryOnly: true,
        keywords: ["open", "browser", "link", "url"],
        run: async ({ selectedMemory }) => {
            if (selectedMemory?.url) {
                await shellOpen(selectedMemory.url);
            }
        },
    },
    {
        id: "find-similar",
        label: "Find similar memories",
        description: "Search for memories related to this one",
        category: "memory",
        memoryOnly: true,
        keywords: ["similar", "related", "find"],
        run: ({ selectedMemory, onSearch, onSearchApp }) => {
            if (!selectedMemory) return;
            const terms = selectedMemory.title.split(/\s+/).slice(0, 4).join(" ");
            if (terms) onSearch(terms);
            else onSearchApp(selectedMemory.app_name);
        },
    },
    {
        id: "copy-memory-text",
        label: "Copy memory text",
        description: "Copy this memory's content to clipboard",
        category: "memory",
        memoryOnly: true,
        keywords: ["copy", "clipboard", "text"],
        run: async ({ selectedMemory }) => {
            if (selectedMemory) {
                await navigator.clipboard.writeText(selectedMemory.summary);
            }
        },
    },
    {
        id: "delete-memory",
        label: "Delete this memory",
        description: "Permanently remove from FNDR",
        category: "destructive",
        memoryOnly: true,
        requiresConfirm: true,
        confirmMessage: "Delete this memory? This cannot be undone.",
        keywords: ["delete", "remove", "forget"],
        run: async ({ selectedMemory, onDeleteMemory }) => {
            if (!selectedMemory) return;
            const ok = await deleteMemory(selectedMemory.id);
            if (ok) onDeleteMemory(selectedMemory.id);
        },
    },
];

const CATEGORY_ORDER: CommandCategory[] = ["navigate", "smart", "memory", "capture", "destructive"];

const CATEGORY_ICONS: Record<CommandCategory, IconName> = {
    navigate: "home",
    smart: "search",
    memory: "sparkles",
    capture: "monitor",
    destructive: "trash",
};

const CATEGORY_LABELS: Record<CommandCategory, string> = {
    navigate: "Go to",
    smart: "Smart actions",
    memory: "This memory",
    capture: "Capture",
    destructive: "Danger zone",
};

// ── Fuzzy match ───────────────────────────────────────────────────────────────

function score(command: Command, query: string): number {
    if (!query) return 1;
    const q = query.toLowerCase();
    const label = command.label.toLowerCase();
    const desc = command.description.toLowerCase();
    const kw = (command.keywords ?? []).join(" ").toLowerCase();

    if (label.startsWith(q)) return 100;
    if (label.includes(q)) return 80;
    if (kw.includes(q)) return 60;
    if (desc.includes(q)) return 40;

    // Character subsequence match
    let ci = 0;
    for (const ch of q) {
        const idx = label.indexOf(ch, ci);
        if (idx === -1) return 0;
        ci = idx + 1;
    }
    return 20;
}

// ── Component ─────────────────────────────────────────────────────────────────

interface CommandPaletteProps {
    isOpen: boolean;
    onClose: () => void;
    selectedMemory: MemoryCard | null;
    context: Omit<CommandContext, "selectedMemory">;
    demoOnly?: boolean;
    developerMode?: boolean;
}

export function CommandPalette({
    isOpen,
    onClose,
    selectedMemory,
    context,
    demoOnly = false,
    developerMode = false,
}: CommandPaletteProps) {
    const [query, setQuery] = useState("");
    const [activeIdx, setActiveIdx] = useState(0);
    const [pendingCommand, setPendingCommand] = useState<Command | null>(null);
    const [running, setRunning] = useState<string | null>(null);
    const [feedback, setFeedback] = useState<string | null>(null);
    const inputRef = useRef<HTMLInputElement>(null);
    const listRef = useRef<HTMLDivElement>(null);
    const modalRef = useRef<HTMLDivElement>(null);
    const previouslyFocusedRef = useRef<HTMLElement | null>(null);
    const wasOpenRef = useRef(false);
    const commandRanRef = useRef(false);

    const ctx: CommandContext = { ...context, selectedMemory };

    // Filter + sort commands
    const visible = COMMANDS.filter((cmd) => {
        if (demoOnly && !isDemoCommand(cmd.id)) return false;
        if (cmd.id === "engine-metrics" && !developerMode) return false;
        if (cmd.memoryOnly && !selectedMemory) return false;
        if (cmd.id === "pause-capture" && ctx.isCapturePaused) return false;
        if (cmd.id === "resume-capture" && !ctx.isCapturePaused) return false;
        const s = score(cmd, query);
        return s > 0;
    }).sort((a, b) => {
        const scoreDifference = score(b, query) - score(a, query);
        if (scoreDifference !== 0 || !demoOnly) return scoreDifference;
        return DEMO_COMMAND_IDS.indexOf(a.id as (typeof DEMO_COMMAND_IDS)[number])
            - DEMO_COMMAND_IDS.indexOf(b.id as (typeof DEMO_COMMAND_IDS)[number]);
    });

    // Group by category (only show categories that have results)
    const groups: { category: CommandCategory; commands: Command[] }[] = [];
    for (const cat of CATEGORY_ORDER) {
        const cmds = visible.filter((c) => c.category === cat);
        if (cmds.length > 0) groups.push({ category: cat, commands: cmds });
    }

    const flatVisible = groups.flatMap((g) => g.commands);

    // Reset state on open
    useEffect(() => {
        if (isOpen) {
            previouslyFocusedRef.current = document.activeElement instanceof HTMLElement
                ? document.activeElement
                : null;
            wasOpenRef.current = true;
            commandRanRef.current = false;
            setQuery("");
            setActiveIdx(0);
            setPendingCommand(null);
            setFeedback(null);
            const focusTimer = window.setTimeout(() => inputRef.current?.focus(), 30);
            return () => window.clearTimeout(focusTimer);
        }
        if (wasOpenRef.current) {
            if (!commandRanRef.current && previouslyFocusedRef.current?.isConnected) {
                previouslyFocusedRef.current.focus();
            }
            wasOpenRef.current = false;
        }
    }, [isOpen]);

    useEffect(() => {
        if (!isOpen) return;
        const trapTab = (event: KeyboardEvent) => {
            if (event.key !== "Tab") return;
            const focusable = Array.from(
                modalRef.current?.querySelectorAll<HTMLElement>(
                    'button:not([disabled]), input:not([disabled]), [href], [tabindex]:not([tabindex="-1"])',
                ) ?? [],
            );
            if (focusable.length === 0) return;
            const first = focusable[0];
            const last = focusable[focusable.length - 1];
            if (!modalRef.current?.contains(document.activeElement)) {
                event.preventDefault();
                (event.shiftKey ? last : first).focus();
            } else if (event.shiftKey && document.activeElement === first) {
                event.preventDefault();
                last.focus();
            } else if (!event.shiftKey && document.activeElement === last) {
                event.preventDefault();
                first.focus();
            }
        };
        document.addEventListener("keydown", trapTab, true);
        return () => document.removeEventListener("keydown", trapTab, true);
    }, [isOpen]);

    // Keep activeIdx in bounds
    useEffect(() => {
        setActiveIdx((prev) => Math.min(prev, Math.max(flatVisible.length - 1, 0)));
    }, [flatVisible.length]);

    // Scroll active item into view
    useEffect(() => {
        const active = listRef.current?.querySelector(`[data-idx="${activeIdx}"]`);
        if (active instanceof HTMLElement && typeof active.scrollIntoView === "function") {
            active.scrollIntoView({ block: "nearest" });
        }
    }, [activeIdx]);

    const runCommand = useCallback(async (cmd: Command) => {
        setRunning(cmd.id);
        try {
            await cmd.run(ctx);
            commandRanRef.current = true;
            setFeedback(`Done: ${cmd.label}`);
            setTimeout(() => {
                setFeedback(null);
                onClose();
            }, 600);
        } catch (err) {
            console.error("Command failed:", err);
            const msg = err instanceof Error ? err.message : String(err);
            setFeedback(`Failed: ${msg}`);
            setTimeout(() => setFeedback(null), 2500);
        } finally {
            setRunning(null);
        }
    }, [ctx, onClose]);

    const executeCommand = useCallback(async (cmd: Command) => {
        if (cmd.requiresConfirm) {
            setPendingCommand(cmd);
            return;
        }
        await runCommand(cmd);
    }, [runCommand]);

    const confirmAndRun = useCallback(async () => {
        if (!pendingCommand) return;
        const cmd = pendingCommand;
        setPendingCommand(null);
        await runCommand(cmd);
    }, [pendingCommand, runCommand]);

    const handleKey = useCallback((e: React.KeyboardEvent) => {
        if (e.key === "Escape") {
            if (pendingCommand) { setPendingCommand(null); return; }
            onClose();
            return;
        }
        if (e.key === "ArrowDown") {
            e.preventDefault();
            setActiveIdx((i) => Math.min(i + 1, flatVisible.length - 1));
        }
        if (e.key === "ArrowUp") {
            e.preventDefault();
            setActiveIdx((i) => Math.max(i - 1, 0));
        }
        if (e.key === "Enter") {
            e.preventDefault();
            if (pendingCommand) { void confirmAndRun(); return; }
            const cmd = flatVisible[activeIdx];
            if (cmd) void executeCommand(cmd);
        }
    }, [activeIdx, flatVisible, pendingCommand, confirmAndRun, executeCommand, onClose]);

    if (!isOpen) return null;

    return (
        <div className="cp-overlay" onClick={onClose}>
            <div
                ref={modalRef}
                className="cp-modal"
                onClick={(e) => e.stopPropagation()}
                onKeyDown={handleKey}
                role="dialog"
                aria-modal="true"
                aria-label="FNDR command palette"
            >
                {/* Search bar */}
                <div className="cp-search-row">
                    <span className="cp-search-icon" aria-hidden="true"><Icon name="search" size={18} /></span>
                    <input
                        ref={inputRef}
                        className="cp-input"
                        aria-label="Search FNDR commands"
                        placeholder={selectedMemory ? `Actions for "${selectedMemory.title.slice(0, 40)}…"` : "Jump to a view or command…"}
                        value={query}
                        onChange={(e) => { setQuery(e.target.value); setActiveIdx(0); }}
                    />
                    <kbd className="cp-esc-hint">ESC</kbd>
                </div>

                {/* Memory context banner */}
                {selectedMemory && (
                    <div className="cp-context-banner">
                        <span className="cp-context-icon"><Icon name="sparkles" size={14} /></span>
                        <span className="cp-context-text">
                            {selectedMemory.app_name} · {selectedMemory.title.slice(0, 55)}{selectedMemory.title.length > 55 ? "…" : ""}
                        </span>
                    </div>
                )}

                {/* Permission confirmation gate (mirrors CC's BashTool confirm flow) */}
                {pendingCommand && (
                    <div className="cp-confirm-gate">
                        <div className="cp-confirm-icon" aria-hidden="true">!</div>
                        <div className="cp-confirm-body">
                            <p className="cp-confirm-message">{pendingCommand.confirmMessage ?? `Run "${pendingCommand.label}"?`}</p>
                            <div className="cp-confirm-actions">
                                <button className="cp-confirm-btn cp-confirm-cancel" onClick={() => setPendingCommand(null)}>
                                    Cancel
                                </button>
                                <button
                                    className={`cp-confirm-btn cp-confirm-run ${pendingCommand.category === "destructive" ? "danger" : ""}`}
                                    onClick={() => void confirmAndRun()}
                                >
                                    {pendingCommand.category === "destructive" ? "Delete" : "Confirm"}
                                </button>
                            </div>
                        </div>
                    </div>
                )}

                {/* Feedback flash */}
                {feedback && (
                    <div
                        className="cp-feedback"
                        role={feedback.startsWith("Failed:") ? "alert" : "status"}
                    >
                        {feedback}
                    </div>
                )}

                {/* Results */}
                {!pendingCommand && !feedback && (
                    <motion.div className="cp-results" ref={listRef} layoutScroll>
                        {flatVisible.length === 0 && (
                            <div className="cp-empty">No commands match "{query}"</div>
                        )}
                        {groups.map(({ category, commands }) => (
                            <div key={category} className="cp-group">
                                <div className="cp-group-label">{CATEGORY_LABELS[category]}</div>
                                {commands.map((cmd) => {
                                    const idx = flatVisible.indexOf(cmd);
                                    const isActive = idx === activeIdx;
                                    return (
                                        <button
                                            key={cmd.id}
                                            data-idx={idx}
                                            className={`cp-item ${isActive ? "active" : ""} ${cmd.category === "destructive" ? "danger" : ""} ${running === cmd.id ? "running" : ""}`}
                                            onClick={() => void executeCommand(cmd)}
                                            onMouseEnter={() => setActiveIdx(idx)}
                                        >
                                            {isActive && (
                                                <motion.span
                                                    layoutId="cp-active-highlight"
                                                    className="cp-item-highlight"
                                                    aria-hidden="true"
                                                    transition={motionTokens.spring.soft}
                                                />
                                            )}
                                            <span className="cp-item-icon" aria-hidden="true">
                                                <Icon name={COMMAND_ICONS[cmd.id] ?? CATEGORY_ICONS[cmd.category] ?? "zap"} size={16} />
                                            </span>
                                            <span className="cp-item-body">
                                                <span className="cp-item-label">{cmd.label}</span>
                                                <span className="cp-item-desc">{cmd.description}</span>
                                            </span>
                                            {cmd.shortcut && (
                                                <kbd className="cp-item-shortcut" aria-label={`Shortcut ${cmd.shortcut}`}>
                                                    {cmd.shortcut}
                                                </kbd>
                                            )}
                                            {running === cmd.id && (
                                                <span className="cp-item-spinner" />
                                            )}
                                            {isActive && !running && (
                                                <kbd className="cp-item-enter">↵</kbd>
                                            )}
                                        </button>
                                    );
                                })}
                            </div>
                        ))}
                    </motion.div>
                )}

                <div className="cp-footer">
                    <div className="cp-footer-nav">
                        <span><kbd>↑↓</kbd> navigate</span>
                        <span><kbd>↵</kbd> open</span>
                        <span><kbd>esc</kbd> close</span>
                    </div>
                    <span className="cp-footer-local">Runs in FNDR</span>
                </div>
            </div>
        </div>
    );
}
