import { useCallback, useEffect, useMemo, useState } from "react";
import { withErrorBoundary } from "./ErrorBoundary";
import {
    ChevronDown,
    Download,
    Play,
    RefreshCw,
    Trash2,
    Upload,
} from "lucide-react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { formatBytes, formatDurationPrecise } from "../lib/format";
import { showToast } from "../lib/toast";
import ConfirmDialog from "./ui/ConfirmDialog";

interface SubtitleStreamMetadata {
    stream_index: number;
    codec_name: string;
    language?: string;
    title?: string;
    burnable: boolean;
}

interface AudioStreamMetadata {
    stream_index: number;
    codec_name: string;
    language?: string;
    title?: string;
    channels?: number;
}

interface MediaAnalysis {
    metadata: {
        path?: string;
        duration_secs: number;
        container: string;
        codec_name: string;
        width: number;
        height: number;
        dynamic_range: string;
        size_bytes: number;
        video_bitrate_bps?: number | null;
        audio_codec?: string | null;
        audio_bitrate_bps?: number | null;
        audio_channels?: number | null;
        audio_streams: AudioStreamMetadata[];
        subtitle_streams: SubtitleStreamMetadata[];
    };
}

interface ConversionSettings {
    output_container: string;
    remux_only: boolean;
    video: {
        codec: string;
        mode: string;
        value: number | null;
        preset: string | null;
        resolution: {
            mode: string;
            width: number | null;
            height: number | null;
            scale_factor: number | null;
        };
        hdr_mode: string;
    };
    audio: {
        codec: string;
        bitrate_kbps: number | null;
        channels: string | null;
    };
    subtitles: {
        mode: string;
    };
}

interface UploadResponse {
    conversion_job_id: number;
    probe: MediaAnalysis;
    normalized_settings: ConversionSettings;
}

interface PreviewEstimate {
    estimated_output_bytes: number;
    estimated_savings_bytes: number;
    estimated_savings_percent: number;
    confidence: string;
    note: string;
}

interface PreviewSummary {
    source: {
        file_name: string;
        container: string;
        video_codec: string;
        resolution: string;
        dynamic_range: string;
        duration_secs: number;
        size_bytes: number;
        audio: string;
        subtitle_count: number;
    };
    planned_output: {
        mode: string;
        container: string;
        video_codec: string;
        resolution: string;
        hdr_mode: string;
        audio: string;
        subtitles: string;
        encoder: string | null;
        backend: string | null;
    };
    estimate: PreviewEstimate;
}

interface PreviewResponse {
    normalized_settings: ConversionSettings;
    command_preview: string;
    summary: PreviewSummary;
}

interface JobStatusResponse {
    id: number;
    status: string;
    progress: number;
    linked_job_id: number | null;
    output_path: string | null;
    download_ready: boolean;
    probe: MediaAnalysis | null;
}

const DEFAULT_SETTINGS: ConversionSettings = {
    output_container: "mkv",
    remux_only: false,
    video: {
        codec: "hevc",
        mode: "crf",
        value: 24,
        preset: "medium",
        resolution: {
            mode: "original",
            width: null,
            height: null,
            scale_factor: null,
        },
        hdr_mode: "preserve",
    },
    audio: {
        codec: "copy",
        bitrate_kbps: 160,
        channels: "auto",
    },
    subtitles: {
        mode: "copy",
    },
};

const QUALITY_VALUES = {
    high: 20,
    balanced: 24,
    small: 28,
} as const;

type QualityKey = keyof typeof QUALITY_VALUES | "custom";

const TERMINAL_CONVERSION_STATES = new Set(["completed", "failed", "cancelled"]);

/** Uploads a file via XHR so we get real upload progress and no client-side
 *  timeout (a large video easily outlasts the default fetch ceiling). Mirrors
 *  `apiFetch`'s cookie auth + 401 handling. */
function uploadConversionFile(
    file: File,
    onProgress: (percent: number) => void,
): Promise<UploadResponse> {
    return new Promise((resolve, reject) => {
        const xhr = new XMLHttpRequest();
        xhr.open("POST", "/api/conversion/uploads");
        xhr.withCredentials = true;
        xhr.upload.onprogress = (event) => {
            if (event.lengthComputable) {
                onProgress(Math.round((event.loaded / event.total) * 100));
            }
        };
        xhr.onload = () => {
            if (xhr.status >= 200 && xhr.status < 300) {
                try {
                    resolve(JSON.parse(xhr.responseText) as UploadResponse);
                } catch {
                    reject(new Error("The server returned a malformed upload response."));
                }
                return;
            }
            if (xhr.status === 401 && typeof window !== "undefined") {
                window.location.href = "/login";
                return;
            }
            reject(new Error(parseXhrError(xhr)));
        };
        xhr.onerror = () => reject(new Error("Upload failed: network error."));
        xhr.onabort = () => reject(new Error("Upload was cancelled."));
        const formData = new FormData();
        formData.append("file", file);
        xhr.send(formData);
    });
}

