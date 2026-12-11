import { useState, useEffect } from "react";
import { X, Download, RefreshCw } from "lucide-react";
import { apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import Modal from "./ui/Modal";

interface SystemInfo {
    ffmpeg_version: string;
    is_docker: boolean;
    os_version: string;
    version: string;
    cpu_count: number;
    total_memory_gb: number;
}

interface UpdateInfo {
    current_version: string;
    channel: "stable" | "rc" | "nightly";
    latest_version: string | null;
    release_url: string | null;
    update_available: boolean;
    install_type: "docker" | "homebrew" | "aur" | "source" | "direct_binary" | "windows_exe" | "unknown";
    can_self_update: boolean;
    action: "self_update" | "guided" | "unsupported";
    guidance: string | null;
    guidance_command: string | null;
    verification_status: "verified" | "public_key_unavailable" | "manifest_unavailable" | "failed";
    verification_error: string | null;
}

interface UpdateInstallResponse {
    install_state: "up_to_date" | "draining" | "restarting";
    message?: string;
    active_jobs?: number;
    status: UpdateInfo;
}

/** How long the install request may take: backup, download and hand-off. */
const UPDATE_INSTALL_TIMEOUT_MS = 15 * 60 * 1000;

function isAbortError(error: unknown): boolean {
    return error instanceof DOMException && error.name === "AbortError";
}

interface AboutDialogProps {
    isOpen: boolean;
    onClose: () => void;
    /** The About button's position, so the dialog grows out of it. */
    originRect?: DOMRect | null;
}

export default function AboutDialog({ isOpen, onClose, originRect = null }: AboutDialogProps) {
    const [info, setInfo] = useState<SystemInfo | null>(null);
    const [updateInfo, setUpdateInfo] = useState<UpdateInfo | null>(null);
    const [updateLoading, setUpdateLoading] = useState(false);
    const [installing, setInstalling] = useState(false);

    useEffect(() => {
        if (isOpen && !info) {
            apiJson<SystemInfo>("/api/system/info")
                .then(setInfo)
                .catch((e: unknown) => {
                    const message = isApiError(e) ? e.message : "Failed to load version info";
                    showToast({ kind: "error", title: "About", message });
                });
        }
    }, [isOpen, info]);

    useEffect(() => {
        if (isOpen && !updateInfo) {
            apiJson<UpdateInfo>("/api/system/update")
                .then(setUpdateInfo)
                .catch(() => {
                    // Non-critical; keep update checks soft-fail.
                });
        }
    }, [isOpen, updateInfo]);

    const refreshUpdateInfo = async () => {
        setUpdateLoading(true);
        try {
            const data = await apiJson<UpdateInfo>("/api/system/update/check", { method: "POST" });
            setUpdateInfo(data);
            showToast({ kind: "success", title: "Updates", message: "Update status refreshed." });
        } catch (error) {
            const message = isApiError(error) ? error.message : "Failed to check for updates.";
            showToast({ kind: "error", title: "Updates", message });
        } finally {
            setUpdateLoading(false);
        }
    };

    const installUpdate = async () => {
        setInstalling(true);
        try {
            // The server backs up the database and downloads the release
            // before it answers, which can take minutes on a large library;
            // the default 30 s timeout gave up while the install went on.
            const payload = await apiJson<UpdateInstallResponse>("/api/system/update/install", {
                method: "POST",
                timeoutMs: UPDATE_INSTALL_TIMEOUT_MS,
            });
            setUpdateInfo(payload.status);
            showToast({
                kind: payload.install_state === "draining" ? "info" : "success",
                title: "Updates",
                message: payload.message ?? "Update install started.",
                durationMs: 6000,
            });
        } catch (error) {
            const message = isApiError(error)
                ? error.message
                : isAbortError(error)
                    ? "No answer from the server yet. The update may still be installing; check again in a few minutes."
                    : "Failed to install update.";
            showToast({ kind: "error", title: "Updates", message });
        } finally {
            setInstalling(false);
        }
    };

    return (
        <Modal
            open={isOpen}
            onClose={onClose}
            labelledBy="about-dialog-title"
            maxWidth="max-w-md"
            zIndexBase={50}
            originRect={originRect}
        >
            <div className="flex items-start justify-between gap-4 px-6 pb-4 pt-5">
                <div>
                    <h2 id="about-dialog-title" className="text-lg font-semibold text-helios-ink">Alchemist</h2>
                    <p className="mt-0.5 text-sm text-helios-slate">
                        Self-hosted video transcoding
                    </p>
                </div>
                <button
                    type="button"
                    onClick={onClose}
                    aria-label="Close about dialog"
                    className="rounded-md p-2 text-helios-slate transition-colors hover:bg-helios-surface-soft hover:text-helios-ink"
                >
                    <X size={18} />
                </button>
            </div>

            <div className="space-y-5 px-6 pb-6">
                {info ? (
                    <dl className="grid grid-cols-[7rem_1fr] gap-x-4 gap-y-2 text-sm">
                        <InfoRow label="Version" value={`v${info.version}`} />
                        <InfoRow label="FFmpeg" value={info.ffmpeg_version} />
                        <InfoRow label="System" value={info.os_version} />
                        <InfoRow label="Hardware" value={`${info.cpu_count} cores, ${info.total_memory_gb} GB RAM`} />
                        <InfoRow label="Runs in" value={info.is_docker ? "Docker" : "Native host"} />
                    </dl>
                ) : (
                    <p className="text-sm text-helios-slate" aria-live="polite">Loading...</p>
                )}

                {info && updateInfo && (
                    <UpdatePanel
                        updateInfo={updateInfo}
                        updateLoading={updateLoading}
                        installing={installing}
                        onRefresh={refreshUpdateInfo}
                        onInstall={installUpdate}
                    />
                )}

                <p className="border-t border-helios-line/80 pt-4 text-[13px] text-helios-slate">
                    &copy; {new Date().getFullYear()} Alchemist contributors. Released under AGPL-3.0.
                </p>
            </div>
        </Modal>
    );
}

interface UpdatePanelProps {
    updateInfo: UpdateInfo;
    updateLoading: boolean;
    installing: boolean;
    onRefresh: () => void;
    onInstall: () => void;
}

function sentenceCase(value: string | null | undefined): string {
    if (!value) return "Unknown";
    const words = value.split("_").join(" ");
    return words.charAt(0).toUpperCase() + words.slice(1);
}

function UpdatePanel({ updateInfo, updateLoading, installing, onRefresh, onInstall }: UpdatePanelProps) {
    const statusLabel = updateInfo.update_available
        ? `v${updateInfo.latest_version ?? "unknown"} available`
        : updateInfo.latest_version
            ? "Up to date"
            : "No release found";
    const canInstall = updateInfo.update_available && updateInfo.can_self_update;

    return (
        <section className="space-y-2 border-t border-helios-line/80 pt-4">
            <div className="flex items-start justify-between gap-3">
                <div>
                    <h3 className="text-sm font-semibold text-helios-ink">Updates</h3>
                    <p className="mt-0.5 text-sm text-helios-ink">{statusLabel}</p>
                    <p className="mt-0.5 text-[13px] text-helios-slate">
                        {sentenceCase(updateInfo.channel)} channel, {sentenceCase(updateInfo.install_type).toLowerCase()} install, {sentenceCase(updateInfo.verification_status).toLowerCase()}
                    </p>
                </div>
                <button
                    type="button"
                    onClick={onRefresh}
                    disabled={updateLoading || installing}
                    className="rounded-md p-2 text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink disabled:opacity-50"
                    aria-label="Check for updates"
                    title="Check for updates"
                >
                    <RefreshCw size={16} className={updateLoading ? "animate-spin" : ""} />
                </button>
            </div>

            {updateInfo.guidance && (
                <p className="text-sm text-helios-slate">{updateInfo.guidance}</p>
            )}
            {updateInfo.guidance_command && (
                <code className="block break-all rounded-md bg-helios-main px-3 py-2 font-mono text-[13px] text-helios-ink">
                    {updateInfo.guidance_command}
                </code>
            )}
            {updateInfo.verification_error && (
                <p className="text-sm text-status-warning">{updateInfo.verification_error}</p>
            )}

            {(canInstall || (updateInfo.update_available && updateInfo.release_url)) && (
                <div className="flex flex-wrap items-center gap-2 pt-1">
                    {canInstall && (
                        <button
                            type="button"
                            onClick={onInstall}
                            disabled={installing}
                            className="inline-flex items-center gap-2 rounded-md bg-helios-solar px-3 py-1.5 text-sm font-medium text-helios-main hover:brightness-110 disabled:opacity-50"
                        >
                            <Download size={14} />
                            {installing ? "Starting..." : "Drain and install"}
                        </button>
                    )}
                    {updateInfo.update_available && updateInfo.release_url && (
                        <a
                            href={updateInfo.release_url}
                            target="_blank"
                            rel="noreferrer"
                            className="rounded-md border border-helios-line px-3 py-1.5 text-sm text-helios-ink hover:bg-helios-surface-soft"
                        >
                            Release notes
                        </a>
                    )}
                </div>
            )}
        </section>
    );
}

function InfoRow({ label, value }: { label: string; value: string }) {
    return (
        <>
            <dt className="text-helios-slate">{label}</dt>
            <dd className="min-w-0 break-all font-mono text-[13px] leading-5 text-helios-ink">{value}</dd>
        </>
    );
}
