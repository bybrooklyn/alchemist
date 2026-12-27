import { X, RefreshCw, Ban, Trash2, ExternalLink } from "lucide-react";
import { useEffect, useState, type ReactNode, type RefObject } from "react";
import type React from "react";
import { apiJson } from "../../lib/api";
import { cn } from "../../lib/cn";
import TimeDisplay from "../ui/TimeDisplay";
import Modal from "../ui/Modal";
import type { JobDetail, EncodeStats, ExplanationView, LogEntry, ConfirmConfig, Job, ProcessorStatus } from "./types";
import { formatBytes, formatDuration, logLevelClass, isJobActive } from "./types";
import { docsUrlForCode } from "./JobExplanations";

/** Renders a small "Error code · Learn more" docs link for an explanation. */
function DocsCodeLink({ explanation }: { explanation: ExplanationView }) {
    const url = explanation.docs_url ?? docsUrlForCode(explanation.code);
    return (
        <a
            href={url}
            target="_blank"
            rel="noreferrer noopener"
            className="inline-flex items-center gap-1 text-[13px] text-helios-solar hover:underline"
        >
            <span className="font-mono">{explanation.code}</span>
            <span aria-hidden>·</span>
            Learn more
            <ExternalLink size={12} />
        </a>
    );
}

function Section({ title, tone, children }: { title: string; tone?: "error"; children: ReactNode }) {
    return (
        <section className="space-y-2">
            <h3 className={cn("text-sm font-semibold", tone === "error" ? "text-status-error" : "text-helios-ink")}>
                {title}
            </h3>
            {children}
        </section>
    );
}

/** Label/value rows. Values are plain spans so tests and screen readers
 *  can address them individually. */
function Facts({ rows, mono = false }: { rows: Array<[string, ReactNode]>; mono?: boolean }) {
    return (
        <dl className="grid grid-cols-[minmax(8rem,auto)_1fr] gap-x-6 gap-y-1.5 text-sm">
            {rows.map(([label, value]) => (
                <div key={label} className="contents">
                    <dt className={cn("text-helios-slate", mono && "font-mono text-[13px]")}>{label}</dt>
                    <dd className={cn("min-w-0 break-words text-helios-ink", mono && "font-mono text-[13px]")}>{value}</dd>
                </div>
            ))}
        </dl>
    );
}

function Explanation({ explanation, summaryOverride }: { explanation: ExplanationView; summaryOverride?: string }) {
    const measured = Object.entries(explanation.measured);
    return (
        <div className="space-y-2">
            <p className="text-sm font-medium text-helios-ink">{summaryOverride ?? explanation.summary}</p>
            <p className="text-sm leading-relaxed text-helios-slate">{explanation.detail}</p>
            {measured.length > 0 && (
                <Facts mono rows={measured.map(([k, v]) => [k, <span key={k}>{String(v)}</span>])} />
            )}
            {explanation.operator_guidance && (
                <p className="text-sm leading-relaxed text-helios-ink">{explanation.operator_guidance}</p>
            )}
        </div>
    );
}

/** Warning for an encode whose output has fewer chapters than its source. */
function lostChaptersMessage(stats: EncodeStats): string | null {
    const source = stats.source_chapter_count;
    const output = stats.output_chapter_count;
    if (source == null || output == null || output >= source) return null;
    const total = `${source} ${source === 1 ? "chapter" : "chapters"}`;
    return output === 0
        ? `The source had ${total} and the output has none.`
        : `The source had ${total} and the output has only ${output}.`;
}

const secondaryButton =
    "inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-sm text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink";

interface JobDetailModalProps {
    focusedJob: JobDetail | null;
    detailDialogRef: RefObject<HTMLDivElement | null>;
    detailLoading: boolean;
    onClose: () => void;
    focusedDecision: ExplanationView | null;
    focusedFailure: ExplanationView | null;
    focusedJobLogs: LogEntry[];
    shouldShowFfmpegOutput: boolean;
    completedEncodeStats: EncodeStats | null;
    focusedEmptyState: { title: string; detail: string } | null;
    openConfirm: (config: ConfirmConfig) => void;
    handleAction: (id: number, action: "cancel" | "restart" | "delete") => Promise<void>;
    handlePriority: (job: Job, priority: number, label: string) => Promise<void>;
    getStatusBadge: (status: string) => React.ReactElement;
}