/** Extracts a human message from an XHR error body (problem+json or text). */
function parseXhrError(xhr: XMLHttpRequest): string {
    const fallback = `Upload failed (${xhr.status})`;
    const text = xhr.responseText?.trim();
    if (!text) return fallback;
    try {
        const body = JSON.parse(text) as { detail?: string; message?: string; error?: { message?: string } };
        return body.detail ?? body.message ?? body.error?.message ?? fallback;
    } catch {
        return text.length < 300 ? text : fallback;
    }
}

export const ConversionToolSafe = withErrorBoundary(ConversionTool, "Conversion");

export function ConversionTool() {
    const [uploading, setUploading] = useState(false);
    const [uploadProgress, setUploadProgress] = useState(0);
    const [previewing, setPreviewing] = useState(false);
    const [starting, setStarting] = useState(false);
    const [advancedOpen, setAdvancedOpen] = useState(false);
    const [status, setStatus] = useState<JobStatusResponse | null>(null);
    const [conversionJobId, setConversionJobId] = useState<number | null>(null);
    const [probe, setProbe] = useState<MediaAnalysis | null>(null);
    const [settings, setSettings] = useState<ConversionSettings>(DEFAULT_SETTINGS);
    const [commandPreview, setCommandPreview] = useState("");
    const [previewSummary, setPreviewSummary] = useState<PreviewSummary | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [previewError, setPreviewError] = useState<string | null>(null);
    const [confirmRemoveOpen, setConfirmRemoveOpen] = useState(false);
    const [pollingLost, setPollingLost] = useState(false);

    useEffect(() => {
        if (!conversionJobId || pollingLost) return;
        // Stop polling once the job reaches a terminal state — there is nothing
        // left to learn, and an idle Convert tab otherwise hits the API forever.
        if (status && TERMINAL_CONVERSION_STATES.has(status.status)) return;
        let consecutiveErrors = 0;
        // A permanently-invalid job id (e.g. the row expired server-side)
        // would otherwise poll a guaranteed-404 every 2s for as long as the
        // tab stays open. Give up after MAX_CONSECUTIVE_ERRORS and let the
        // user explicitly retry instead.
        const MAX_CONSECUTIVE_ERRORS = 5;
        const id = window.setInterval(() => {
            void apiJson<JobStatusResponse>(`/api/conversion/jobs/${conversionJobId}`)
                .then((next) => {
                    consecutiveErrors = 0;
                    setStatus(next);
                })
                .catch((err) => {
                    consecutiveErrors += 1;
                    // Surface a persistent problem instead of silently swallowing it.
                    if (consecutiveErrors === 3) {
                        const message = isApiError(err) ? err.message : "Lost contact with the conversion job.";
                        showToast({ kind: "warning", title: "Conversion", message });
                    }
                    if (consecutiveErrors >= MAX_CONSECUTIVE_ERRORS) {
                        window.clearInterval(id);
                        setPollingLost(true);
                    }
                });
        }, 2000);
        return () => window.clearInterval(id);
    }, [conversionJobId, status?.status, pollingLost]);

    const runPreview = useCallback(
        async (
            settingsToPreview: ConversionSettings,
            options: { silent?: boolean; signal?: AbortSignal } = {}
        ) => {
            if (!conversionJobId) return;
            setPreviewing(true);
            setPreviewError(null);
            try {
                const payload = await apiJson<PreviewResponse>("/api/conversion/preview", {
                    method: "POST",
                    headers: { "Content-Type": "application/json" },
                    signal: options.signal,
                    body: JSON.stringify({
                        conversion_job_id: conversionJobId,
                        settings: settingsToPreview,
                    }),
                });
                const normalizedSignature = JSON.stringify(payload.normalized_settings);
                setSettings((current) =>
                    JSON.stringify(current) === normalizedSignature
                        ? current
                        : payload.normalized_settings
                );
                setCommandPreview(payload.command_preview);
                setPreviewSummary(payload.summary);
                if (!options.silent) {
                    showToast({ kind: "success", title: "Conversion", message: "Preview updated." });
                }
            } catch (err) {
                if (err instanceof DOMException && err.name === "AbortError") {
                    return;
                }
                const message = isApiError(err) ? err.message : "Preview failed";
                setCommandPreview("");
                setPreviewSummary(null);
                setPreviewError(message);
                if (!options.silent) {
                    showToast({ kind: "error", title: "Conversion", message });
                }
            } finally {
                setPreviewing(false);
            }
        },
        [conversionJobId]
    );

    const settingsSignature = JSON.stringify(settings);
    useEffect(() => {
        if (!conversionJobId || !probe) return;
        const controller = new AbortController();
        const timeout = window.setTimeout(() => {
            void runPreview(settings, { silent: true, signal: controller.signal });
        }, 350);
        return () => {
            window.clearTimeout(timeout);
            controller.abort();
        };
    }, [conversionJobId, probe, settingsSignature, runPreview]);

    const uploadFile = async (file: File) => {
        setUploading(true);
        setUploadProgress(0);
        setError(null);
        setPreviewError(null);
        try {
            const payload = await uploadConversionFile(file, setUploadProgress);
            setPollingLost(false);
            setConversionJobId(payload.conversion_job_id);
            setProbe(payload.probe);
            setSettings(payload.normalized_settings);
            setStatus(null);
            setCommandPreview("");
            setPreviewSummary(null);
            showToast({
                kind: "success",
                title: "Conversion",
                message: "File uploaded and probed.",
            });
        } catch (err) {
            const message = err instanceof Error ? err.message : "Upload failed";
            setError(message);
            showToast({ kind: "error", title: "Conversion", message });
        } finally {
            setUploading(false);
            setUploadProgress(0);
        }
    };

    const start = async () => {
        if (!conversionJobId) return;
        setStarting(true);
        try {
            await apiAction(`/api/conversion/jobs/${conversionJobId}/start`, { method: "POST" });
            const payload = await apiJson<JobStatusResponse>(`/api/conversion/jobs/${conversionJobId}`);
            setStatus(payload);
            showToast({ kind: "success", title: "Conversion", message: "Conversion job queued." });
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to start conversion";
            setError(message);
            showToast({ kind: "error", title: "Conversion", message });
        } finally {
            setStarting(false);
        }
    };

    const remove = async () => {
        if (!conversionJobId) return;
        try {
            await apiAction(`/api/conversion/jobs/${conversionJobId}`, { method: "DELETE" });
            setConversionJobId(null);
            setProbe(null);
            setStatus(null);
            setSettings(DEFAULT_SETTINGS);
            setCommandPreview("");
            setPreviewSummary(null);
            setPreviewError(null);
            showToast({ kind: "success", title: "Conversion", message: "Conversion job removed." });
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to remove conversion job";
            setError(message);
            showToast({ kind: "error", title: "Conversion", message });
        }
    };

    const download = async () => {
        if (!conversionJobId) return;
        window.location.href = `/api/conversion/jobs/${conversionJobId}/download`;
    };

    const qualityKey = inferQualityKey(settings);
    const sourceSummary = useMemo(() => buildSourceSummary(probe, previewSummary), [probe, previewSummary]);
    const outputSummary = previewSummary?.planned_output ?? null;
    const estimate = previewSummary?.estimate ?? null;

    return (
        <div className="max-w-5xl space-y-8">
            <div className="flex flex-col gap-3 sm:flex-row sm:items-end sm:justify-between">
                <div>
                    <h1 className="text-xl font-semibold text-helios-ink">Convert</h1>
                    <p className="mt-1 text-sm text-helios-slate">
                        Convert one file outside the library.
                    </p>
                </div>
                {probe && (
                    <div className="flex flex-wrap gap-2">
                        <button
                            onClick={() => void download()}
                            disabled={!status?.download_ready}
                            className="inline-flex items-center gap-2 rounded-md border border-helios-line/30 px-3 py-2 text-sm text-helios-ink hover:bg-helios-surface-soft disabled:cursor-not-allowed disabled:opacity-50"
                        >
                            <Download size={16} />
                            Download
                        </button>
                        <button
                            onClick={() => void start()}
                            disabled={starting || previewing || !commandPreview || Boolean(previewError)}
                            className="inline-flex items-center gap-2 rounded-md bg-helios-solar px-4 py-2 text-sm font-medium text-helios-main hover:brightness-110 disabled:cursor-not-allowed disabled:opacity-50"
                        >
                            <Play size={16} />
                            {starting ? "Starting..." : "Start job"}
                        </button>
                    </div>
                )}
            </div>

            {error && (
                <div role="alert" className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                    {error}
                </div>
            )}

            {!probe && (
                <label className="flex min-h-[240px] cursor-pointer flex-col items-center justify-center gap-3 rounded-lg border border-dashed border-helios-line/40 px-6 py-12 text-center transition-colors hover:bg-helios-surface-soft/50">
                    <Upload size={24} aria-hidden className="text-helios-slate" />
                    <div>
                        <p className="text-sm font-medium text-helios-ink">Upload a source file</p>
                        <p className="mt-1 text-sm text-helios-slate">Any file FFmpeg can read, such as MKV, MP4, MOV or WebM.</p>
                    </div>
                    <input
                        type="file"
                        className="hidden"
                        onChange={(event) => {
                            const file = event.target.files?.[0];
                            if (file) {
                                void uploadFile(file);
                            }
                        }}
                        disabled={uploading}
                    />
                    <span className="mt-1 rounded-md bg-helios-solar px-4 py-2 text-sm font-medium text-helios-main">
                        {uploading ? `Uploading... ${uploadProgress}%` : "Choose file"}
                    </span>
                    {uploading && (
                        <div className="mt-1 h-1 w-full max-w-xs overflow-hidden rounded-full bg-helios-line/30">
                            <div
                                className="h-full rounded-full bg-helios-solar transition-[width] duration-200"
                                style={{ width: `${uploadProgress}%` }}
                            />
                        </div>
                    )}
                </label>
            )}

            {probe && sourceSummary && (
                <>
                    <section className="grid overflow-hidden rounded-lg border border-helios-line/30 md:grid-cols-2 md:divide-x md:divide-helios-line/30">
                        <SummaryPanel
                            label="Source"
                            title={sourceSummary.fileName}
                            rows={[
                                ["Container", sourceSummary.container],
                                ["Video", sourceSummary.videoCodec],
                                ["Resolution", sourceSummary.resolution],
                                ["Dynamic range", sourceSummary.dynamicRange],
                                ["Duration", formatDurationPrecise(sourceSummary.durationSecs)],
                                ["Size", formatBytes(sourceSummary.sizeBytes)],
                                ["Audio", sourceSummary.audio],
                                ["Subtitles", `${sourceSummary.subtitleCount}`],
                            ]}
                        />
                        <SummaryPanel
                            label={previewing ? "Planning..." : "Planned output"}
                            title={outputSummary ? `${outputSummary.container.toUpperCase()} ${formatCodec(outputSummary.video_codec)}` : "Waiting for preview"}
                            rows={[
                                ["Mode", outputSummary ? humanize(outputSummary.mode) : "Unknown"],
                                ["Container", outputSummary?.container.toUpperCase() ?? settings.output_container.toUpperCase()],
                                ["Video", outputSummary ? formatCodec(outputSummary.video_codec) : formatCodec(settings.video.codec)],
                                ["Resolution", outputSummary?.resolution ?? `${probe.metadata.width}x${probe.metadata.height}`],
                                ["HDR", outputSummary ? humanize(outputSummary.hdr_mode) : humanize(settings.video.hdr_mode)],
                                ["Audio", outputSummary ? humanize(outputSummary.audio) : humanize(settings.audio.codec)],
                                ["Subtitles", outputSummary ? humanize(outputSummary.subtitles) : humanize(settings.subtitles.mode)],
                                ["Estimated size", estimate ? formatBytes(estimate.estimated_output_bytes) : "Unknown"],
                            ]}
                            footer={
                                estimate
                                    ? `${formatBytes(estimate.estimated_savings_bytes)} saved (${estimate.estimated_savings_percent.toFixed(1)}%)`
                                    : previewError ?? "The estimate appears after the preview runs."
                            }
                            footerTone={previewError ? "error" : estimate ? "success" : "muted"}
                        />
                    </section>

                    <section className="space-y-5">
                        <h2 className="text-sm font-semibold text-helios-ink">Settings</h2>
                        <div className="grid gap-4 md:grid-cols-3">
                            <SelectField
                                label="Mode"
                                value={settings.remux_only ? "remux" : "compress"}
                                options={[
                                    { value: "compress", label: "Compress" },
                                    { value: "remux", label: "Remux only" },
                                ]}
                                onChange={(value) => setMode(value, setSettings)}
                            />
                            <SelectField
                                label="Quality"
                                value={qualityKey}
                                disabled={settings.remux_only}
                                options={[
                                    { value: "balanced", label: "Balanced" },
                                    { value: "high", label: "Higher quality" },
                                    { value: "small", label: "Smallest file" },
                                    { value: "custom", label: "Custom", disabled: true },
                                ]}
                                onChange={(value) => setQualityPreset(value as QualityKey, setSettings)}
                            />
                            <SelectField
                                label="Container"
                                value={settings.output_container}
                                options={["mkv", "mp4", "webm", "mov"].map((value) => ({
                                    value,
                                    label: value.toUpperCase(),
                                }))}
                                onChange={(value) => updateSettings(setSettings, { output_container: value })}
                            />
                        </div>

                        <div className="flex flex-wrap gap-x-8 gap-y-3">
                            <ToggleControl
                                label="Preserve HDR"
                                checked={settings.video.hdr_mode === "preserve"}
                                disabled={settings.remux_only}
                                onChange={(checked) =>
                                    setSettings((current) => ({
                                        ...current,
                                        video: { ...current.video, hdr_mode: checked ? "preserve" : "tonemap" },
                                    }))
                                }
                            />
                            <ToggleControl
                                label="Copy audio"
                                checked={settings.audio.codec === "copy"}
                                disabled={settings.remux_only}
                                onChange={(checked) =>
                                    setSettings((current) => ({
                                        ...current,
                                        audio: { ...current.audio, codec: checked ? "copy" : "aac" },
                                    }))
                                }
                            />
                            <ToggleControl
                                label="Keep subtitles"
                                checked={settings.subtitles.mode === "copy"}
                                disabled={settings.remux_only}
                                onChange={(checked) =>
                                    setSettings((current) => ({
                                        ...current,
                                        subtitles: { mode: checked ? "copy" : "remove" },
                                    }))
                                }
                            />
                        </div>

                        <div className="flex flex-wrap items-center gap-2">
                            <button
                                onClick={() => void runPreview(settings)}
                                disabled={previewing}
                                className="inline-flex items-center gap-2 rounded-md border border-helios-line/30 px-3 py-1.5 text-sm text-helios-ink hover:bg-helios-surface-soft disabled:opacity-50"
                            >
                                <RefreshCw size={14} className={previewing ? "animate-spin" : ""} />
                                {previewing ? "Updating..." : "Refresh preview"}
                            </button>
                            <button
                                onClick={() => setAdvancedOpen((open) => !open)}
                                className="inline-flex items-center gap-2 rounded-md border border-helios-line/30 px-3 py-1.5 text-sm text-helios-ink hover:bg-helios-surface-soft"
                                aria-expanded={advancedOpen}
                                aria-controls="conversion-advanced-panel"
                            >
                                Advanced
                                <ChevronDown size={14} className={advancedOpen ? "rotate-180 transition-transform" : "transition-transform"} />
                            </button>
                            <button
                                onClick={() => setConfirmRemoveOpen(true)}
                                className="ml-auto inline-flex items-center gap-2 rounded-md px-3 py-1.5 text-sm text-status-error hover:bg-status-error/10"
                            >
                                <Trash2 size={14} />
                                Remove
                            </button>
                            <ConfirmDialog
                                open={confirmRemoveOpen}
                                title="Remove conversion job"
                                description="Delete this conversion job and the uploaded file?"
                                confirmLabel="Remove"
                                tone="danger"
                                onClose={() => setConfirmRemoveOpen(false)}
                                onConfirm={async () => { await remove(); }}
                            />
                        </div>
                        {previewError && <p className="text-sm text-status-error">{previewError}</p>}
                    </section>

                    {advancedOpen && (
                        <div id="conversion-advanced-panel">
                            <AdvancedPanel
                                probe={probe}
                                settings={settings}
                                setSettings={setSettings}
                                commandPreview={commandPreview}
                                estimate={estimate}
                            />
                        </div>
                    )}

                    {pollingLost && (
                        <div role="alert" className="flex items-center justify-between gap-4 rounded-md border border-status-warning/30 bg-status-warning/10 px-4 py-3">
                            <span className="text-sm text-helios-ink">
                                Lost contact with this conversion. It may have expired, or the server restarted.
                            </span>
                            <button
                                type="button"
                                onClick={() => setPollingLost(false)}
                                className="inline-flex shrink-0 items-center gap-2 rounded-md border border-helios-line/30 px-3 py-1.5 text-sm text-helios-ink hover:bg-helios-surface-soft"
                            >
                                <RefreshCw size={14} />
                                Retry
                            </button>
                        </div>
                    )}

                    {status && (
                        <section className="space-y-3">
                            <h2 className="text-sm font-semibold text-helios-ink">Job</h2>
                            <Facts
                                rows={[
                                    ["State", humanize(status.status)],
                                    ["Progress", `${status.progress.toFixed(1)}%`],
                                    ["Linked job", status.linked_job_id ? `#${status.linked_job_id}` : "None"],
                                    ["Download", status.download_ready ? "Ready" : "Not ready yet"],
                                ]}
                            />
                        </section>
                    )}
                </>
            )}
        </div>
    );
}
function AdvancedPanel({
    probe,
    settings,
    setSettings,
    commandPreview,
    estimate,
}: {
    probe: MediaAnalysis;
    settings: ConversionSettings;
    setSettings: React.Dispatch<React.SetStateAction<ConversionSettings>>;
    commandPreview: string;
    estimate: PreviewEstimate | null;
}) {
    return (
        <section className="space-y-5 border-t border-helios-line/30 pt-6">
            <h2 className="text-sm font-semibold text-helios-ink">
                Advanced settings
            </h2>

            <div className="grid gap-8 xl:grid-cols-2">
                <div className="space-y-6">
                    <FieldGroup title="Video">
                        <SelectField
                            label="Video codec"
                            value={settings.video.codec}
                            disabled={settings.remux_only}
                            options={["copy", "h264", "hevc", "av1"].map((value) => ({ value, label: formatCodec(value) }))}
                            onChange={(value) =>
                                setSettings((current) => ({
                                    ...current,
                                    video: { ...current.video, codec: value },
                                }))
                            }
                        />
                        <SelectField
                            label="Mode"
                            value={settings.video.mode}
                            disabled={settings.remux_only || settings.video.codec === "copy"}
                            options={[
                                { value: "crf", label: "Quality" },
                                { value: "bitrate", label: "Bitrate" },
                            ]}
                            onChange={(value) =>
                                setSettings((current) => ({
                                    ...current,
                                    video: { ...current.video, mode: value },
                                }))
                            }
                        />
                        <NumberField
                            label={settings.video.mode === "bitrate" ? "Bitrate (kbps)" : "Quality value"}
                            value={settings.video.value ?? 0}
                            disabled={settings.remux_only || settings.video.codec === "copy"}
                            onChange={(value) =>
                                setSettings((current) => ({
                                    ...current,
                                    video: { ...current.video, value },
                                }))
                            }
                        />
                        <SelectField
                            label="Preset"
                            value={settings.video.preset ?? "medium"}
                            disabled={settings.remux_only || settings.video.codec === "copy"}
                            options={["ultrafast", "superfast", "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow"].map((value) => ({
                                value,
                                label: humanize(value),
                            }))}
                            onChange={(value) =>
                                setSettings((current) => ({
                                    ...current,
                                    video: { ...current.video, preset: value },
                                }))
                            }
                        />
                        <SelectField
                            label="Resolution"
                            value={settings.video.resolution.mode}
                            disabled={settings.remux_only || settings.video.codec === "copy"}
                            options={[
                                { value: "original", label: "Original" },
                                { value: "custom", label: "Custom" },
                                { value: "scale_factor", label: "Scale factor" },
                            ]}
                            onChange={(value) =>
                                setSettings((current) => ({
                                    ...current,
                                    video: {
                                        ...current.video,
                                        resolution: { ...current.video.resolution, mode: value },
                                    },
                                }))
                            }
                        />
                        <SelectField
                            label="HDR"
                            value={settings.video.hdr_mode}
                            disabled={settings.remux_only || settings.video.codec === "copy"}
                            options={[
                                { value: "preserve", label: "Preserve" },
                                { value: "tonemap", label: "Tonemap" },
                                { value: "strip_metadata", label: "Strip metadata" },
                            ]}
                            onChange={(value) =>
                                setSettings((current) => ({
                                    ...current,
                                    video: { ...current.video, hdr_mode: value },
                                }))
                            }
                        />
                        {settings.video.resolution.mode === "custom" && (
                            <>
                                <NumberField
                                    label="Width"
                                    value={settings.video.resolution.width ?? probe.metadata.width}
                                    disabled={settings.remux_only || settings.video.codec === "copy"}
                                    onChange={(value) =>
                                        setSettings((current) => ({
                                            ...current,
                                            video: {
                                                ...current.video,
                                                resolution: { ...current.video.resolution, width: value },
                                            },
                                        }))
                                    }
                                />
                                <NumberField
                                    label="Height"
                                    value={settings.video.resolution.height ?? probe.metadata.height}
                                    disabled={settings.remux_only || settings.video.codec === "copy"}
                                    onChange={(value) =>
                                        setSettings((current) => ({
                                            ...current,
                                            video: {
                                                ...current.video,
                                                resolution: { ...current.video.resolution, height: value },
                                            },
                                        }))
                                    }
                                />
                            </>
                        )}
                        {settings.video.resolution.mode === "scale_factor" && (
                            <NumberField
                                label="Scale factor"
                                value={settings.video.resolution.scale_factor ?? 1}
                                disabled={settings.remux_only || settings.video.codec === "copy"}
                                step="0.1"
                                onChange={(value) =>
                                    setSettings((current) => ({
                                        ...current,
                                        video: {
                                            ...current.video,
                                            resolution: { ...current.video.resolution, scale_factor: value },
                                        },
                                    }))
                                }
                            />
                        )}
                    </FieldGroup>

                    <FieldGroup title="Audio and subtitles">
                        <SelectField
                            label="Audio codec"
                            value={settings.audio.codec}
                            disabled={settings.remux_only}
                            options={["copy", "aac", "opus", "mp3", "remove"].map((value) => ({ value, label: humanize(value) }))}
                            onChange={(value) =>
                                setSettings((current) => ({
                                    ...current,
                                    audio: { ...current.audio, codec: value },
                                }))
                            }
                        />
                        <NumberField
                            label="Audio bitrate (kbps)"
                            value={settings.audio.bitrate_kbps ?? 160}
                            disabled={settings.remux_only || settings.audio.codec === "copy" || settings.audio.codec === "remove"}
                            onChange={(value) =>
                                setSettings((current) => ({
                                    ...current,
                                    audio: { ...current.audio, bitrate_kbps: value },
                                }))
                            }
                        />
                        <SelectField
                            label="Audio channels"
                            value={settings.audio.channels ?? "auto"}
                            disabled={settings.remux_only || settings.audio.codec === "copy" || settings.audio.codec === "remove"}
                            options={["auto", "stereo", "5.1"].map((value) => ({ value, label: humanize(value) }))}
                            onChange={(value) =>
                                setSettings((current) => ({
                                    ...current,
                                    audio: { ...current.audio, channels: value },
                                }))
                            }
                        />
                        <SelectField
                            label="Subtitles"
                            value={settings.subtitles.mode}
                            disabled={settings.remux_only}
                            options={[
                                { value: "copy", label: "Copy compatible" },
                                { value: "burn", label: "Burn in" },
                                { value: "remove", label: "Remove" },
                            ]}
                            onChange={(value) => setSettings((current) => ({ ...current, subtitles: { mode: value } }))}
                        />
                    </FieldGroup>
                </div>

                <div className="space-y-6">
                    <div>
                        <h3 className="text-sm font-semibold text-helios-ink">Estimate</h3>
                        <div className="mt-3">
                            <Facts
                                rows={[
                                    ["Output size", estimate ? formatBytes(estimate.estimated_output_bytes) : "Unknown"],
                                    ["Saved", estimate ? `${formatBytes(estimate.estimated_savings_bytes)} (${estimate.estimated_savings_percent.toFixed(1)}%)` : "Unknown"],
                                    ["Confidence", estimate ? humanize(estimate.confidence) : "Unknown"],
                                    ["Container", settings.output_container.toUpperCase()],
                                ]}
                            />
                        </div>
                        {estimate && <p className="mt-3 text-[13px] leading-relaxed text-helios-slate">{estimate.note}</p>}
                    </div>

                    <div>
                        <h3 className="text-sm font-semibold text-helios-ink">FFmpeg command</h3>
                        {commandPreview ? (
                            <pre className="mt-3 max-h-[360px] overflow-auto whitespace-pre-wrap rounded-md bg-helios-main p-4 font-mono text-xs leading-5 text-helios-ink">
                                {commandPreview}
                            </pre>
                        ) : (
                            <p className="mt-3 text-sm text-helios-slate">
                                No preview yet.
                            </p>
                        )}
                    </div>
                </div>
            </div>
        </section>
    );
}

