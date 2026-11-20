import { useEffect, useState, useRef } from "react";
import { RefreshCw } from "lucide-react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { formatRelativeTime } from "../lib/format";
import { showToast } from "../lib/toast";

interface HealthSummary {
    total_checked: number;
    issues_found: number;
    last_run: string | null;
}

interface HealthIssueReport {
    category:
        | "corrupt_file"
        | "truncated_file"
        | "missing_keyframe"
        | "corrupt_audio"
        | "corrupt_video"
        | "permission_error"
        | "unknown";
    summary: string;
    raw_output: string;
}

interface LibraryHealthIssue {
    job: {
        id: number;
        input_path: string;
        output_path: string;
        status: string;
    };
    report: HealthIssueReport;
}

function formatLastScanTime(value: string | null): string {
    if (!value || Number.isNaN(new Date(value).getTime())) {
        return "Never scanned";
    }
    return formatRelativeTime(value);
}

export default function LibraryDoctor() {
    const [summary, setSummary] = useState<HealthSummary | null>(null);
    const [issues, setIssues] = useState<LibraryHealthIssue[]>([]);
    const [loading, setLoading] = useState(true);
    const [error, setError] = useState<string | null>(null);
    const [scanning, setScanning] = useState(false);
    const [rescanningJobId, setRescanningJobId] = useState<number | null>(null);

    const fetchSummary = async (silent = false) => {
        try {
            const data = await apiJson<HealthSummary>("/api/library/health");
            setSummary(data);
            setError(null);
            return data;
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to load library health summary.";
            setError(message);
            if (!silent) {
                showToast({ kind: "error", title: "Library doctor", message });
            }
            return null;
        } finally {
            setLoading(false);
        }
    };

    const fetchIssues = async (silent = false) => {
        try {
            const data = await apiJson<LibraryHealthIssue[]>("/api/library/health/issues");
            setIssues(data);
            return data;
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to load health issues.";
            if (!silent) {
                setError(message);
                showToast({ kind: "error", title: "Library doctor", message });
            }
            return [];
        }
    };

    const isMounted = useRef(true);

    useEffect(() => {
        void Promise.all([fetchSummary(), fetchIssues()]);
        return () => {
            isMounted.current = false;
        };
    }, []);

    const startScan = async () => {
        if (scanning) {
            return;
        }

        setScanning(true);
        const baseline = summary;

        try {
            await apiAction("/api/library/health/scan", { method: "POST" });
            showToast({
                kind: "success",
                title: "Library doctor",
                message:
                    "Library scan started. Large libraries take a while.",
            });

            const deadline = Date.now() + 10 * 60 * 1000;
            let lastIssues = baseline?.issues_found ?? -1;
            let stableReads = 0;
            let observedNewRun = false;

            while (Date.now() < deadline && isMounted.current) {
                await new Promise((resolve) => window.setTimeout(resolve, 5000));
                if (!isMounted.current) break;
                
                const next = await fetchSummary(true);
                if (!next) {
                    continue;
                }

                if (next.last_run && next.last_run !== baseline?.last_run) {
                    observedNewRun = true;
                }

                if (!observedNewRun) {
                    continue;
                }

                if (next.issues_found === lastIssues) {
                    stableReads += 1;
                } else {
                    stableReads = 0;
                    lastIssues = next.issues_found;
                }

                if (stableReads >= 1) {
                    break;
                }
            }
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to start library scan.";
            setError(message);
            showToast({ kind: "error", title: "Library doctor", message });
        } finally {
            await Promise.all([fetchSummary(true), fetchIssues(true)]);
            setScanning(false);
        }
    };

    const rescanIssue = async (jobId: number) => {
        setRescanningJobId(jobId);
        try {
            await apiAction(`/api/library/health/scan/${jobId}`, { method: "POST" });
            await Promise.all([fetchSummary(true), fetchIssues(true)]);
            showToast({
                kind: "success",
                title: "Library doctor",
                message: "Health check completed for this file.",
            });
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to re-scan file.";
            setError(message);
            showToast({ kind: "error", title: "Library doctor", message });
        } finally {
            setRescanningJobId(null);
        }
    };

    const filenameForPath = (path: string) => path.split(/[/\\]/).pop() || path;

    if (loading) {
        return (
            <section className="space-y-3">
                <div className="h-4 w-32 animate-pulse rounded bg-helios-surface-soft/60" />
                <div className="h-4 w-56 animate-pulse rounded bg-helios-surface-soft/60" />
                <div className="h-9 w-32 animate-pulse rounded bg-helios-surface-soft/60" />
            </section>
        );
    }

    return (
        <section className="space-y-4">
            <div className="flex flex-wrap items-start justify-between gap-4">
                <div className="space-y-1">
                    <h3 className="text-sm font-semibold text-helios-ink">Library doctor</h3>
                    <p className="text-[13px] text-helios-slate">
                        {summary
                            ? `${summary.total_checked} files checked, ${summary.issues_found} issues found. `
                            : "No scan data yet. "}
                        {summary?.last_run
                            ? `Last scan ${formatLastScanTime(summary.last_run)}.`
                            : "Never scanned."}
                    </p>
                </div>
                <button
                    type="button"
                    onClick={() => void startScan()}
                    disabled={scanning}
                    className="rounded-md border border-helios-line/30 px-3 py-1.5 text-sm text-helios-ink hover:bg-helios-surface-soft disabled:opacity-60"
                >
                    {scanning ? "Scanning..." : "Scan library"}
                </button>
            </div>

            {error ? (
                <div className="rounded-md border border-status-error/30 bg-status-error/10 px-3 py-2 text-sm text-status-error">
                    {error}
                </div>
            ) : null}

            {summary && summary.issues_found === 0 && summary.last_run ? (
                <p className="text-sm text-status-success">No issues found in the last scan.</p>
            ) : null}

            {issues.length > 0 ? (
                <ul className="divide-y divide-helios-line/20 rounded-md border border-helios-line/30">
                    {issues.map((issue) => (
                        <li key={issue.job.id} className="space-y-2 px-4 py-3">
                            <div className="flex flex-col gap-2 sm:flex-row sm:items-start sm:justify-between">
                                <div className="min-w-0">
                                    <p className="truncate text-sm font-medium text-helios-ink" title={issue.job.input_path}>
                                        {filenameForPath(issue.job.input_path)}
                                    </p>
                                    <p className="mt-0.5 text-[13px] leading-relaxed text-helios-slate">
                                        {issue.report.summary}
                                    </p>
                                </div>
                                <button
                                    type="button"
                                    onClick={() => void rescanIssue(issue.job.id)}
                                    disabled={rescanningJobId === issue.job.id}
                                    className="inline-flex shrink-0 items-center gap-1.5 rounded-md px-2.5 py-1.5 text-sm text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink disabled:opacity-60"
                                >
                                    <RefreshCw size={14} className={rescanningJobId === issue.job.id ? "animate-spin" : ""} />
                                    {rescanningJobId === issue.job.id ? "Checking..." : "Check again"}
                                </button>
                            </div>
                            <details>
                                <summary className="cursor-pointer text-[13px] text-helios-slate hover:text-helios-ink">
                                    Technical details
                                </summary>
                                <pre className="mt-2 overflow-x-auto whitespace-pre-wrap break-words rounded-md bg-helios-main p-3 font-mono text-xs text-helios-slate">
                                    {issue.report.raw_output}
                                </pre>
                            </details>
                        </li>
                    ))}
                </ul>
            ) : null}
        </section>
    );
}