export function JobDetailModal({
    focusedJob, detailDialogRef, detailLoading, onClose,
    focusedDecision, focusedFailure, focusedJobLogs, shouldShowFfmpegOutput,
    completedEncodeStats, focusedEmptyState,
    openConfirm, handleAction, handlePriority, getStatusBadge,
}: JobDetailModalProps) {
    const [processorStatus, setProcessorStatus] = useState<ProcessorStatus | null>(null);

    useEffect(() => {
        if (!focusedJob || focusedJob.job.status !== "queued") {
            setProcessorStatus(null);
            return;
        }

        let cancelled = false;
        void apiJson<ProcessorStatus>("/api/processor/status")
            .then((status) => {
                if (!cancelled) {
                    setProcessorStatus(status);
                }
            })
            .catch(() => {
                if (!cancelled) {
                    setProcessorStatus(null);
                }
            });

        return () => {
            cancelled = true;
        };
    }, [focusedJob]);

    const job = focusedJob?.job;
    const metadata = focusedJob?.metadata ?? null;
    const status = job?.status ?? "";
    const running = ["encoding", "analyzing", "remuxing"].includes(status);
    const showStatusNote =
        focusedEmptyState !== null &&
        !metadata &&
        !completedEncodeStats &&
        !(status === "failed" || status === "skipped");
    const attempts = focusedJob?.encode_attempts ?? [];
    const lostChapters = completedEncodeStats ? lostChaptersMessage(completedEncodeStats) : null;
    const bitrate = metadata ? (metadata.video_bitrate_bps ?? metadata.container_bitrate_bps) : undefined;

    return (
        <Modal
            open={!!focusedJob}
            onClose={onClose}
            labelledBy="job-details-title"
            describedBy="job-details-path"
            maxWidth="max-w-2xl"
            panelRef={detailDialogRef}
            zIndexBase={100}
        >
            {focusedJob && job && (
                <div className="flex max-h-[85vh] flex-col">
                    <div className="flex items-start justify-between gap-4 border-b border-helios-line/80 px-6 py-5">
                        <div className="min-w-0 flex-1 space-y-1.5">
                            <h2 id="job-details-title" className="truncate text-lg font-semibold text-helios-ink" title={job.input_path}>
                                {job.input_path.split(/[/\\]/).pop()}
                            </h2>
                            <p id="job-details-path" className="break-all text-[13px] text-helios-slate">{job.input_path}</p>
                            <div className="flex flex-wrap items-center gap-x-4 gap-y-1 pt-1 text-[13px] text-helios-slate">
                                {getStatusBadge(job.status)}
                                {running && <span className="font-mono">{job.progress.toFixed(1)}%</span>}
                                <span>Job {job.id}</span>
                                {job.priority !== 0 && <span>Priority {job.priority > 0 ? `+${job.priority}` : job.priority}</span>}
                            </div>
                        </div>
                        <button
                            type="button"
                            onClick={onClose}
                            aria-label="Close job details"
                            className="rounded-md p-2 text-helios-slate transition-colors hover:bg-helios-surface-soft hover:text-helios-ink"
                        >
                            <X size={18} />
                        </button>
                    </div>

                    <div className="flex-1 space-y-7 overflow-y-auto px-6 py-6 custom-scrollbar">
                        {detailLoading && (
                            <p className="text-sm text-helios-slate" aria-live="polite">Loading job details...</p>
                        )}

                        {running && focusedEmptyState && metadata && (
                            <p className="text-sm text-helios-ink">{focusedEmptyState.title}</p>
                        )}

                        {showStatusNote && focusedEmptyState && (
                            <div className="space-y-1">
                                <p className="text-sm font-medium text-helios-ink">{focusedEmptyState.title}</p>
                                <p className="text-sm text-helios-slate">{focusedEmptyState.detail}</p>
                                {status === "queued" && focusedJob.queue_position != null && (
                                    <p className="text-sm text-helios-slate">
                                        Queue position: <span className="font-medium text-helios-ink">{focusedJob.queue_position}</span>
                                    </p>
                                )}
                                {status === "queued" && processorStatus?.blocked_reason && (
                                    <p className="text-sm text-helios-slate">
                                        Blocked: <span className="font-medium text-helios-ink">{processorStatus.message}</span>
                                    </p>
                                )}
                            </div>
                        )}

                        {status === "failed" && (
                            <Section title="Failure reason" tone="error">
                                {focusedFailure ? (
                                    <div className="space-y-2">
                                        <p className="text-sm font-medium text-helios-ink">{focusedFailure.summary}</p>
                                        <p className="text-sm leading-relaxed text-helios-slate">{focusedFailure.detail}</p>
                                        {focusedFailure.operator_guidance && (
                                            <p className="text-sm leading-relaxed text-helios-ink">{focusedFailure.operator_guidance}</p>
                                        )}
                                        {focusedFailure.legacy_reason !== focusedFailure.detail && (
                                            <p className="break-all font-mono text-[13px] leading-relaxed text-helios-slate">
                                                {focusedFailure.legacy_reason}
                                            </p>
                                        )}
                                        <DocsCodeLink explanation={focusedFailure} />
                                    </div>
                                ) : (
                                    <p className="text-sm text-helios-slate">
                                        No error details captured. Check the logs below.
                                    </p>
                                )}
                            </Section>
                        )}

                        {status === "skipped" && focusedDecision && (
                            <Section title="Why it was skipped">
                                <Explanation explanation={focusedDecision} />
                            </Section>
                        )}

                        {focusedDecision && status !== "failed" && status !== "skipped" && (
                            <Section title="Decision">
                                <Explanation
                                    explanation={focusedDecision}
                                    summaryOverride={status === "completed" ? "Transcoded" : undefined}
                                />
                            </Section>
                        )}

                        {completedEncodeStats && (
                            <Section title="Encode results">
                                {lostChapters && (
                                    <p
                                        role="status"
                                        className="rounded-md border border-status-warning/20 bg-status-warning/10 px-3 py-2 text-sm text-helios-ink"
                                    >
                                        {lostChapters}
                                    </p>
                                )}
                                <Facts
                                    rows={[
                                        ["Input size", formatBytes(completedEncodeStats.input_size_bytes)],
                                        ["Output size", formatBytes(completedEncodeStats.output_size_bytes)],
                                        [
                                            "Saved",
                                            <span key="saved" className="text-status-success">
                                                {completedEncodeStats.input_size_bytes > 0
                                                    ? `${((1 - completedEncodeStats.output_size_bytes / completedEncodeStats.input_size_bytes) * 100).toFixed(1)}% saved`
                                                    : "Unknown"}
                                            </span>,
                                        ],
                                        ["Encode time", formatDuration(completedEncodeStats.encode_time_seconds)],
                                        ["Speed", `${completedEncodeStats.encode_speed.toFixed(2)}× realtime`],
                                        ["Average bitrate", `${Math.round(completedEncodeStats.avg_bitrate_kbps)} kbps`],
                                        ["VMAF", completedEncodeStats.vmaf_score?.toFixed(1) ?? "Not measured"],
                                    ]}
                                />
                            </Section>
                        )}

                        {metadata && (
                            <Section title="Source file">
                                <Facts
                                    rows={[
                                        ["Video codec", <span key="codec">{metadata.codec_name || "Unknown"}</span>],
                                        [
                                            "Format",
                                            `${metadata.bit_depth ? `${metadata.bit_depth}-bit` : "Unknown bit depth"}, ${metadata.container.toUpperCase()}`,
                                        ],
                                        ["Resolution", <span key="res">{`${metadata.width}x${metadata.height}`}</span>],
                                        ["Frame rate", `${metadata.fps.toFixed(2)} fps`],
                                        ["Duration", formatDuration(metadata.duration_secs)],
                                        ["File size", formatBytes(metadata.size_bytes)],
                                        ["Video bitrate", bitrate ? `${(bitrate / 1000).toFixed(0)} kbps` : "Unknown"],
                                        [
                                            "Audio",
                                            metadata.audio_codec
                                                ? `${metadata.audio_codec}, ${metadata.audio_channels || 0} channels`
                                                : "None",
                                        ],
                                    ]}
                                />
                            </Section>
                        )}

                        {attempts.length > 0 && (
                            <details className="group">
                                <summary className="cursor-pointer text-sm font-semibold text-helios-ink">
                                    Attempt history ({attempts.length})
                                </summary>
                                <ol className="mt-3 divide-y divide-helios-line/80 border-y border-helios-line/80">
                                    {attempts.map((attempt) => (
                                        <li key={attempt.id} className="flex items-start gap-3 py-2.5 text-sm">
                                            <span className="w-8 shrink-0 font-mono text-[13px] text-helios-slate">#{attempt.attempt_number}</span>
                                            <div className="min-w-0 flex-1">
                                                <div className="flex flex-wrap items-center gap-x-3">
                                                    <span className={cn(
                                                        "font-medium capitalize",
                                                        attempt.outcome === "completed" && "text-status-success",
                                                        attempt.outcome === "failed" && "text-status-error",
                                                        attempt.outcome === "cancelled" && "text-helios-slate",
                                                    )}>{attempt.outcome}</span>
                                                    {attempt.encode_time_seconds != null && (
                                                        <span className="text-helios-slate">{attempt.encode_time_seconds < 60
                                                            ? `${attempt.encode_time_seconds.toFixed(1)}s`
                                                            : `${(attempt.encode_time_seconds / 60).toFixed(1)}m`}</span>
                                                    )}
                                                    {attempt.input_size_bytes != null && attempt.output_size_bytes != null && (
                                                        <span className="text-helios-slate">
                                                            {formatBytes(attempt.input_size_bytes)} → {formatBytes(attempt.output_size_bytes)}
                                                        </span>
                                                    )}
                                                    <TimeDisplay value={attempt.finished_at} className="text-[13px] text-helios-slate" />
                                                </div>
                                                {attempt.failure_summary && (
                                                    <p className="mt-0.5 truncate text-[13px] text-helios-slate">{attempt.failure_summary}</p>
                                                )}
                                            </div>
                                        </li>
                                    ))}
                                </ol>
                            </details>
                        )}

                        {shouldShowFfmpegOutput && (
                            <details>
                                <summary className="cursor-pointer text-sm font-semibold text-helios-ink">
                                    Show FFmpeg output ({focusedJobLogs.length} lines)
                                </summary>
                                <div className="mt-3 max-h-56 overflow-y-auto rounded-md bg-helios-main p-3">
                                    {focusedJobLogs.map((entry) => (
                                        <div
                                            key={entry.id}
                                            className={cn(
                                                "whitespace-pre-wrap break-words font-mono text-xs leading-relaxed",
                                                logLevelClass(entry.level)
                                            )}
                                        >
                                            {entry.message}
                                        </div>
                                    ))}
                                </div>
                            </details>
                        )}
                    </div>

                    <div className="flex flex-wrap items-center justify-between gap-2 border-t border-helios-line/80 px-6 py-3">
                        <div className="flex flex-wrap items-center gap-1">
                            {(status === "failed" || status === "cancelled") && (
                                <button
                                    type="button"
                                    onClick={() =>
                                        openConfirm({
                                            title: "Retry job",
                                            body: "Retry this job now?",
                                            confirmLabel: "Retry",
                                            onConfirm: () => handleAction(job.id, "restart"),
                                        })
                                    }
                                    className="mr-2 inline-flex items-center gap-1.5 rounded-md bg-helios-solar px-3 py-1.5 text-sm font-medium text-helios-main hover:brightness-110"
                                >
                                    <RefreshCw size={14} /> Retry job
                                </button>
                            )}
                            {running && (
                                <button
                                    type="button"
                                    onClick={() =>
                                        openConfirm({
                                            title: "Cancel job",
                                            body: "Stop this job now?",
                                            confirmLabel: "Cancel job",
                                            cancelLabel: "Keep running",
                                            confirmTone: "danger",
                                            onConfirm: () => handleAction(job.id, "cancel"),
                                        })
                                    }
                                    className="inline-flex items-center gap-1.5 rounded-md border border-helios-line px-3 py-1.5 text-sm text-helios-ink hover:bg-helios-surface-soft"
                                >
                                    <Ban size={14} /> Cancel job
                                </button>
                            )}
                            {!isJobActive(job) && (
                                <>
                                    <button type="button" onClick={() => void handlePriority(job, job.priority + 10, "Priority raised")} className={secondaryButton}>
                                        Raise priority
                                    </button>
                                    <button type="button" onClick={() => void handlePriority(job, job.priority - 10, "Priority lowered")} className={secondaryButton}>
                                        Lower priority
                                    </button>
                                    {job.priority !== 0 && (
                                        <button type="button" onClick={() => void handlePriority(job, 0, "Priority reset")} className={secondaryButton}>
                                            Reset priority
                                        </button>
                                    )}
                                </>
                            )}
                        </div>
                        {!isJobActive(job) && (
                            <button
                                type="button"
                                onClick={() =>
                                    openConfirm({
                                        title: "Delete job",
                                        body: "Remove this job from history? The file is not touched.",
                                        confirmLabel: "Delete",
                                        confirmTone: "danger",
                                        onConfirm: () => handleAction(job.id, "delete"),
                                    })
                                }
                                className="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-sm text-status-error hover:bg-status-error/10"
                            >
                                <Trash2 size={14} /> Delete
                            </button>
                        )}
                    </div>
                </div>
            )}
        </Modal>
    );
}
