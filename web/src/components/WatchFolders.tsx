import { useEffect, useMemo, useState } from "react";
import { X, Play, Pencil, Eye } from "lucide-react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { formatBytes } from "../lib/format";
import { showToast } from "../lib/toast";
import ConfirmDialog from "./ui/ConfirmDialog";
import ServerDirectoryPicker from "./ui/ServerDirectoryPicker";
import Modal from "./ui/Modal";
import SkeletonList from "./ui/Skeleton";

interface LibraryPreviewSample {
    path: string;
    action: "skip" | "remux" | "encode" | "error";
    reason: string;
    size_bytes: number;
}

interface LibraryPreviewResponse {
    scanned: number;
    truncated: boolean;
    counts: {
        skip: number;
        remux: number;
        encode: number;
        error: number;
    };
    bytes_under_consideration: {
        skip: number;
        remux: number;
        encode: number;
    };
    samples: LibraryPreviewSample[];
}

interface WatchDir {
    id: number;
    path: string;
    is_recursive: boolean;
    profile_id: number | null;
}

interface LibraryProfile {
    id: number;
    name: string;
    preset: string;
    codec: "av1" | "hevc" | "h264";
    quality_profile: "speed" | "balanced" | "quality";
    hdr_mode: "preserve" | "tonemap";
    audio_mode: "copy" | "aac" | "aac_stereo";
    crf_override: number | null;
    notes: string | null;
    builtin: boolean;
}

interface ProfileDraft {
    name: string;
    preset: string;
    codec: "av1" | "hevc" | "h264";
    quality_profile: "speed" | "balanced" | "quality";
    hdr_mode: "preserve" | "tonemap";
    audio_mode: "copy" | "aac" | "aac_stereo";
    crf_override: string;
    notes: string;
}

interface SettingsBundleResponse {
    settings: {
        scanner: {
            directories: string[];
            extra_watch_dirs?: Array<{ path: string; is_recursive: boolean }>;
        };
        [key: string]: unknown;
    };
}

function draftFromProfile(profile: LibraryProfile): ProfileDraft {
    return {
        name: profile.builtin ? `${profile.name} Custom` : profile.name,
        preset: profile.preset,
        codec: profile.codec,
        quality_profile: profile.quality_profile,
        hdr_mode: profile.hdr_mode,
        audio_mode: profile.audio_mode,
        crf_override: profile.crf_override === null ? "" : String(profile.crf_override),
        notes: profile.notes ?? "",
    };
}