function SummaryPanel({
    label,
    title,
    rows,
    footer,
    footerTone = "muted",
}: {
    label: string;
    title: string;
    rows: Array<[string, string]>;
    footer?: string;
    footerTone?: "success" | "error" | "muted";
}) {
    return (
        <div className="min-w-0 border-b border-helios-line/30 p-5 last:border-b-0 md:border-b-0">
            <p className="text-[13px] text-helios-slate">{label}</p>
            <h2 className="mt-0.5 truncate text-base font-semibold text-helios-ink" title={title}>
                {title}
            </h2>
            <div className="mt-4">
                <Facts rows={rows} />
            </div>
            {footer && (
                <p className={`mt-4 text-sm ${
                    footerTone === "error"
                        ? "text-status-error"
                        : footerTone === "success"
                            ? "font-medium text-status-success"
                            : "text-helios-slate"
                }`}>
                    {footer}
                </p>
            )}
        </div>
    );
}

function FieldGroup({ title, children }: { title: string; children: React.ReactNode }) {
    return (
        <div>
            <h3 className="text-sm font-semibold text-helios-ink">{title}</h3>
            <div className="mt-3 grid gap-4 md:grid-cols-2">{children}</div>
        </div>
    );
}

/** Label/value rows with no boxes around them. */
function Facts({ rows }: { rows: Array<[string, string]> }) {
    return (
        <dl className="grid grid-cols-[minmax(7rem,auto)_1fr] gap-x-6 gap-y-1.5 text-sm">
            {rows.map(([label, value]) => (
                <div key={label} className="contents">
                    <dt className="text-helios-slate">{label}</dt>
                    <dd className="min-w-0 truncate text-helios-ink" title={value}>{value}</dd>
                </div>
            ))}
        </dl>
    );
}

