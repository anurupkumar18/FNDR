import { HOME_SECTIONS, setHomeSection, useHomeSections } from "@/shared/home/homeSections";
import { SettingsTabList, SettingsTabPanel, type SettingsTab } from "./SettingsTabs";
import { VoiceOutputSection } from "@/shared/voice/VoiceOutputSection";
import { NotchDoSettings } from "@/domains/notch/NotchDoSettings";
import { SetupCenter } from "@/domains/setup/SetupCenter";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { EdgeSheet } from "@/shared/components/EdgeSheet";
import {
    type CaptureStatus,
    PRIVACY_ALERTS_EVENT,
    type PrivacyAlert,
    fndrQualityStatus,
    getAgentNotesEnabled,
    getVerbatimMemoryEnabled,
    setVerbatimMemoryEnabled,
    getBlocklist,
    getPrivacyAlerts,
    pauseCapture,
    resumeCapture,
    setAgentNotesEnabled,
    setBlocklist,
} from "@/shared/ipc/tauri";
import {
    type ModelInfo,
    type OnboardingState,
    type AppleModelStatus,
    getAppleModelStatus,
    getOnboardingState,
    listAvailableModels,
    downloadModel,
    saveOnboardingState,
    setAppleModelEnabled,
} from "@/shared/ipc/onboarding";
import { useTauriEvent } from "@/shared/hooks/useTauriEvent";
import { useModelDownloadStatus } from "@/shared/hooks/useModelDownloadStatus";
import { STORAGE_KEYS } from "@/shared/utils/config";
import {
    applyPalette,
    CANONICAL_PALETTE_KEYS,
    getDefaultPalette,
    isCanonicalPalette,
    listOptionalPalettes,
    PALETTES,
    resolveStoredPalette,
    type PaletteKey,
} from "@/shared/theme/cinematic-palettes";
import { PanelHeader } from "@/shared/components/PanelHeader";
import {
    DEFAULT_WALLPAPER,
    WALLPAPERS,
    isWallpaperId,
    listWallpapers,
    type WallpaperId,
} from "@/shared/wallpaper/wallpaper-registry";
import { SegmentedControl } from "@/shared/components/SegmentedControl";
import { ActivityTrace } from "@/shared/components/ActivityTrace";
import {
    beginActivityTrace,
    recordActivityStep,
    type ActivityTraceSnapshot,
    type ActivityTraceStatus,
} from "@/shared/activity/activityTrace";
import { PrivacyPanel } from "./PrivacyPanel";
import { MemoryReviewControls } from "./MemoryReviewControls";
import { ActionApprovalPanel } from "@/domains/actions/ActionApprovalPanel";
import "./ControlPanel.css";

interface ControlPanelProps {
    status: CaptureStatus | null;
    compact?: boolean;
    evalUi?: boolean;
    isOpen?: boolean;
    onOpenChange?: (isOpen: boolean) => void;
    developerMode?: boolean;
    onDeveloperModeChange?: (enabled: boolean) => void;
}

type QualityStatus = {
    stored_count: number;
    dropped_count: number;
    flagged_count: number;
};

function captureActivityTrace(
    status: CaptureStatus,
    observedAtMs: number,
): ActivityTraceSnapshot {
    const safeIdentifier = (value: string | null | undefined, fallback: string) => {
        const candidate = value?.trim() ?? "";
        return /^[A-Za-z0-9][A-Za-z0-9._-]{0,79}$/.test(candidate)
            ? candidate
            : fallback;
    };
    const embeddingModel = safeIdentifier(
        status.embedding_model_name,
        "Embedding model not reported",
    );
    const embeddingBackend = safeIdentifier(
        status.embedding_backend,
        "backend not reported",
    );
    let trace = beginActivityTrace({
        id: "capture-pipeline",
        title: "Capture pipeline activity",
        startedAtMs: observedAtMs,
    });

    const embeddingStatus: ActivityTraceStatus = status.embedding_backend === "unavailable"
        ? "failed"
        : status.embedding_degraded
            ? "degraded"
            : "completed";
    trace = recordActivityStep(trace, {
        id: "embedding-runtime",
        label: status.embedding_backend === "unavailable"
            ? "Text embeddings unavailable"
            : status.embedding_degraded
                ? "Text embeddings running in degraded mode"
                : "Text embeddings ready",
        actor: "Embedding runtime",
        status: embeddingStatus,
        evidence: "backend-snapshot",
        atMs: observedAtMs,
        detail: `${embeddingModel} · ${embeddingBackend}`,
    });

    trace = recordActivityStep(trace, {
        id: "local-model",
        label: status.ai_model_loaded
            ? "Local reasoning model loaded"
            : status.ai_model_available
                ? "Local reasoning model available but idle"
                : "Local reasoning model unavailable",
        actor: "Local model runtime",
        status: status.ai_model_loaded
            ? "completed"
            : status.ai_model_available
                ? "waiting"
                : "degraded",
        evidence: "backend-snapshot",
        atMs: observedAtMs,
        detail: status.ai_model_loaded
            ? safeIdentifier(status.loaded_model_id, "Model identifier not reported")
            : "No model loaded",
    });

    let captureStatus: ActivityTraceStatus = "waiting";
    let captureLabel = "Capture pipeline idle";
    if (status.embedding_backend === "unavailable") {
        captureStatus = "failed";
        captureLabel = "Capture blocked by embedding runtime";
    } else if (status.is_incognito) {
        captureLabel = "Private mode is suppressing capture";
    } else if (status.is_paused) {
        captureLabel = "Capture paused";
    } else if (status.is_capturing) {
        if (status.embedding_degraded) {
            captureStatus = "degraded";
            captureLabel = "Capture enabled with degraded embeddings";
        } else {
            captureStatus = "waiting";
            captureLabel = "Capture enabled for the next sample";
        }
    }

    return recordActivityStep(trace, {
        id: "capture-state",
        label: captureLabel,
        actor: "Capture policy",
        status: captureStatus,
        evidence: "backend-snapshot",
        atMs: observedAtMs,
        detail: `${status.pipeline.stored_total.toLocaleString()} stored · ${status.pipeline.skipped_total.toLocaleString()} skipped`,
    });
}