export default function WatchFolders() {
    const [dirs, setDirs] = useState<WatchDir[]>([]);
    const [profiles, setProfiles] = useState<LibraryProfile[]>([]);
    const [presets, setPresets] = useState<LibraryProfile[]>([]);
    const [dirInput, setDirInput] = useState("");
    const [loading, setLoading] = useState(true);
    const [scanning, setScanning] = useState(false);
    const [assigningDirId, setAssigningDirId] = useState<number | null>(null);
    const [savingProfile, setSavingProfile] = useState(false);
    const [error, setError] = useState<string | null>(null);
    const [pendingRemovePath, setPendingRemovePath] = useState<string | null>(null);
    const [pickerOpen, setPickerOpen] = useState<boolean>(false);
    const [customizeDir, setCustomizeDir] = useState<WatchDir | null>(null);
    const [profileDraft, setProfileDraft] = useState<ProfileDraft | null>(null);
    const [previewPath, setPreviewPath] = useState<string | null>(null);
    const [previewLoading, setPreviewLoading] = useState(false);
    const [previewData, setPreviewData] = useState<LibraryPreviewResponse | null>(null);
    const [previewError, setPreviewError] = useState<string | null>(null);
    const closeCustomize = () => {
        setCustomizeDir(null);
        setProfileDraft(null);
    };

    const builtinProfiles = useMemo(
        () => profiles.filter((profile) => profile.builtin),
        [profiles]
    );
    const customProfiles = useMemo(
        () => profiles.filter((profile) => !profile.builtin),
        [profiles]
    );

    const fetchBundle = async () => apiJson<SettingsBundleResponse>("/api/settings/bundle");

    const fetchDirs = async () => {
        // Fetch both canonical library dirs and extra watch dirs, merge them for the UI
        const [bundle, watchDirs] = await Promise.all([
            fetchBundle(),
            apiJson<WatchDir[]>("/api/settings/watch-dirs")
        ]);

        const merged: WatchDir[] = [];
        const seen = new Set<string>();

        // Canonical roots get mapped to WatchDir structure (id is synthetic/negative, profile_id is null)
        bundle.settings.scanner.directories.forEach((dir, idx) => {
            if (!seen.has(dir)) {
                seen.add(dir);
                merged.push({ id: -(idx + 1), path: dir, is_recursive: true, profile_id: null });
            }
        });

        // Extra watch dirs append (usually they would be stored in the DB)
        watchDirs.forEach(wd => {
            if (!seen.has(wd.path)) {
                seen.add(wd.path);
                merged.push(wd);
            } else {
                // If it exists in both, prefer the DB version so we have a real ID for profiles
                const existing = merged.find(m => m.path === wd.path);
                if (existing) {
                    existing.id = wd.id;
                    existing.is_recursive = wd.is_recursive;
                    existing.profile_id = wd.profile_id;
                }
            }
        });

        setDirs(merged);
    };

    const saveLibraryDirs = async (
        bundle: SettingsBundleResponse,
        nextDirectories: string[]
    ) => {
        await apiAction("/api/settings/bundle", {
            method: "PUT",
            headers: { "Content-Type": "application/json" },
            body: JSON.stringify({
                ...bundle.settings,
                scanner: {
                    ...bundle.settings.scanner,
                    directories: nextDirectories,
                },
            }),
        });
    };

    const fetchProfiles = async () => {
        const data = await apiJson<LibraryProfile[]>("/api/profiles");
        setProfiles(data);
    };

    const fetchPresets = async () => {
        const data = await apiJson<LibraryProfile[]>("/api/profiles/presets");
        setPresets(data);
    };

    const refreshAll = async () => {
        try {
            await Promise.all([fetchDirs(), fetchProfiles(), fetchPresets()]);
            setError(null);
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to load watch folders";
            setError(message);
            showToast({ kind: "error", title: "Folders", message });
        } finally {
            setLoading(false);
        }
    };

    useEffect(() => {
        void refreshAll();
    }, []);

    const openPreview = async (path: string) => {
        setPreviewPath(path);
        setPreviewData(null);
        setPreviewError(null);
        setPreviewLoading(true);
        try {
            const data = await apiJson<LibraryPreviewResponse>("/api/v1/library/preview", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ path }),
            });
            setPreviewData(data);
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to preview folder";
            setPreviewError(message);
        } finally {
            setPreviewLoading(false);
        }
    };

    const closePreview = () => {
        setPreviewPath(null);
        setPreviewData(null);
        setPreviewError(null);
        setPreviewLoading(false);
    };

    const triggerScan = async (forceFull = false) => {
        setScanning(true);
        setError(null);
        try {
            const url = forceFull
                ? "/api/scan/start?full=true"
                : "/api/scan/start";
            await apiAction(url, { method: "POST" });
            showToast({
                kind: "success",
                title: "Scan",
                message: forceFull
                    ? "Full scan started. Every file will be re-analyzed."
                    : "Library scan started.",
            });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to start scan";
            setError(message);
            showToast({ kind: "error", title: "Scan", message });
        } finally {
            window.setTimeout(() => setScanning(false), 1200);
        }
    };

    const addDirectory = async (targetPath: string) => {
        const normalized = targetPath.trim();
        if (!normalized) return;
        if (dirs.some((d) => d.path === normalized)) {
            showToast({ kind: "error", title: "Folders", message: "Folder already exists." });
            return;
        }

        try {
            const createdDir = await apiJson<WatchDir>("/api/settings/watch-dirs", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                    path: normalized,
                    is_recursive: true,
                }),
            });

            try {
                const bundle = await fetchBundle();
                const currentDirs = bundle.settings.scanner.directories;
                if (!currentDirs.includes(createdDir.path)) {
                    await saveLibraryDirs(bundle, [...currentDirs, createdDir.path]);
                }
            } catch (e) {
                await apiAction(`/api/settings/watch-dirs/${createdDir.id}`, {
                    method: "DELETE",
                }).catch(() => undefined);
                throw e;
            }

            setDirInput("");
            setError(null);
            await fetchDirs();
            showToast({ kind: "success", title: "Folders", message: "Folder added." });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to add directory";
            setError(message);
            showToast({ kind: "error", title: "Folders", message });
        }
    };

    const removeDirectory = async (dirPath: string) => {
        const dir = dirs.find((d) => d.path === dirPath);
        if (!dir) return;

        try {
            if (dir.id > 0) {
                await apiAction(`/api/settings/watch-dirs/${dir.id}`, {
                    method: "DELETE",
                });
            }

            try {
                const bundle = await fetchBundle();
                const filteredDirs = bundle.settings.scanner.directories.filter(
                    (candidate) => candidate !== dirPath
                );
                if (filteredDirs.length !== bundle.settings.scanner.directories.length) {
                    await saveLibraryDirs(bundle, filteredDirs);
                }
            } catch (e) {
                if (dir.id > 0) {
                    await apiAction("/api/settings/watch-dirs", {
                        method: "POST",
                        headers: { "Content-Type": "application/json" },
                        body: JSON.stringify({
                            path: dir.path,
                            is_recursive: dir.is_recursive,
                        }),
                    }).catch(() => undefined);
                }
                throw e;
            }

            setError(null);
            await fetchDirs();
            showToast({ kind: "success", title: "Folders", message: "Folder removed." });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to remove directory";
            setError(message);
            showToast({ kind: "error", title: "Folders", message });
        }
    };

    const assignProfile = async (dirId: number, profileId: number | null) => {
        // Can only assign profiles to DB-backed rows
        if (dirId < 0) {
            showToast({ kind: "error", title: "Profiles", message: "This directory must be re-added to support profiles." });
            return;
        }

        setAssigningDirId(dirId);
        try {
            await apiAction(`/api/watch-dirs/${dirId}/profile`, {
                method: "PATCH",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ profile_id: profileId }),
            });
            await fetchDirs();
            setError(null);
            showToast({
                kind: "success",
                title: "Profiles",
                message: profileId === null ? "Watch folder now uses global settings." : "Profile assigned.",
            });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to assign profile";
            setError(message);
            showToast({ kind: "error", title: "Profiles", message });
        } finally {
            setAssigningDirId(null);
        }
    };

    const openCustomizeModal = (dir: WatchDir) => {
        if (dir.id < 0) {
             showToast({ kind: "error", title: "Profiles", message: "This directory must be re-added to support custom profiles." });
             return;
        }

        const selectedProfile = profiles.find((profile) => profile.id === dir.profile_id);
        const fallbackPreset =
            presets.find((preset) => preset.preset === "balanced")
            ?? presets[0]
            ?? builtinProfiles[0]
            ?? selectedProfile;

        const baseProfile = selectedProfile ?? fallbackPreset;
        if (!baseProfile) {
            showToast({
                kind: "error",
                title: "Profiles",
                message: "Preset definitions are unavailable right now.",
            });
            return;
        }

        setCustomizeDir(dir);
        setProfileDraft(draftFromProfile(baseProfile));
    };

    const saveCustomProfile = async (event: React.FormEvent) => {
        event.preventDefault();
        if (!customizeDir || !profileDraft) {
            return;
        }

        setSavingProfile(true);
        try {
            const created = await apiJson<LibraryProfile>("/api/profiles", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                    name: profileDraft.name,
                    preset: profileDraft.preset,
                    codec: profileDraft.codec,
                    quality_profile: profileDraft.quality_profile,
                    hdr_mode: profileDraft.hdr_mode,
                    audio_mode: profileDraft.audio_mode,
                    crf_override: profileDraft.crf_override.trim()
                        ? Number(profileDraft.crf_override)
                        : null,
                    notes: profileDraft.notes.trim() || null,
                }),
            });

            await apiAction(`/api/watch-dirs/${customizeDir.id}/profile`, {
                method: "PATCH",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ profile_id: created.id }),
            });

            await Promise.all([fetchProfiles(), fetchDirs()]);
            setCustomizeDir(null);
            setProfileDraft(null);
            setError(null);
            showToast({
                kind: "success",
                title: "Profiles",
                message: "Custom profile created and assigned.",
            });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to save custom profile";
            setError(message);
            showToast({ kind: "error", title: "Profiles", message });
        } finally {
            setSavingProfile(false);
        }
    };

    const fieldClass =
        "w-full rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 text-sm text-helios-ink outline-none focus:border-helios-solar disabled:opacity-60";
    const labelClass = "text-sm text-helios-slate";

    const previewRows: Array<{ label: string; count: number; bytes: number }> = previewData
        ? [
            { label: "Encode", count: previewData.counts.encode, bytes: previewData.bytes_under_consideration.encode },
            { label: "Remux", count: previewData.counts.remux, bytes: previewData.bytes_under_consideration.remux },
            { label: "Skip", count: previewData.counts.skip, bytes: previewData.bytes_under_consideration.skip },
        ]
        : [];

    return (
        <div className="space-y-8" aria-live="polite">
            <section className="space-y-4">
                <div className="flex flex-wrap items-start justify-between gap-4">
                    <div className="space-y-1">
                        <h3 className="text-sm font-semibold text-helios-ink">Folders</h3>
                        <p className="text-[13px] text-helios-slate">
                            Alchemist scans these folders and watches them for new files.
                        </p>
                    </div>
                    <div className="flex items-center gap-2">
                        <button
                            type="button"
                            onClick={() => void triggerScan(true)}
                            disabled={loading || scanning}
                            title="Re-analyze every file, ignoring caches."
                            className="rounded-md px-3 py-1.5 text-sm text-helios-slate transition-colors hover:bg-helios-surface-soft hover:text-helios-ink disabled:opacity-50"
                        >
                            Full rescan
                        </button>
                        <button
                            type="button"
                            onClick={() => void triggerScan(false)}
                            disabled={loading || scanning}
                            className="inline-flex items-center gap-2 rounded-md border border-helios-line/30 px-3 py-1.5 text-sm text-helios-ink transition-colors hover:bg-helios-surface-soft disabled:opacity-50"
                        >
                            <Play size={14} className={scanning ? "animate-spin" : ""} />
                            {scanning ? "Scanning..." : "Scan now"}
                        </button>
                    </div>
                </div>

                {error && (
                    <div className="rounded-md border border-status-error/30 bg-status-error/10 px-3 py-2 text-sm text-status-error">
                        {error}
                    </div>
                )}

                {loading ? (
                    <SkeletonList count={3} itemClassName="h-14 w-full" />
                ) : (
                    <>
                        <div className="flex flex-col gap-2 sm:flex-row sm:items-center">
                            <input
                                type="text"
                                aria-label="Folder path"
                                value={dirInput}
                                onChange={(e) => setDirInput(e.target.value)}
                                onKeyDown={(e) => {
                                    if (e.key === "Enter") {
                                        e.preventDefault();
                                        void addDirectory(dirInput);
                                    }
                                }}
                                placeholder="/path/to/media"
                                className={`${fieldClass} flex-1 font-mono`}
                            />
                            <div className="flex gap-2">
                                <button
                                    type="button"
                                    onClick={() => setPickerOpen(true)}
                                    className="rounded-md border border-helios-line/30 px-3 py-2 text-sm text-helios-ink transition-colors hover:bg-helios-surface-soft"
                                >
                                    Browse
                                </button>
                                <button
                                    type="button"
                                    onClick={() => void addDirectory(dirInput)}
                                    disabled={!dirInput.trim()}
                                    className="rounded-md bg-helios-solar px-4 py-2 text-sm font-medium text-helios-main transition-opacity hover:opacity-90 disabled:cursor-not-allowed disabled:opacity-50"
                                >
                                    Add
                                </button>
                            </div>
                        </div>

                        {dirs.length > 0 ? (
                            <div className="divide-y divide-helios-line/20 rounded-md border border-helios-line/30">
                                {dirs.map((dir) => (
                                    <div key={dir.path} className="flex flex-col gap-3 px-4 py-3 md:flex-row md:items-center">
                                        <p
                                            className="min-w-0 flex-1 break-all font-mono text-sm text-helios-ink"
                                            title={dir.path}
                                        >
                                            {dir.path}
                                        </p>
                                        <div className="flex items-center gap-1">
                                            <select
                                                aria-label={`Profile for ${dir.path}`}
                                                value={dir.profile_id === null ? "" : String(dir.profile_id)}
                                                onChange={(event) => {
                                                    const value = event.target.value;
                                                    void assignProfile(
                                                        dir.id,
                                                        value === "" ? null : Number(value)
                                                    );
                                                }}
                                                disabled={assigningDirId === dir.id || dir.id < 0}
                                                className="mr-1 w-full rounded-md border border-helios-line/30 bg-helios-main px-2.5 py-1.5 text-sm text-helios-ink outline-none focus:border-helios-solar disabled:opacity-60 md:w-56"
                                            >
                                                <option value="">Global settings</option>
                                                {builtinProfiles.map((profile) => (
                                                    <option key={profile.id} value={profile.id}>
                                                        {profile.name}
                                                    </option>
                                                ))}
                                                {customProfiles.length > 0 ? (
                                                    <option value="divider" disabled>
                                                        ──────────
                                                    </option>
                                                ) : null}
                                                {customProfiles.map((profile) => (
                                                    <option key={profile.id} value={profile.id}>
                                                        {profile.name}
                                                    </option>
                                                ))}
                                            </select>
                                            <button
                                                type="button"
                                                onClick={() => void openPreview(dir.path)}
                                                className="rounded-md p-2 text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                                                title="Preview what Alchemist would do with this folder"
                                                aria-label={`Preview ${dir.path}`}
                                            >
                                                <Eye size={15} />
                                            </button>
                                            <button
                                                type="button"
                                                onClick={() => openCustomizeModal(dir)}
                                                disabled={dir.id < 0}
                                                className="rounded-md p-2 text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink disabled:opacity-50"
                                                title="Customize profile"
                                            >
                                                <Pencil size={15} />
                                            </button>
                                            <button
                                                type="button"
                                                onClick={() => setPendingRemovePath(dir.path)}
                                                className="rounded-md p-2 text-helios-slate hover:bg-helios-surface-soft hover:text-status-error"
                                                aria-label={`Remove ${dir.path}`}
                                            >
                                                <X size={15} />
                                            </button>
                                        </div>
                                    </div>
                                ))}
                            </div>
                        ) : (
                            <p className="py-6 text-center text-sm text-helios-slate">
                                No folders yet. Type a path above or browse the server.
                            </p>
                        )}
                    </>
                )}
            </section>

            <ConfirmDialog
                open={pendingRemovePath !== null}
                title="Remove folder"
                description={`Stop watching ${pendingRemovePath} for new media?`}
                confirmLabel="Remove"
                tone="danger"
                onClose={() => setPendingRemovePath(null)}
                onConfirm={async () => {
                    if (pendingRemovePath === null) return;
                    await removeDirectory(pendingRemovePath);
                    setPendingRemovePath(null);
                }}
            />

            <Modal
                open={customizeDir !== null && profileDraft !== null}
                onClose={closeCustomize}
                labelledBy="customize-profile-title"
                maxWidth="max-w-2xl"
                panelClassName="p-6"
            >
                {customizeDir && profileDraft ? (
                    <>
                        <div className="flex items-start justify-between gap-4">
                            <div className="min-w-0">
                                <h3 id="customize-profile-title" className="text-lg font-semibold text-helios-ink">Customize profile</h3>
                                <p className="mt-1 break-all text-sm text-helios-slate">
                                    New profile for <span className="font-mono">{customizeDir.path}</span>
                                </p>
                            </div>
                            <button
                                type="button"
                                onClick={closeCustomize}
                                className="rounded-md p-2 text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                                aria-label="Close"
                            >
                                <X size={18} />
                            </button>
                        </div>

                        <form onSubmit={saveCustomProfile} className="mt-6 space-y-4">
                            <div className="grid grid-cols-1 gap-4 md:grid-cols-2">
                                <div className="space-y-1.5">
                                    <label htmlFor="profile-name" className={labelClass}>Name</label>
                                    <input
                                        id="profile-name"
                                        type="text"
                                        value={profileDraft.name}
                                        onChange={(event) => setProfileDraft({ ...profileDraft, name: event.target.value })}
                                        className={fieldClass}
                                    />
                                </div>
                                <div className="space-y-1.5">
                                    <label htmlFor="profile-preset" className={labelClass}>Starting preset</label>
                                    <select
                                        id="profile-preset"
                                        value={profileDraft.preset}
                                        onChange={(event) => setProfileDraft({ ...profileDraft, preset: event.target.value as ProfileDraft["preset"] })}
                                        className={fieldClass}
                                    >
                                        {presets.map((preset) => (
                                            <option key={preset.id} value={preset.preset}>
                                                {preset.name}
                                            </option>
                                        ))}
                                    </select>
                                </div>
                                <div className="space-y-1.5">
                                    <label htmlFor="profile-codec" className={labelClass}>Codec</label>
                                    <select
                                        id="profile-codec"
                                        value={profileDraft.codec}
                                        onChange={(event) => setProfileDraft({ ...profileDraft, codec: event.target.value as ProfileDraft["codec"] })}
                                        className={fieldClass}
                                    >
                                        <option value="av1">AV1</option>
                                        <option value="hevc">HEVC</option>
                                        <option value="h264">H.264</option>
                                    </select>
                                </div>
                                <div className="space-y-1.5">
                                    <label htmlFor="profile-quality" className={labelClass}>Quality profile</label>
                                    <select
                                        id="profile-quality"
                                        value={profileDraft.quality_profile}
                                        onChange={(event) => setProfileDraft({ ...profileDraft, quality_profile: event.target.value as ProfileDraft["quality_profile"] })}
                                        className={fieldClass}
                                    >
                                        <option value="speed">Speed</option>
                                        <option value="balanced">Balanced</option>
                                        <option value="quality">Quality</option>
                                    </select>
                                </div>
                                <div className="space-y-1.5">
                                    <label htmlFor="profile-hdr" className={labelClass}>HDR</label>
                                    <select
                                        id="profile-hdr"
                                        value={profileDraft.hdr_mode}
                                        onChange={(event) => setProfileDraft({ ...profileDraft, hdr_mode: event.target.value as ProfileDraft["hdr_mode"] })}
                                        className={fieldClass}
                                    >
                                        <option value="preserve">Preserve</option>
                                        <option value="tonemap">Tonemap to SDR</option>
                                    </select>
                                </div>
                                <div className="space-y-1.5">
                                    <label htmlFor="profile-audio" className={labelClass}>Audio</label>
                                    <select
                                        id="profile-audio"
                                        value={profileDraft.audio_mode}
                                        onChange={(event) => setProfileDraft({ ...profileDraft, audio_mode: event.target.value as ProfileDraft["audio_mode"] })}
                                        className={fieldClass}
                                    >
                                        <option value="copy">Copy</option>
                                        <option value="aac">AAC</option>
                                        <option value="aac_stereo">AAC stereo</option>
                                    </select>
                                </div>
                                <div className="space-y-1.5">
                                    <label htmlFor="profile-crf" className={labelClass}>CRF override</label>
                                    <input
                                        id="profile-crf"
                                        type="number"
                                        value={profileDraft.crf_override}
                                        onChange={(event) => setProfileDraft({ ...profileDraft, crf_override: event.target.value })}
                                        placeholder="Preset default"
                                        className={fieldClass}
                                    />
                                </div>
                            </div>

                            <div className="space-y-1.5">
                                <label htmlFor="profile-notes" className={labelClass}>Notes</label>
                                <textarea
                                    id="profile-notes"
                                    value={profileDraft.notes}
                                    onChange={(event) => setProfileDraft({ ...profileDraft, notes: event.target.value })}
                                    rows={3}
                                    className={fieldClass}
                                />
                            </div>

                            <div className="flex justify-end gap-2">
                                <button
                                    type="button"
                                    onClick={closeCustomize}
                                    className="rounded-md px-4 py-2 text-sm text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                                >
                                    Cancel
                                </button>
                                <button
                                    type="submit"
                                    disabled={savingProfile}
                                    className="rounded-md bg-helios-solar px-4 py-2 text-sm font-medium text-helios-main hover:brightness-110 disabled:opacity-60"
                                >
                                    {savingProfile ? "Saving..." : "Save profile"}
                                </button>
                            </div>
                        </form>
                    </>
                ) : null}
            </Modal>

            <ServerDirectoryPicker
                open={pickerOpen}
                title="Select folder"
                description="Choose a folder for Alchemist to scan and watch."
                onClose={() => setPickerOpen(false)}
                onSelect={(selectedPath) => {
                    setDirInput(selectedPath);
                    setPickerOpen(false);
                }}
            />

            <Modal
                open={previewPath !== null}
                onClose={closePreview}
                labelledBy="preview-modal-title"
                maxWidth="max-w-2xl"
                panelClassName="p-6"
            >
                {previewPath !== null ? (
                    <>
                        <div className="flex items-start justify-between gap-4">
                            <div className="min-w-0">
                                <h3
                                    id="preview-modal-title"
                                    className="text-lg font-semibold text-helios-ink"
                                >
                                    Plan preview
                                </h3>
                                <p
                                    className="mt-1 break-all font-mono text-[13px] text-helios-slate"
                                    title={previewPath}
                                >
                                    {previewPath}
                                </p>
                            </div>
                            <button
                                type="button"
                                onClick={closePreview}
                                className="shrink-0 rounded-md p-2 text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                                aria-label="Close preview"
                            >
                                <X size={18} />
                            </button>
                        </div>

                        <div className="mt-5">
                            {previewLoading ? (
                                <p className="py-12 text-center text-sm text-helios-slate">
                                    Probing files and running the planner...
                                </p>
                            ) : previewError ? (
                                <div className="rounded-md border border-status-error/30 bg-status-error/10 px-3 py-2 text-sm text-status-error">
                                    {previewError}
                                </div>
                            ) : previewData ? (
                                <div className="space-y-4">
                                    <dl className="flex flex-wrap gap-x-8 gap-y-2 text-sm">
                                        {previewRows.map((row) => (
                                            <div key={row.label}>
                                                <dt className="text-helios-slate">{row.label}</dt>
                                                <dd className="text-helios-ink">
                                                    <span className="font-medium">{row.count}</span>
                                                    <span className="ml-2 text-[13px] text-helios-slate">{formatBytes(row.bytes)}</span>
                                                </dd>
                                            </div>
                                        ))}
                                    </dl>

                                    <p className="text-[13px] text-helios-slate">
                                        Scanned {previewData.scanned} file
                                        {previewData.scanned === 1 ? "" : "s"}
                                        {previewData.counts.error > 0
                                            ? ` (${previewData.counts.error} probe error${previewData.counts.error === 1 ? "" : "s"})`
                                            : ""}
                                        {previewData.truncated ? ". Partial preview: the folder has more files." : ""}
                                    </p>

                                    <div className="max-h-72 overflow-y-auto rounded-md border border-helios-line/30">
                                        <table className="w-full text-[13px]">
                                            <thead className="sticky top-0 bg-helios-surface text-helios-slate">
                                                <tr>
                                                    <th className="px-3 py-2 text-left font-medium">Action</th>
                                                    <th className="px-3 py-2 text-left font-medium">File</th>
                                                    <th className="px-3 py-2 text-left font-medium">Reason</th>
                                                </tr>
                                            </thead>
                                            <tbody className="divide-y divide-helios-line/20">
                                                {previewData.samples.map((s) => (
                                                    <tr key={s.path}>
                                                        <td
                                                            className={`px-3 py-2 align-top capitalize ${
                                                                s.action === "encode"
                                                                    ? "text-helios-solar"
                                                                    : s.action === "error"
                                                                        ? "text-status-error"
                                                                        : s.action === "remux"
                                                                            ? "text-helios-ink"
                                                                            : "text-helios-slate"
                                                            }`}
                                                        >
                                                            {s.action}
                                                        </td>
                                                        <td className="break-all px-3 py-2 align-top font-mono text-helios-ink">
                                                            {s.path}
                                                        </td>
                                                        <td className="px-3 py-2 align-top text-helios-slate">
                                                            {s.reason}
                                                        </td>
                                                    </tr>
                                                ))}
                                            </tbody>
                                        </table>
                                    </div>

                                    <p className="text-[13px] text-helios-slate">
                                        Nothing has been queued. Use Scan now to queue this folder.
                                    </p>
                                </div>
                            ) : null}
                        </div>
                    </>
                ) : null}
            </Modal>
        </div>
    );
}