function ToggleControl({
    label,
    checked,
    onChange,
    disabled,
}: {
    label: string;
    checked: boolean;
    onChange: (checked: boolean) => void;
    disabled?: boolean;
}) {
    return (
        <label className={`inline-flex items-center gap-2 text-sm text-helios-ink ${disabled ? "opacity-50" : "cursor-pointer"}`}>
            <input
                type="checkbox"
                checked={checked}
                disabled={disabled}
                onChange={(event) => onChange(event.target.checked)}
                className="h-4 w-4 accent-helios-solar"
            />
            <span>{label}</span>
        </label>
    );
}

function SelectField({
    label,
    value,
    options,
    onChange,
    disabled,
}: {
    label: string;
    value: string;
    options: Array<{ value: string; label: string; disabled?: boolean }>;
    onChange: (value: string) => void;
    disabled?: boolean;
}) {
    return (
        <label className="block">
            <span className="mb-1.5 block text-sm text-helios-slate">{label}</span>
            <select
                value={value}
                onChange={(event) => onChange(event.target.value)}
                disabled={disabled}
                className="w-full rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 text-sm text-helios-ink outline-none focus:border-helios-solar disabled:opacity-50"
            >
                {options.map((option) => (
                    <option key={option.value} value={option.value} disabled={option.disabled}>
                        {option.label}
                    </option>
                ))}
            </select>
        </label>
    );
}

