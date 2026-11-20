import { useCallback, useEffect, useMemo, useState } from "react";
import { withErrorBoundary } from "./ErrorBoundary";
import { apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import ConfirmDialog from "./ui/ConfirmDialog";
import { JobDetailModal } from "./jobs/JobDetailModal";
import { getStatusBadge } from "./jobs/jobStatusBadge";
import { useJobDetailController } from "./jobs/useJobDetailController";

interface DuplicatePath {
    id: number;
    path: string;
    status: string;
}

interface DuplicateGroup {
    stem: string;
    count: number;
    paths: DuplicatePath[];
}

interface RecommendationCounts {
    duplicates: number;
    remux_only_candidate: number;
    wasteful_audio_layout: number;
    commentary_cleanup_candidate: number;
}

interface IntelligenceRecommendation {
    type: string;
    title: string;
    summary: string;
    path: string;
    suggested_action: string;
}

interface IntelligenceResponse {
    duplicate_groups: DuplicateGroup[];
    total_duplicates: number;
    recommendation_counts: RecommendationCounts;
    recommendations: IntelligenceRecommendation[];
}

const TYPE_LABELS: Record<string, string> = {
    remux_only_candidate: "Remux opportunities",
    wasteful_audio_layout: "Wasteful audio layouts",
    commentary_cleanup_candidate: "Commentary cleanup",
};

export const LibraryIntelligenceSafe = withErrorBoundary(LibraryIntelligence, "Intelligence");

export default function LibraryIntelligence() {
    const [data, setData] = useState<IntelligenceResponse | null>(null);
    const [loading, setLoading] = useState(true);
    const [error, setError] = useState<string | null>(null);
    const [queueingRemux, setQueueingRemux] = useState(false);

    const fetchIntelligence = useCallback(async () => {
        try {
            const result = await apiJson<IntelligenceResponse>("/api/library/intelligence");
            setData(result);
            setError(null);
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to load intelligence data.";
            setError(message);
            showToast({
                kind: "error",
                title: "Intelligence",
                message,
            });
        } finally {
            setLoading(false);
        }
    }, []);

    const {
        focusedJob,
        detailLoading,
        confirmState,
        detailDialogRef,
        openJobDetails,
        handleAction,
        handlePriority,
        openConfirm,
        setConfirmState,
        closeJobDetails,
        focusedDecision,
        focusedFailure,
        focusedJobLogs,
        shouldShowFfmpegOutput,
        completedEncodeStats,
        focusedEmptyState,
    } = useJobDetailController({
        onRefresh: fetchIntelligence,
    });

    useEffect(() => {
        void fetchIntelligence();
    }, [fetchIntelligence]);

    const groupedRecommendations = useMemo(
        () => data?.recommendations.reduce<Record<string, IntelligenceRecommendation[]>>(
            (groups, recommendation) => {
                groups[recommendation.type] ??= [];
                groups[recommendation.type].push(recommendation);
                return groups;
            },
            {},
        ) ?? {},
        [data],
    );

    const handleQueueAllRemux = async () => {
        const remuxPaths = groupedRecommendations.remux_only_candidate ?? [];
        if (remuxPaths.length === 0) {
            return;
        }

        setQueueingRemux(true);
        let enqueued = 0;
        let skipped = 0;
        let failed = 0;

        for (const recommendation of remuxPaths) {
            try {
                const result = await apiJson<{ enqueued: boolean; message: string }>("/api/jobs/enqueue", {
                    method: "POST",
                    body: JSON.stringify({ path: recommendation.path }),
                });
                if (result.enqueued) {
                    enqueued += 1;
                } else {
                    skipped += 1;
                }
            } catch {
                failed += 1;
            }
        }

        setQueueingRemux(false);
        await fetchIntelligence();
        showToast({
            kind: failed > 0 ? "error" : "success",
            title: "Intelligence",
            message: `Queue all finished: ${enqueued} enqueued, ${skipped} skipped, ${failed} failed.`,
        });
    };

    const enqueueOne = (path: string) =>
        void apiJson<{ enqueued: boolean; message: string }>("/api/jobs/enqueue", {
            method: "POST",
            body: JSON.stringify({ path }),
        }).then((result) => {
            showToast({
                kind: result.enqueued ? "success" : "info",
                title: "Intelligence",
                message: result.message,
            });
            return fetchIntelligence();
        }).catch((err) => {
            const message = isApiError(err) ? err.message : "Failed to enqueue remux opportunity.";
            showToast({ kind: "error", title: "Intelligence", message });
        });

    const smallButton =
        "inline-flex shrink-0 items-center gap-1.5 rounded-md border border-helios-line/30 px-2.5 py-1 text-[13px] text-helios-ink transition-colors hover:bg-helios-surface-soft disabled:opacity-60";

    return (
        <div className="flex flex-col gap-8">
            <div>
                <h1 className="text-xl font-semibold text-helios-ink">Library intelligence</h1>
                <p className="mt-1 text-sm text-helios-slate">
                    Duplicates and files that could be smaller, found from what Alchemist already knows about your library.
                </p>
            </div>

            {loading && (
                <p className="text-sm text-helios-slate" aria-live="polite">Scanning library...</p>
            )}

            {error && (
                <p role="alert" className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                    {error}
                </p>
            )}

            {data && (
                <>
                    <dl className="flex flex-wrap gap-x-12 gap-y-4">
                        {([
                            ["Duplicate groups", data.duplicate_groups.length],
                            ["Extra copies", data.total_duplicates],
                            ["Remux opportunities", data.recommendation_counts.remux_only_candidate],
                            ["Audio and commentary", data.recommendation_counts.wasteful_audio_layout + data.recommendation_counts.commentary_cleanup_candidate],
                        ] as Array<[string, number]>).map(([label, value]) => (
                            <div key={label}>
                                <dt className="text-[13px] text-helios-slate">{label}</dt>
                                <dd className="mt-0.5 font-mono text-lg font-medium text-helios-ink">{value}</dd>
                            </div>
                        ))}
                    </dl>

                    {Object.entries(groupedRecommendations).map(([type, recommendations]) => (
                        <section key={type} className="space-y-3">
                            <div className="flex items-center justify-between gap-4">
                                <h2 className="text-sm font-semibold text-helios-ink">
                                    {TYPE_LABELS[type] ?? type}
                                    <span className="ml-2 font-mono text-[13px] font-normal text-helios-slate">{recommendations.length}</span>
                                </h2>
                                {type === "remux_only_candidate" && recommendations.length > 0 && (
                                    <button
                                        onClick={() => void handleQueueAllRemux()}
                                        disabled={queueingRemux}
                                        className={smallButton}
                                    >
                                        {queueingRemux ? "Queueing..." : "Queue all"}
                                    </button>
                                )}
                            </div>
                            <ul className="divide-y divide-helios-line/20 rounded-md border border-helios-line/30">
                                {recommendations.map((recommendation, index) => (
                                    <li key={`${recommendation.path}-${index}`} className="px-4 py-3">
                                        <div className="flex items-start justify-between gap-4">
                                            <div className="min-w-0">
                                                <h3 className="text-sm font-medium text-helios-ink">{recommendation.title}</h3>
                                                <p className="mt-0.5 text-sm text-helios-slate">{recommendation.summary}</p>
                                            </div>
                                            {type === "remux_only_candidate" && (
                                                <button onClick={() => enqueueOne(recommendation.path)} className={smallButton}>
                                                    Queue
                                                </button>
                                            )}
                                        </div>
                                        <p className="mt-2 break-all font-mono text-[13px] text-helios-slate">{recommendation.path}</p>
                                        <p className="mt-1 text-[13px] text-helios-ink">
                                            <span className="text-helios-slate">Suggested:</span> {recommendation.suggested_action}
                                        </p>
                                    </li>
                                ))}
                            </ul>
                        </section>
                    ))}

                    <section className="space-y-3">
                        <h2 className="text-sm font-semibold text-helios-ink">Duplicates</h2>
                        {data.duplicate_groups.length === 0 ? (
                            <p className="text-sm text-helios-slate">No duplicates found. Every file name in the library is unique.</p>
                        ) : (
                            <div className="divide-y divide-helios-line/30 rounded-md border border-helios-line/30">
                                {data.duplicate_groups.map((group) => (
                                    <div key={group.stem} className="px-4 py-3">
                                        <div className="flex items-baseline justify-between gap-4">
                                            <h3 className="truncate text-sm font-medium text-helios-ink" title={group.stem}>
                                                {group.stem}
                                            </h3>
                                            <span className="shrink-0 text-[13px] text-helios-slate">{group.count} copies</span>
                                        </div>
                                        <ul className="mt-2 space-y-1.5">
                                            {group.paths.map((path) => (
                                                <li key={path.id} className="flex items-center gap-3">
                                                    <span className="min-w-0 flex-1 break-all font-mono text-[13px] text-helios-slate">
                                                        {path.path}
                                                    </span>
                                                    <span className="shrink-0">{getStatusBadge(path.status)}</span>
                                                    <button
                                                        onClick={() => void openJobDetails(path.id)}
                                                        className={smallButton}
                                                    >
                                                        Review
                                                    </button>
                                                </li>
                                            ))}
                                        </ul>
                                    </div>
                                ))}
                            </div>
                        )}
                    </section>
                </>
            )}

            <JobDetailModal
                focusedJob={focusedJob}
                detailDialogRef={detailDialogRef}
                detailLoading={detailLoading}
                onClose={closeJobDetails}
                focusedDecision={focusedDecision}
                focusedFailure={focusedFailure}
                focusedJobLogs={focusedJobLogs}
                shouldShowFfmpegOutput={shouldShowFfmpegOutput}
                completedEncodeStats={completedEncodeStats}
                focusedEmptyState={focusedEmptyState}
                openConfirm={openConfirm}
                handleAction={handleAction}
                handlePriority={handlePriority}
                getStatusBadge={getStatusBadge}
            />

            <ConfirmDialog
                open={confirmState !== null}
                title={confirmState?.title ?? ""}
                description={confirmState?.body ?? ""}
                confirmLabel={confirmState?.confirmLabel ?? "Confirm"}
                tone={confirmState?.confirmTone ?? "primary"}
                onClose={() => setConfirmState(null)}
                onConfirm={async () => {
                    if (!confirmState) {
                        return;
                    }
                    await confirmState.onConfirm();
                }}
            />
        </div>
    );
}