const TABS_ID = "fndr-settings";

type SettingsTabId = "general" | "capture" | "privacy" | "voice" | "ai";

const SETTINGS_TABS: readonly SettingsTab<SettingsTabId>[] = [
    { id: "general", label: "General" },
    { id: "capture", label: "Capture" },
    { id: "privacy", label: "Privacy" },
    { id: "voice", label: "Voice" },
    { id: "ai", label: "AI" },
];

export function ControlPanel({
    status,
    compact: _compact = false,
    evalUi: _evalUi = false,
    isOpen: controlledIsOpen,
    onOpenChange,
    developerMode = false,
    onDeveloperModeChange,
}: ControlPanelProps) {
    const [uncontrolledIsOpen, setUncontrolledIsOpen] = useState(false);
    const isOpen = controlledIsOpen ?? uncontrolledIsOpen;
    const setIsOpen = useCallback((next: boolean) => {
        if (controlledIsOpen === undefined) setUncontrolledIsOpen(next);
        onOpenChange?.(next);
    }, [controlledIsOpen, onOpenChange]);
    const homeSections = useHomeSections();
    const [settingsTab, setSettingsTab] = useState<SettingsTabId>("general");
    const [tabDirection, setTabDirection] = useState<"forward" | "back">("forward");
    const panelContentRef = useRef<HTMLDivElement>(null);
    const [theme, setTheme] = useState<"dark" | "light">(
        () => (localStorage.getItem(STORAGE_KEYS.theme) as "dark" | "light") || "dark",
    );
    const [blocklist, setBlocklistState] = useState<string[]>([]);
    const [newApp, setNewApp] = useState("");
    const [privacyAlertCount, setPrivacyAlertCount] = useState(0);
    const [profileName, setProfileName] = useState("");
    const [profileDraft, setProfileDraft] = useState("");
    const [profileBusy, setProfileBusy] = useState(false);
    const [profileMessage, setProfileMessage] = useState<string | null>(null);
    const [models, setModels] = useState<ModelInfo[]>([]);
    const [modelsMessage, setModelsMessage] = useState<string | null>(null);
    const [startingImageModel, setStartingImageModel] = useState<string | null>(null);
    const imageStartRef = useRef<string | null>(null);
    const refreshedDownloadRef = useRef<string | null>(null);
    const modelDownload = useModelDownloadStatus();
    const [appleModel, setAppleModel] = useState<AppleModelStatus | null>(null);
    const [appleModelBusy, setAppleModelBusy] = useState(false);
    const [appleModelError, setAppleModelError] = useState<string | null>(null);
    const [qualityStatus, setQualityStatus] = useState<QualityStatus | null>(null);
    const [settingsError, setSettingsError] = useState<string | null>(null);
    const [agentNotesEnabled, setAgentNotesEnabledState] = useState<boolean | null>(null);
    const [agentNotesBusy, setAgentNotesBusy] = useState(false);
    const [agentNotesError, setAgentNotesError] = useState<string | null>(null);
    const [verbatimEnabled, setVerbatimEnabledState] = useState<boolean | null>(null);
    const [verbatimBusy, setVerbatimBusy] = useState(false);
    const [verbatimError, setVerbatimError] = useState<string | null>(null);
    const settingsLoadVersion = useRef(0);
    const [capturePaused, setCapturePaused] = useState(status?.is_paused ?? false);
    const [captureBusy, setCaptureBusy] = useState(false);
    const [captureMessage, setCaptureMessage] = useState<string | null>(null);
    const [blocklistBusy, setBlocklistBusy] = useState(false);
    const [blocklistMessage, setBlocklistMessage] = useState<string | null>(null);
    const settingsButtonRef = useRef<HTMLButtonElement>(null);
    const settingsPanelRef = useRef<HTMLElement>(null);
    const closeButtonRef = useRef<HTMLButtonElement>(null);
    const settingsWasOpen = useRef(false);

    const loadSettings = useCallback(async () => {
        const version = ++settingsLoadVersion.current;
        setSettingsError(null);
        setAgentNotesEnabledState(null);
        setAgentNotesError(null);
        setVerbatimEnabledState(null);
        setVerbatimError(null);
        setAppleModel(null);
        setAppleModelError(null);
        const results = await Promise.allSettled([
            getBlocklist(),
            getOnboardingState(),
            listAvailableModels(),
            fndrQualityStatus(),
            getAgentNotesEnabled(),
            getAppleModelStatus(),
            getVerbatimMemoryEnabled(),
        ] as const);
        if (version !== settingsLoadVersion.current) return;
        const [blocklistResult, onboardingResult, modelsResult, qualityResult, agentNotesResult, appleResult, verbatimResult] = results;
        const unavailable: string[] = [];

        if (blocklistResult.status === "fulfilled") {
            setBlocklistState(blocklistResult.value);
        } else {
            unavailable.push("blocked apps and sites");
        }
        if (onboardingResult.status === "fulfilled") {
            const name = onboardingResult.value.display_name ?? "";
            setProfileName(name);
            setProfileDraft(name);
        } else {
            unavailable.push("profile");
        }
        if (modelsResult.status === "fulfilled") {
            setModels(modelsResult.value);
        } else {
            unavailable.push("local models");
        }
        if (qualityResult.status === "fulfilled") {
            setQualityStatus(qualityResult.value);
        } else {
            unavailable.push("capture totals");
        }
        if (agentNotesResult.status === "fulfilled") {
            setAgentNotesEnabledState(agentNotesResult.value);
        } else {
            unavailable.push("assistant notes");
        }
        if (appleResult.status === "fulfilled") {
            setAppleModel(appleResult.value);
        } else {
            unavailable.push("Apple model");
        }
        if (verbatimResult.status === "fulfilled") {
            setVerbatimEnabledState(verbatimResult.value);
        } else {
            unavailable.push("full text setting");
        }

        if (unavailable.length > 0) {
            setSettingsError(`Some settings could not be loaded: ${unavailable.join(", ")}.`);
        }
    }, []);

    useEffect(() => {
        if (!isOpen) return;
        void loadSettings();
        return () => { settingsLoadVersion.current += 1; };
    }, [isOpen, loadSettings]);

    useEffect(() => {
        let mounted = true;
        void getPrivacyAlerts()
            .then((alerts) => {
                if (mounted) setPrivacyAlertCount(alerts.length);
            })
            .catch((error) => console.error("Failed to load privacy alerts:", error));
        return () => {
            mounted = false;
        };
    }, []);

    useTauriEvent<PrivacyAlert[]>(PRIVACY_ALERTS_EVENT, (alerts) => {
        setPrivacyAlertCount(alerts.length);
    });

    useEffect(() => {
        setCapturePaused(status?.is_paused ?? false);
    }, [status?.is_paused]);

    useEffect(() => {
        if (!isOpen) {
            if (settingsWasOpen.current) {
                settingsButtonRef.current?.focus();
                settingsWasOpen.current = false;
            }
            return;
        }

        settingsWasOpen.current = true;
        const focusFrame = window.requestAnimationFrame(() => closeButtonRef.current?.focus());
        const keepFocusInDrawer = (event: KeyboardEvent) => {
            if (event.key === "Escape") {
                event.preventDefault();
                event.stopPropagation();
                setIsOpen(false);
                return;
            }
            if (event.key !== "Tab") return;

            const focusable = Array.from(
                settingsPanelRef.current?.querySelectorAll<HTMLElement>(
                    'button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [href], [tabindex]:not([tabindex="-1"])',
                ) ?? [],
            ).filter((element) => element.getAttribute("aria-hidden") !== "true");
            if (focusable.length === 0) return;

            const first = focusable[0];
            const last = focusable[focusable.length - 1];
            if (!settingsPanelRef.current?.contains(document.activeElement)) {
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

        document.addEventListener("keydown", keepFocusInDrawer, true);
        return () => {
            window.cancelAnimationFrame(focusFrame);
            document.removeEventListener("keydown", keepFocusInDrawer, true);
        };
    }, [isOpen]);

    const [palette, setPalette] = useState<PaletteKey>(() =>
        resolveStoredPalette(localStorage.getItem(STORAGE_KEYS.palette), theme),
    );

    const [wallpaper, setWallpaper] = useState<WallpaperId>(() => {
        const stored = localStorage.getItem(STORAGE_KEYS.wallpaper);
        return isWallpaperId(stored) ? stored : DEFAULT_WALLPAPER;
    });

    useEffect(() => {
        document.documentElement.setAttribute("data-theme", theme);
        localStorage.setItem(STORAGE_KEYS.theme, theme);
        localStorage.setItem(STORAGE_KEYS.palette, palette);
        localStorage.setItem(STORAGE_KEYS.wallpaper, wallpaper);
        applyPalette(palette, theme);
        window.dispatchEvent(
            new CustomEvent("fndr-appearance-changed", {
                detail: { palette, mode: theme, wallpaper },
            }),
        );
    }, [theme, palette, wallpaper]);

    const toggleTheme = () => {
        const nextTheme = theme === "dark" ? "light" : "dark";
        setTheme(nextTheme);
        setPalette((current) => isCanonicalPalette(current) ? getDefaultPalette(nextTheme) : current);
    };

    const toggleSettings = () => {
        if (isOpen) {
            setIsOpen(false);
            return;
        }
        setIsOpen(true);
        window.setTimeout(() => closeButtonRef.current?.focus(), 0);
    };

    const handleToggleCapture = async () => {
        if (!status || captureBusy) return;
        setCaptureBusy(true);
        setCaptureMessage(null);
        try {
            if (status.is_incognito) {
                await resumeCapture();
                setCapturePaused(false);
                setCaptureMessage("Private mode ended. Screen Guide and local capture are available again.");
            } else if (capturePaused) {
                await resumeCapture();
                setCapturePaused(false);
                setCaptureMessage("Capture resumed. New screen context can be processed locally.");
            } else {
                await pauseCapture();
                setCapturePaused(true);
                setCaptureMessage("Capture paused. It will remain paused after relaunch.");
            }
        } catch (error) {
            setCaptureMessage(`Capture action failed: ${String(error)}`);
        } finally {
            setCaptureBusy(false);
        }
    };

    const handleToggleAgentNotes = async () => {
        if (agentNotesEnabled === null || agentNotesBusy) return;
        const enabled = !agentNotesEnabled;
        setAgentNotesBusy(true);
        setAgentNotesError(null);
        try {
            await setAgentNotesEnabled(enabled);
            // A load started before this save may contain the previous consent.
            settingsLoadVersion.current += 1;
            setAgentNotesEnabledState(enabled);
        } catch (error) {
            setAgentNotesError(`Assistant notes update failed: ${String(error)}`);
        } finally {
            setAgentNotesBusy(false);
        }
    };

    const handleToggleVerbatim = async () => {
        if (verbatimEnabled === null || verbatimBusy) return;
        const enabled = !verbatimEnabled;
        setVerbatimBusy(true);
        setVerbatimError(null);
        try {
            await setVerbatimMemoryEnabled(enabled);
            settingsLoadVersion.current += 1;
            setVerbatimEnabledState(enabled);
        } catch (error) {
            setVerbatimError(`Full text setting update failed: ${String(error)}`);
        } finally {
            setVerbatimBusy(false);
        }
    };

    const handleToggleAppleModel = async () => {
        if (!appleModel || appleModelBusy || appleModel.availability !== "available") return;
        setAppleModelBusy(true);
        setAppleModelError(null);
        try {
            const next = await setAppleModelEnabled(!appleModel.enabled);
            settingsLoadVersion.current += 1;
            setAppleModel(next);
        } catch (error) {
            setAppleModelError(`Apple model update failed: ${String(error)}`);
        } finally {
            setAppleModelBusy(false);
        }
    };

    const handleSaveProfile = async () => {
        setProfileBusy(true);
        setProfileMessage(null);
        try {
            const onboarding: OnboardingState = await getOnboardingState();
            const displayName = profileDraft.trim();
            await saveOnboardingState({ ...onboarding, display_name: displayName || null });
            setProfileName(displayName);
            setProfileDraft(displayName);
            window.dispatchEvent(
                new CustomEvent("fndr-profile-updated", { detail: { displayName: displayName || null } }),
            );
            setProfileMessage("Profile saved.");
        } catch (error) {
            setProfileMessage(`Profile save failed: ${String(error)}`);
        } finally {
            setProfileBusy(false);
        }
    };

    const handleAddBlocklist = async () => {
        const value = newApp.trim();
        if (!value || blocklistBusy) return;
        if (blocklist.some((entry) => entry.toLocaleLowerCase() === value.toLocaleLowerCase())) {
            setBlocklistMessage(`${value} is already blocked.`);
            return;
        }
        setBlocklistBusy(true);
        setBlocklistMessage(null);
        try {
            const nextBlocklist = [...blocklist, value];
            await setBlocklist(nextBlocklist);
            setBlocklistState(nextBlocklist);
            setNewApp("");
            setBlocklistMessage(`${value} added to the blocklist.`);
        } catch (error) {
            setBlocklistMessage(`Blocklist update failed: ${String(error)}`);
        } finally {
            setBlocklistBusy(false);
        }
    };

    const handleRemoveBlocklist = async (app: string) => {
        if (blocklistBusy) return;
        setBlocklistBusy(true);
        setBlocklistMessage(null);
        try {
            const nextBlocklist = blocklist.filter((entry) => entry !== app);
            await setBlocklist(nextBlocklist);
            setBlocklistState(nextBlocklist);
            setBlocklistMessage(`${app} removed from the blocklist.`);
        } catch (error) {
            setBlocklistMessage(`Blocklist update failed: ${String(error)}`);
        } finally {
            setBlocklistBusy(false);
        }
    };

    const selectSettingsTab = (next: SettingsTabId) => {
        if (next === settingsTab) return;
        const order = SETTINGS_TABS.map((tab) => tab.id);
        setTabDirection(order.indexOf(next) > order.indexOf(settingsTab) ? "forward" : "back");
        setSettingsTab(next);
        panelContentRef.current?.scrollTo?.({ top: 0 });
    };
    const settingsTabs = SETTINGS_TABS.map((tab) =>
        tab.id === "privacy" ? { ...tab, badge: privacyAlertCount } : tab,
    );

    useEffect(() => {
        const key = `${modelDownload.model_id}:${modelDownload.updated_at_ms}`;
        if (modelDownload.state !== "completed" || modelDownload.error || !modelDownload.model_id
            || !models.some((model) => model.id === modelDownload.model_id && model.pixel_available === false)
            || refreshedDownloadRef.current === key) return;
        refreshedDownloadRef.current = key;
        let active = true;
        void listAvailableModels().then((next) => {
            if (active) {
                setModels(next);
                if (next.some((model) => model.id === modelDownload.model_id && model.pixel_available === true)) {
                    setModelsMessage("Image support is ready.");
                }
            }
        }).catch(() => {
            if (active) setModelsMessage("Image support finished downloading. Reopen Settings to check its status.");
        });
        return () => { active = false; };
    }, [modelDownload.state, modelDownload.error, modelDownload.model_id, modelDownload.updated_at_ms, models]);

    const handleAddImageSupport = async (model: ModelInfo) => {
        if (imageStartRef.current || !model.bundle_download_url) return;
        imageStartRef.current = model.id;
        setStartingImageModel(model.id);
        setModelsMessage(null);
        try {
            await downloadModel(model.id, model.bundle_download_url, model.filename);
            setModelsMessage(null);
        } catch {
            setModelsMessage("Image support could not be downloaded. The text model remains ready. Try again.");
        } finally {
            imageStartRef.current = null;
            setStartingImageModel(null);
        }
    };

    const handleGetModel = async (model: ModelInfo) => {
        setModelsMessage(null);
        try {
            await downloadModel(model.id, model.download_url, model.filename);
            setModelsMessage(`${model.name} is downloading and will be ready in Settings when it finishes.`);
        } catch {
            setModelsMessage(`FNDR could not start ${model.name}. Check free disk space and try again.`);
        }
    };

    const stored = status?.pipeline.stored_total ?? qualityStatus?.stored_count ?? 0;
    const skipped = status?.pipeline.skipped_total ?? qualityStatus?.dropped_count ?? 0;
    const readyModels = models.filter((model) => model.download_url === "already_downloaded");
    const captureTrace = useMemo(
        () => status ? captureActivityTrace(status, Date.now()) : null,
        [status],
    );

    return (
        <div className="control-panel-container">
            <div className="control-panel-actions fndr-os-chrome-row">
                <button
                    type="button"
                    className="fndr-os-chrome-btn"
                    onClick={toggleTheme}
                    aria-label={`Switch to ${theme === "dark" ? "light" : "dark"} mode`}
                    title="Toggle theme"
                >
                    {theme === "dark" ? "☾" : "☀"}
                </button>
                <button
                    ref={settingsButtonRef}
                    type="button"
                    className="fndr-os-chrome-btn control-panel-settings-btn"
                    onClick={toggleSettings}
                    aria-label={privacyAlertCount > 0 ? `Open settings, ${privacyAlertCount} privacy alert${privacyAlertCount === 1 ? "" : "s"}` : "Open settings"}
                    aria-expanded={isOpen}
                    aria-controls="fndr-settings-panel"
                    title="Open settings"
                >
                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="1.8" aria-hidden="true">
                        <circle cx="12" cy="12" r="3" />
                        <path d="M19.4 15a1.7 1.7 0 0 0 .34 1.86l.06.06a2 2 0 0 1 0 2.83 2 2 0 0 1-2.83 0l-.06-.06a1.7 1.7 0 0 0-1.86-.34 1.7 1.7 0 0 0-1 1.55V21a2 2 0 0 1-4 0v-.09a1.7 1.7 0 0 0-1-1.55 1.7 1.7 0 0 0-1.86.34l-.06.06a2 2 0 0 1-2.83 0 2 2 0 0 1 0-2.83l.06-.06a1.7 1.7 0 0 0 .34-1.86 1.7 1.7 0 0 0-1.55-1H3a2 2 0 0 1 0-4h.09a1.7 1.7 0 0 0 1.55-1 1.7 1.7 0 0 0-.34-1.86l-.06-.06a2 2 0 0 1 0-2.83 2 2 0 0 1 2.83 0l.06.06a1.7 1.7 0 0 0 1.86.34 1.7 1.7 0 0 0 1-1.55V3a2 2 0 0 1 4 0v.09a1.7 1.7 0 0 0 1 1.55 1.7 1.7 0 0 0 1.86-.34l.06-.06a2 2 0 0 1 2.83 0 2 2 0 0 1 0 2.83l-.06.06a1.7 1.7 0 0 0-.34 1.86 1.7 1.7 0 0 0 1.55 1H21a2 2 0 0 1 0 4h-.09a1.7 1.7 0 0 0-1.55 1Z" />
                    </svg>
                    {privacyAlertCount > 0 && <span className="privacy-badge">{privacyAlertCount}</span>}
                </button>
            </div>

            {typeof document !== "undefined" && createPortal(
                <EdgeSheet
                    isOpen={isOpen}
                    onClose={() => setIsOpen(false)}
                    sheetRef={settingsPanelRef}
                    id="fndr-settings-panel"
                    className="settings-panel open"
                    backdropClassName="panel-backdrop"
                    ariaLabelledBy="fndr-settings-title"
                >
                        <PanelHeader
                            title="Settings"
                            titleId="fndr-settings-title"
                            subtitle="Local-first controls and current capability status."
                            closeLabel="Close settings"
                            closeRef={closeButtonRef}
                            onClose={() => setIsOpen(false)}
                        />

                        <SettingsTabList
                            tabs={settingsTabs}
                            active={settingsTab}
                            onChange={selectSettingsTab}
                            idPrefix={TABS_ID}
                            label="Settings sections"
                        />

                        <div className="panel-content" ref={panelContentRef}>
                            {settingsError && (
                                <p className="settings-message settings-message--error" role="alert">
                                    {settingsError}
                                </p>
                            )}

                            <SettingsTabPanel idPrefix={TABS_ID} id="general" active={settingsTab === "general"} direction={tabDirection}>
                                <section className="panel-section settings-section--home" aria-labelledby="settings-home-title">
                                    <h3 id="settings-home-title">Home</h3>
                                    <p className="section-hint">Choose what appears below the search on Home. The rest scrolls into view.</p>
                                    {HOME_SECTIONS.map((section) => (
                                        <label key={section.id} className="settings-switch-row">
                                            <span>
                                                {section.label}
                                                <small className="settings-switch-hint">{section.hint}</small>
                                            </span>
                                            <input
                                                type="checkbox"
                                                role="switch"
                                                className="settings-switch"
                                                aria-label={section.label}
                                                checked={homeSections[section.id]}
                                                onChange={(event) => setHomeSection(section.id, event.target.checked)}
                                            />
                                        </label>
                                    ))}
                                </section>
                                <section className="panel-section settings-section--about" aria-labelledby="settings-profile-title">
                                    <h3 id="settings-profile-title">About</h3>
                                    <p className="section-hint">Personalize FNDR and its appearance on this Mac.</p>
                                    <label className="settings-field-label" htmlFor="fndr-profile-name">Display name</label>
                                    <div className="profile-row">
                                        <input
                                            id="fndr-profile-name"
                                            type="text"
                                            value={profileDraft}
                                            onChange={(event) => {
                                                setProfileDraft(event.target.value);
                                                setProfileMessage(null);
                                            }}
                                            autoComplete="name"
                                            className="profile-input"
                                            onKeyDown={(event) => {
                                                if (
                                                    event.key === "Enter"
                                                    && !profileBusy
                                                    && profileDraft.trim() !== profileName.trim()
                                                ) {
                                                    void handleSaveProfile();
                                                }
                                            }}
                                        />
                                        <button
                                            type="button"
                                            className="ui-action-btn btn-secondary"
                                            onClick={() => void handleSaveProfile()}
                                            disabled={profileBusy || profileDraft.trim() === profileName.trim()}
                                        >
                                            {profileBusy ? "Saving…" : "Save"}
                                        </button>
                                    </div>
                                    {profileMessage && (
                                        <p
                                            className="profile-msg"
                                            role={profileMessage.startsWith("Profile save failed") ? "alert" : "status"}
                                        >
                                            {profileMessage}
                                        </p>
                                    )}
                                </section>
                                <section className="panel-section settings-subsection settings-section--about" aria-labelledby="settings-appearance-title">
                                    <h4 id="settings-appearance-title">Appearance</h4>
                                    <SegmentedControl
                                        ariaLabel="Theme"
                                        value={theme}
                                        onChange={setTheme}
                                        options={[
                                            { value: "light", label: "Light" },
                                            { value: "dark", label: "Dark" },
                                        ]}
                                    />
                                    <p className="appearance-sublabel" id="settings-default-palette-label">Film &amp; Paper</p>
                                    <div className="palette-list" role="radiogroup" aria-labelledby="settings-default-palette-label">
                                        {CANONICAL_PALETTE_KEYS.map((key) => {
                                            const option = PALETTES[key];
                                            const selected = key === palette;
                                            return (
                                                <button
                                                    key={key}
                                                    type="button"
                                                    role="radio"
                                                    aria-checked={selected}
                                                    className={`palette-option${selected ? " is-selected" : ""}`}
                                                    onClick={() => setPalette(key)}
                                                >
                                                    <span className="palette-swatch" aria-hidden="true">
                                                        <span style={{ background: option[theme].bg }} />
                                                        <span style={{ background: option[theme].surfaceRaised }} />
                                                        <span style={{ background: option[theme].accent }} />
                                                    </span>
                                                    <span className="palette-name">{option.name}</span>
                                                </button>
                                            );
                                        })}
                                    </div>
                                    <details className="palette-customization">
                                        <summary>Optional cinematic palettes</summary>
                                        <div className="palette-list" role="radiogroup" aria-label="Optional cinematic palettes">
                                            {listOptionalPalettes().map((key) => {
                                                const option = PALETTES[key];
                                                const selected = key === palette;
                                                return (
                                                    <button
                                                        key={key}
                                                        type="button"
                                                        role="radio"
                                                        aria-checked={selected}
                                                        className={`palette-option${selected ? " is-selected" : ""}`}
                                                        onClick={() => setPalette(key)}
                                                    >
                                                        <span className="palette-swatch" aria-hidden="true">
                                                            <span style={{ background: option[theme].bg }} />
                                                            <span style={{ background: option[theme].surfaceRaised }} />
                                                            <span style={{ background: option[theme].accent }} />
                                                        </span>
                                                        <span className="palette-name">{option.name}</span>
                                                    </button>
                                                );
                                            })}
                                        </div>
                                    </details>
                                    <p className="appearance-sublabel" id="settings-wallpaper-label">Background</p>
                                    <div className="wallpaper-list" role="radiogroup" aria-labelledby="settings-wallpaper-label">
                                        {listWallpapers().map((key) => {
                                            const option = WALLPAPERS[key];
                                            const selected = key === wallpaper;
                                            return (
                                                <button
                                                    key={key}
                                                    type="button"
                                                    role="radio"
                                                    aria-checked={selected}
                                                    title={option.description}
                                                    className={`wallpaper-option${selected ? " is-selected" : ""}`}
                                                    onClick={() => setWallpaper(key)}
                                                >
                                                    <span
                                                        className="wallpaper-preview"
                                                        style={{ background: option.preview }}
                                                        aria-hidden="true"
                                                    />
                                                    <span className="wallpaper-name">{option.name}</span>
                                                </button>
                                            );
                                        })}
                                    </div>
                                </section>
                                {onDeveloperModeChange && (
                                    <section className="panel-section" aria-labelledby="settings-developer-mode-title">
                                        <h3 id="settings-developer-mode-title">Developer Mode</h3>
                                        <p className="section-hint">Show experimental diagnostics in Labs. Keep this off for normal use.</p>
                                        <button
                                            type="button"
                                            className="ui-action-btn btn-secondary"
                                            aria-pressed={developerMode}
                                            onClick={() => onDeveloperModeChange(!developerMode)}
                                        >
                                            {developerMode ? "Developer Mode is on" : "Enable Developer Mode"}
                                        </button>
                                    </section>
                                )}
                            </SettingsTabPanel>
                            <SettingsTabPanel idPrefix={TABS_ID} id="capture" active={settingsTab === "capture"} direction={tabDirection}>
                                <section className="panel-section settings-section--capture" aria-labelledby="settings-capture-title">
                                    <h3 id="settings-capture-title">Capture</h3>
                                    <p className="section-hint">
                                        Control when FNDR may process new screen context on this Mac.
                                    </p>
                                    <button
                                        type="button"
                                        className={`ui-action-btn capture-toggle ${capturePaused || status?.is_incognito ? "is-paused" : "is-capturing"}`}
                                        onClick={() => void handleToggleCapture()}
                                        disabled={!status || captureBusy}
                                    >
                                        {!status
                                            ? "Checking capture status…"
                                            : captureBusy
                                                ? "Updating…"
                                                : status?.is_incognito
                                                    ? "Exit private mode"
                                                : capturePaused
                                                    ? "Resume capture"
                                                    : "Pause capture"}
                                    </button>
                                    {captureMessage && (
                                        <p
                                            className={`settings-message ${captureMessage.startsWith("Capture action failed") ? "settings-message--error" : ""}`}
                                            role={captureMessage.startsWith("Capture action failed") ? "alert" : "status"}
                                            aria-label={captureMessage.startsWith("Capture action failed") ? "Capture action failed" : undefined}
                                        >
                                            {captureMessage}
                                        </p>
                                    )}
                                    <div className="capture-stats capture-stats--pipeline" aria-label="This session">
                                        <span>Stored this session: {stored.toLocaleString()}</span>
                                        <span>Skipped this session: {skipped.toLocaleString()}</span>
                                    </div>
                                    {captureTrace && (
                                        <ActivityTrace
                                            trace={captureTrace}
                                            className="capture-activity-trace"
                                        />
                                    )}
                                </section>
                            </SettingsTabPanel>
                            <SettingsTabPanel idPrefix={TABS_ID} id="privacy" active={settingsTab === "privacy"} direction={tabDirection}>
                                <section className="panel-section settings-section--privacy" aria-labelledby="settings-privacy-title">
                                    <h3 id="settings-privacy-title">Privacy</h3>
                                    <p className="section-hint">Review sensitive activity and control what FNDR captures.</p>
                                    <PrivacyPanel
                                        isVisible={true}
                                        onClose={() => undefined}
                                        onAlertsChange={setPrivacyAlertCount}
                                        onBlocklistChange={setBlocklistState}
                                        embedded={true}
                                    />
                                </section>
                                <section className="panel-section settings-subsection settings-section--privacy" aria-labelledby="settings-verbatim-title">
                                    <h4 id="settings-verbatim-title">Full text</h4>
                                    <label className="settings-switch-row">
                                        <span>Keep the full text of what FNDR sees on this Mac</span>
                                        <input
                                            type="checkbox"
                                            role="switch"
                                            className="settings-switch"
                                            aria-describedby="settings-verbatim-hint"
                                            checked={verbatimEnabled === true}
                                            disabled={verbatimEnabled === null || verbatimBusy}
                                            onChange={() => void handleToggleVerbatim()}
                                        />
                                    </label>
                                    <p className="section-hint" id="settings-verbatim-hint">
                                        On by default. Lets FNDR quote exact details, such as a phone number on a
                                        page you read, and fill forms from them. The text stays on this Mac, is kept
                                        for 7 days, and follows your blocked apps and sites and Private Mode. FNDR does
                                        not look for personal numbers inside it, so turn this off if you would rather
                                        it kept only summaries. Turning this off deletes it at once; memories and their
                                        summaries stay.
                                    </p>
                                    {verbatimError && (
                                        <p
                                            className="settings-message settings-message--error"
                                            role="alert"
                                            aria-label="Full text setting update failed"
                                        >
                                            {verbatimError}
                                        </p>
                                    )}
                                </section>
                                <section className="panel-section settings-subsection settings-section--privacy" aria-labelledby="settings-blocklist-title">
                                    <h4 id="settings-blocklist-title">Blocked apps &amp; sites</h4>
                                    <p className="section-hint">
                                        Matching apps and websites are excluded from future capture.
                                    </p>
                                    <div className="blocklist">
                                        {blocklist.length === 0 ? (
                                            <p className="blocklist-empty">No custom apps or sites are blocked.</p>
                                        ) : (
                                            blocklist.map((app) => (
                                                <div key={app} className="blocklist-item">
                                                    <span>{app}</span>
                                                    <button
                                                        type="button"
                                                        onClick={() => void handleRemoveBlocklist(app)}
                                                        aria-label={`Remove ${app} from blocklist`}
                                                        disabled={blocklistBusy}
                                                    >
                                                        <span aria-hidden="true">×</span>
                                                    </button>
                                                </div>
                                            ))
                                        )}
                                    </div>
                                    <label className="settings-field-label" htmlFor="fndr-blocklist-entry">
                                        App or website
                                    </label>
                                    <div className="add-app-row">
                                        <input
                                            id="fndr-blocklist-entry"
                                            type="text"
                                            placeholder="Example: 1Password or bank.example"
                                            value={newApp}
                                            onChange={(event) => {
                                                setNewApp(event.target.value);
                                                setBlocklistMessage(null);
                                            }}
                                            onKeyDown={(event) => {
                                                if (event.key === "Enter" && newApp.trim() && !blocklistBusy) {
                                                    void handleAddBlocklist();
                                                }
                                            }}
                                            className="add-app-input"
                                        />
                                        <button
                                            type="button"
                                            onClick={() => void handleAddBlocklist()}
                                            className="ui-action-btn btn-primary"
                                            disabled={!newApp.trim() || blocklistBusy}
                                        >
                                            {blocklistBusy ? "Updating…" : "Add"}
                                        </button>
                                    </div>
                                    {blocklistMessage && (
                                        <p
                                            className={`settings-message ${blocklistMessage.startsWith("Blocklist update failed") ? "settings-message--error" : ""}`}
                                            role={blocklistMessage.startsWith("Blocklist update failed") ? "alert" : "status"}
                                            aria-label={blocklistMessage.startsWith("Blocklist update failed") ? "Blocklist update failed" : undefined}
                                        >
                                            {blocklistMessage}
                                        </p>
                                    )}
                                </section>
                            </SettingsTabPanel>
                            <SettingsTabPanel idPrefix={TABS_ID} id="voice" active={settingsTab === "voice"} direction={tabDirection}>
                                <section className="panel-section settings-section--voice" aria-labelledby="settings-voice-title">
                                    <h3 id="settings-voice-title">Voice</h3>
                                    <p className="section-hint">Use the microphone controls in Home and Search when you want to speak to FNDR.</p>
                                    <VoiceOutputSection />
                                </section>
                            </SettingsTabPanel>
                            <SettingsTabPanel idPrefix={TABS_ID} id="ai" active={settingsTab === "ai"} direction={tabDirection}>
                                {settingsTab === "ai" && <section className="panel-section" aria-labelledby="settings-review-title">
                                    <h3 id="settings-review-title">Memory review</h3>
                                    <MemoryReviewControls enabled={isOpen} />
                                </section>}
                                <section className="panel-section settings-section--agent-access" aria-labelledby="settings-trust-title">
                                    <h3 id="settings-trust-title">Agent access</h3>
                                    <p className="section-hint">Choose whether connected assistants can save notes on this Mac.</p>
                                    <label className="settings-switch-row">
                                        <span>Let assistants add notes</span>
                                        <input
                                            type="checkbox"
                                            role="switch"
                                            className="settings-switch"
                                            aria-describedby="settings-agent-notes-hint"
                                            checked={agentNotesEnabled === true}
                                            disabled={agentNotesEnabled === null || agentNotesBusy}
                                            onChange={() => void handleToggleAgentNotes()}
                                        />
                                    </label>
                                    <p className="section-hint" id="settings-agent-notes-hint">
                                        Connected assistants can save labeled notes and decision records locally.
                                        Turning this off keeps existing records.
                                    </p>
                                    {agentNotesError && (
                                        <p
                                            className="settings-message settings-message--error"
                                            role="alert"
                                            aria-label="Assistant notes update failed"
                                        >
                                            {agentNotesError}
                                        </p>
                                    )}
                                </section>
                                <section className="panel-section" aria-label="Action controls">
                                    <ActionApprovalPanel embedded />
                                </section>
                                <NotchDoSettings />
                                <section className="panel-section settings-section--models" aria-labelledby="settings-models-title">
                                    <h3 id="settings-models-title">Models</h3>
                                    <p className="section-hint">
                                        What intelligence is available locally, and why a feature may be limited.
                                    </p>
                                    <p className="section-hint">
                                        Last text backend: {status?.last_text_backend === "apple_foundation"
                                            ? "Apple on-device model"
                                            : status?.last_text_backend === "local_gguf"
                                                ? "Downloaded Qwen model"
                                                : status?.last_text_backend === "unavailable"
                                                    ? "No text model available"
                                                : "No text model call yet"}
                                    </p>
                                    <label className="settings-switch-row">
                                        <span>Use Apple on-device model</span>
                                        <input
                                            type="checkbox"
                                            role="switch"
                                            className="settings-switch"
                                            checked={appleModel?.enabled === true}
                                            disabled={!appleModel || appleModelBusy || appleModel.availability !== "available"}
                                            onChange={() => void handleToggleAppleModel()}
                                        />
                                    </label>
                                    <p className="section-hint">
                                        {appleModel?.availability === "available"
                                            ? "Uses Apple's local model for extraction, snippets and answers when Qwen is not installed. Downloaded Qwen adds broader text and visual understanding."
                                            : "Requires macOS 26 or later, a supported Mac, and Apple Intelligence turned on and ready."}
                                    </p>
                                    {appleModelError && <p className="settings-message settings-message--error" role="alert">{appleModelError}</p>}
                                    {status?.embedding_backend === "unavailable" && (
                                        <p className="model-error" role="alert">
                                            Capture is paused until the embedding model is available, so FNDR does not store memories with unusable embeddings.
                                        </p>
                                    )}
                                    <ul className="model-readiness-list">
                                        {readyModels.map((model) => (
                                            <li key={model.id}><strong>{model.name}</strong> <span>Ready</span></li>
                                        ))}
                                        {models.length === 0 && <li>Checking local model readiness…</li>}
                                        {models.length > 0 && readyModels.length === 0 && (
                                            <li>No local models are ready. Finish model setup to enable AI features.</li>
                                        )}
                                    </ul>
                                    {readyModels.filter((model) => model.pixel_available === false && model.bundle_download_url).map((model) => {
                                        const isDownload = modelDownload.model_id === model.id;
                                        const busy = isDownload && ["preparing", "downloading", "finalizing"].includes(modelDownload.state);
                                        const failed = isDownload && modelDownload.state === "failed";
                                        return (
                                            <div key={`${model.id}-image`} className="model-download-option">
                                                <span>Image support for {model.name}. The text model is ready.</span>
                                                {busy ? (
                                                    <span role="status">Downloading image support · {Math.round(Math.min(100, Math.max(0, modelDownload.percent)))}%</span>
                                                ) : startingImageModel === model.id ? (
                                                    <span role="status">Starting image support…</span>
                                                ) : (
                                                    <button type="button" className="ui-action-btn btn-secondary" disabled={startingImageModel !== null} onClick={() => void handleAddImageSupport(model)}>
                                                        Add image support
                                                    </button>
                                                )}
                                                {failed && <span role="status">Image support could not be downloaded. The text model remains ready. Try again.</span>}
                                            </div>
                                        );
                                    })}
                                    {models.filter((model) => !model.required && model.download_url !== "already_downloaded").map((model) => (
                                        <div key={model.id} className="model-download-option">
                                            <span><strong>{model.name}</strong> · {model.size_label} · {model.description}</span>
                                            <button type="button" className="ui-action-btn btn-secondary" onClick={() => void handleGetModel(model)}>
                                                Get it
                                            </button>
                                        </div>
                                    ))}
                                    {modelsMessage && <p className="section-hint" role="status">{modelsMessage}</p>}
                                </section>
                                <section className="panel-section settings-section--updates" aria-labelledby="settings-updates-title">
                                    <h3 id="settings-updates-title">Updates</h3>
                                    <p className="section-hint">Keep FNDR and its required components ready to use.</p>
                                    <SetupCenter embedded />
                                </section>
                            </SettingsTabPanel>
                        </div>
                </EdgeSheet>,
                document.body,
            )}
        </div>
    );
}