function NumberField({
    label,
    value,
    onChange,
    disabled,
    step = "1",
}: {
    label: string;
    value: number;
    onChange: (value: number) => void;
    disabled?: boolean;
    step?: string;
}) {
    return (
        <label className="block">
            <span className="mb-1.5 block text-sm text-helios-slate">{label}</span>
            <input
                type="number"
                value={value}
                step={step}
                disabled={disabled}
                onChange={(event) => onChange(Number(event.target.value))}
                className="w-full rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 text-sm text-helios-ink outline-none focus:border-helios-solar disabled:opacity-50"
            />
        </label>
    );
}

function updateSettings(
    setSettings: React.Dispatch<React.SetStateAction<ConversionSettings>>,
    patch: Partial<ConversionSettings>
) {
    setSettings((current) => ({ ...current, ...patch }));
}

function setMode(mode: string, setSettings: React.Dispatch<React.SetStateAction<ConversionSettings>>) {
    setSettings((current) => {
        if (mode === "remux") {
            return {
                ...current,
                remux_only: true,
                video: {
                    ...current.video,
                    codec: "copy",
                    mode: "crf",
                    value: null,
                    resolution: { mode: "original", width: null, height: null, scale_factor: null },
                    hdr_mode: "preserve",
                },
                audio: { ...current.audio, codec: "copy" },
                subtitles: { mode: "copy" },
            };
        }

        return {
            ...current,
            remux_only: false,
            video: {
                ...current.video,
                codec: current.video.codec === "copy" ? "hevc" : current.video.codec,
                mode: current.video.mode || "crf",
                value: current.video.value ?? QUALITY_VALUES.balanced,
                preset: current.video.preset ?? "medium",
            },
        };
    });
}

function setQualityPreset(
    quality: QualityKey,
    setSettings: React.Dispatch<React.SetStateAction<ConversionSettings>>
) {
    if (quality === "custom") return;
    setSettings((current) => ({
        ...current,
        remux_only: false,
        video: {
            ...current.video,
            codec: current.video.codec === "copy" ? "hevc" : current.video.codec,
            mode: "crf",
            value: QUALITY_VALUES[quality],
            preset: current.video.preset ?? "medium",
        },
    }));
}

function inferQualityKey(settings: ConversionSettings): QualityKey {
    if (settings.video.mode !== "crf") return "custom";
    const value = settings.video.value;
    if (value === QUALITY_VALUES.high) return "high";
    if (value === QUALITY_VALUES.balanced) return "balanced";
    if (value === QUALITY_VALUES.small) return "small";
    return "custom";
}

function buildSourceSummary(probe: MediaAnalysis | null, summary: PreviewSummary | null) {
    if (!probe) return null;
    const metadata = probe.metadata;
    const fileName = summary?.source.file_name ?? fileNameFromPath(metadata.path) ?? "Source file";
    return {
        fileName,
        container: summary?.source.container.toUpperCase() ?? metadata.container.toUpperCase(),
        videoCodec: summary ? formatCodec(summary.source.video_codec) : formatCodec(metadata.codec_name),
        resolution: summary?.source.resolution ?? `${metadata.width}x${metadata.height}`,
        dynamicRange: summary ? humanize(summary.source.dynamic_range) : humanize(metadata.dynamic_range),
        durationSecs: summary?.source.duration_secs ?? metadata.duration_secs,
        sizeBytes: summary?.source.size_bytes ?? metadata.size_bytes,
        audio: summary?.source.audio ? humanize(summary.source.audio) : sourceAudio(metadata),
        subtitleCount: summary?.source.subtitle_count ?? metadata.subtitle_streams.length,
    };
}

function fileNameFromPath(path?: string) {
    if (!path) return null;
    const normalized = path.replaceAll("\\", "/");
    const name = normalized.split("/").filter(Boolean).pop();
    return name ?? null;
}

function sourceAudio(metadata: MediaAnalysis["metadata"]) {
    if (metadata.audio_streams.length > 0) {
        const first = metadata.audio_streams[0];
        const channels = first.channels ? ` / ${first.channels}ch` : "";
        const suffix = metadata.audio_streams.length > 1 ? ` + ${metadata.audio_streams.length - 1} more` : "";
        return `${formatCodec(first.codec_name)}${channels}${suffix}`;
    }
    if (metadata.audio_codec) {
        const channels = metadata.audio_channels ? ` / ${metadata.audio_channels}ch` : "";
        return `${formatCodec(metadata.audio_codec)}${channels}`;
    }
    return "None";
}

function formatCodec(value: string) {
    const normalized = value.toLowerCase();
    if (normalized === "h264") return "H.264";
    if (normalized === "h265" || normalized === "hevc") return "HEVC";
    if (normalized === "av1") return "AV1";
    if (normalized === "aac") return "AAC";
    if (normalized === "opus") return "Opus";
    if (normalized === "mp3") return "MP3";
    if (normalized === "copy") return "Copy";
    return humanize(value);
}

function humanize(value: string) {
    return value
        .replaceAll("_", " ")
        .replaceAll("/", " / ")
        .split(" ")
        .filter(Boolean)
        .map((part) => {
            if (part.length <= 3 && part.toUpperCase() === part) return part;
            return part.charAt(0).toUpperCase() + part.slice(1);
        })
        .join(" ");
}
