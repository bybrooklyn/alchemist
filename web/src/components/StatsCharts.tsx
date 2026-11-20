import { useEffect, useState } from "react";
import { withErrorBoundary } from "./ErrorBoundary";
import { BarChart, Bar, CartesianGrid, XAxis, YAxis, Tooltip, ResponsiveContainer } from "recharts";
import { apiJson, isApiError } from "../lib/api";
import { formatBytes } from "../lib/format";
import { Skeleton } from "./ui/Skeleton";

interface AggregatedStats {
    total_input_bytes: number;
    total_output_bytes: number;
    total_savings_bytes: number;
    total_time_seconds: number;
    total_jobs: number;
    avg_vmaf: number;
}

interface DailyStats {
    date: string;
    jobs_completed: number;
    bytes_saved: number;
    total_input_bytes: number;
    total_output_bytes: number;
}

interface DetailedStats {
    job_id: number;
    input_path: string;
    input_size_bytes: number;
    output_size_bytes: number;
    compression_ratio: number;
    encode_time_seconds: number;
    encode_speed: number;
    avg_bitrate_kbps: number;
    vmaf_score: number | null;
    created_at: string;
}

interface ReasonCodeCount {
    code: string;
    count: number;
    last_seen: string | null;
    trend?: number[];
}

interface TopReasonCodesResponse {
    window_days: number;
    num_buckets?: number;
    skip: ReasonCodeCount[];
    failure: ReasonCodeCount[];
}

type ReasonWindow = "24h" | "7d" | "30d";
const MOVIE_EQUIVALENT_BYTES = 4 * 1024 * 1024 * 1024;

export const StatsChartsSafe = withErrorBoundary(StatsCharts, "Statistics Charts");

export default function StatsCharts() {
    const [stats, setStats] = useState<AggregatedStats | null>(null);
    const [dailyStats, setDailyStats] = useState<DailyStats[]>([]);
    const [detailedStats, setDetailedStats] = useState<DetailedStats[]>([]);
    const [loading, setLoading] = useState(true);
    const [error, setError] = useState<string | null>(null);
    const [reasonWindow, setReasonWindow] = useState<ReasonWindow>("7d");
    const [topReasons, setTopReasons] = useState<TopReasonCodesResponse | null>(null);

    useEffect(() => {
        void fetchAllStats();
    }, []);

    useEffect(() => {
        let cancelled = false;
        const fetchReasons = async () => {
            try {
                const data = await apiJson<TopReasonCodesResponse>(
                    `/api/stats/top-reason-codes?window=${reasonWindow}&trends=true`,
                );
                if (!cancelled) {
                    setTopReasons(data);
                }
            } catch (_e) {
                if (!cancelled) {
                    setTopReasons({ window_days: 0, skip: [], failure: [] });
                }
            }
        };
        void fetchReasons();
        return () => {
            cancelled = true;
        };
    }, [reasonWindow]);

    const fetchAllStats = async () => {
        // Use allSettled so one slow/failed endpoint can't keep the page on
        // an infinite spinner. Each panel renders whatever it could load and
        // surfaces its own error if it didn't.
        const [agg, daily, detailed] = await Promise.allSettled([
            apiJson<AggregatedStats>("/api/stats/aggregated"),
            apiJson<DailyStats[]>("/api/stats/daily"),
            apiJson<DetailedStats[]>("/api/stats/detailed"),
        ]);

        if (agg.status === "fulfilled") setStats(agg.value);
        if (daily.status === "fulfilled") setDailyStats(daily.value);
        if (detailed.status === "fulfilled") setDetailedStats(detailed.value);

        const failures = [agg, daily, detailed].filter(
            (r): r is PromiseRejectedResult => r.status === "rejected",
        );
        if (failures.length > 0) {
            const first = failures[0].reason;
            setError(isApiError(first) ? first.message : "Failed to fetch statistics");
        } else {
            setError(null);
        }

        setLoading(false);
    };

    const formatTime = (seconds: number) => {
        const hours = Math.floor(seconds / 3600);
        const minutes = Math.floor((seconds % 3600) / 60);
        if (hours > 0) {
            return `${hours}h ${minutes}m`;
        }
        return `${minutes}m`;
    };

    const formatDate = (dateStr: string) => {
        const date = new Date(dateStr);
        return date.toLocaleDateString('en-US', { month: 'short', day: 'numeric' });
    };

    if (loading) {
        return (
            <div className="space-y-6">
                <Skeleton className="h-6 w-64" />
                <Skeleton className="h-56 w-full" />
            </div>
        );
    }

    if (error && !stats) {
        return (
            <div className="py-10">
                <p className="text-sm font-medium text-helios-ink">Couldn't load statistics</p>
                <p className="mt-1 text-sm text-helios-slate">{error}</p>
            </div>
        );
    }

    if (!stats || stats.total_jobs === 0) {
        return (
            <p className="py-10 text-sm text-helios-slate">
                No encode statistics yet. Finish a few jobs to see them here.
            </p>
        );
    }

    const movieEquivalent = Math.floor(stats.total_savings_bytes / MOVIE_EQUIVALENT_BYTES);

    const average = (pick: (s: DetailedStats) => number) =>
        detailedStats.length > 0
            ? detailedStats.reduce((sum, s) => sum + pick(s), 0) / detailedStats.length
            : null;
    const avgCompression = average((s) => s.compression_ratio);
    const avgSpeed = average((s) => s.encode_speed);
    const avgBitrate = average((s) => s.avg_bitrate_kbps);

    const facts: Array<[string, string]> = [
        ["Jobs completed", stats.total_jobs.toLocaleString()],
        ["Encoding time", formatTime(stats.total_time_seconds)],
        ["Average VMAF", stats.avg_vmaf > 0 ? stats.avg_vmaf.toFixed(1) : "Not measured"],
        ["Average ratio", avgCompression !== null ? `${avgCompression.toFixed(2)}x` : "Unknown"],
        ["Average speed", avgSpeed !== null ? `${avgSpeed.toFixed(1)} fps` : "Unknown"],
        ["Average bitrate", avgBitrate !== null ? `${avgBitrate.toFixed(0)} kbps` : "Unknown"],
    ];

    const Sparkline = ({
        values,
        ariaLabel,
    }: {
        values: number[];
        ariaLabel: string;
    }) => {
        const width = 80;
        const height = 20;
        if (values.length === 0) return null;
        const max = Math.max(...values, 1);
        const step = values.length > 1 ? width / (values.length - 1) : 0;
        const points = values
            .map((v, i) => `${(i * step).toFixed(1)},${(height - (v / max) * height).toFixed(1)}`)
            .join(" ");
        return (
            <svg
                role="img"
                aria-label={ariaLabel}
                width={width}
                height={height}
                viewBox={`0 0 ${width} ${height}`}
                className="block"
            >
                <polyline
                    fill="none"
                    stroke="currentColor"
                    strokeWidth="1.25"
                    strokeLinecap="round"
                    strokeLinejoin="round"
                    points={points}
                />
            </svg>
        );
    };

    const ReasonTable = ({
        title,
        rows,
        codeParam,
    }: {
        title: string;
        rows: ReasonCodeCount[];
        codeParam: "reason_code" | "failure_code";
    }) => {
        const showTrend = rows.some((r) => Array.isArray(r.trend) && r.trend.length > 0);
        return (
            <div>
                <h3 className="mb-2 text-sm font-medium text-helios-ink">{title}</h3>
                {rows.length === 0 ? (
                    <p className="text-sm text-helios-slate">Nothing in this window.</p>
                ) : (
                    <table className="w-full text-sm">
                        <thead>
                            <tr className="border-b border-helios-line/30 text-[13px] text-helios-slate">
                                <th className="py-2 pr-2 text-left font-medium">Code</th>
                                <th className="px-2 py-2 text-right font-medium">Count</th>
                                {showTrend ? (
                                    <th className="px-2 py-2 text-right font-medium">Trend</th>
                                ) : null}
                                <th className="py-2 pl-2 text-right font-medium">Last seen</th>
                            </tr>
                        </thead>
                        <tbody className="divide-y divide-helios-line/20">
                            {rows.map((row) => (
                                <tr key={row.code}>
                                    <td className="py-2 pr-2">
                                        <a
                                            href={`/jobs?${codeParam}=${encodeURIComponent(row.code)}`}
                                            className="font-mono text-[13px] text-helios-ink hover:text-helios-solar hover:underline"
                                        >
                                            {row.code}
                                        </a>
                                    </td>
                                    <td className="px-2 py-2 text-right font-mono text-[13px] text-helios-ink">{row.count}</td>
                                    {showTrend ? (
                                        <td className="px-2 py-2 text-right text-helios-solar">
                                            {row.trend && row.trend.length > 0 ? (
                                                <span className="inline-block">
                                                    <Sparkline
                                                        values={row.trend}
                                                        ariaLabel={`Trend for ${row.code}`}
                                                    />
                                                </span>
                                            ) : (
                                                <span className="text-helios-slate">None</span>
                                            )}
                                        </td>
                                    ) : null}
                                    <td className="py-2 pl-2 text-right text-[13px] text-helios-slate">
                                        {row.last_seen ? formatDate(row.last_seen) : "Never"}
                                    </td>
                                </tr>
                            ))}
                        </tbody>
                    </table>
                )}
            </div>
        );
    };

    const axisTick = { fontSize: 12, fill: "rgb(var(--text-muted))" };

    return (
        <div className="space-y-10">
            {error && (
                <p role="alert" className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                    {error}
                </p>
            )}

            <section className="space-y-3">
                <h2 className="text-sm font-semibold text-helios-ink">Storage reclaimed</h2>
                <p className="text-sm text-helios-slate">
                    {formatBytes(stats.total_savings_bytes)} recovered across {stats.total_jobs} jobs. That is room for about{" "}
                    <span className="text-helios-ink">{movieEquivalent.toLocaleString()} more 1080p movies</span> at 4 GB each.
                </p>
            </section>

            <section className="space-y-3">
                <h2 className="text-sm font-semibold text-helios-ink">Encoding</h2>
                <dl className="grid grid-cols-2 gap-x-8 gap-y-4 sm:grid-cols-3 lg:grid-cols-6">
                    {facts.map(([label, value]) => (
                        <div key={label}>
                            <dt className="text-[13px] text-helios-slate">{label}</dt>
                            <dd className="mt-0.5 font-mono text-base text-helios-ink">{value}</dd>
                        </div>
                    ))}
                </dl>
            </section>

            <section className="space-y-3">
                <h2 className="text-sm font-semibold text-helios-ink">Jobs per day, last 30 days</h2>
                {dailyStats.length > 0 ? (
                    <ResponsiveContainer width="100%" height={200}>
                        <BarChart
                            data={dailyStats.map(d => ({
                                label: formatDate(d.date),
                                jobs: d.jobs_completed,
                            }))}
                            margin={{ top: 4, right: 4, left: -16, bottom: 4 }}
                        >
                            <CartesianGrid vertical={false} stroke="rgb(var(--border-subtle))" strokeOpacity={0.5} />
                            <XAxis
                                dataKey="label"
                                tick={axisTick}
                                interval="preserveStartEnd"
                                tickLine={false}
                                axisLine={false}
                            />
                            <YAxis
                                allowDecimals={false}
                                tick={axisTick}
                                tickLine={false}
                                axisLine={false}
                            />
                            <Tooltip
                                cursor={{ fill: "rgb(var(--bg-elevated))" }}
                                formatter={(value) => [Number(value ?? 0), "Jobs"]}
                                labelStyle={{ color: "rgb(var(--text-primary))" }}
                                contentStyle={{
                                    background: "rgb(var(--bg-panel))",
                                    border: "1px solid rgb(var(--border-subtle))",
                                    borderRadius: "6px",
                                    fontSize: "12px",
                                    color: "rgb(var(--text-primary))",
                                }}
                            />
                            <Bar dataKey="jobs" fill="rgb(var(--accent-primary))" radius={[2, 2, 0, 0]} maxBarSize={24} />
                        </BarChart>
                    </ResponsiveContainer>
                ) : (
                    <p className="py-10 text-sm text-helios-slate">No daily data yet.</p>
                )}
            </section>

            <section className="space-y-4">
                <div className="flex items-center justify-between gap-4">
                    <h2 className="text-sm font-semibold text-helios-ink">Most common reasons</h2>
                    <div className="inline-flex overflow-hidden rounded-md border border-helios-line/30 text-[13px]" role="group" aria-label="Time window">
                        {(["24h", "7d", "30d"] as ReasonWindow[]).map((option) => (
                            <button
                                key={option}
                                type="button"
                                aria-pressed={reasonWindow === option}
                                onClick={() => setReasonWindow(option)}
                                className={
                                    "px-3 py-1 transition-colors " +
                                    (reasonWindow === option
                                        ? "bg-helios-surface-soft text-helios-ink"
                                        : "text-helios-slate hover:text-helios-ink")
                                }
                            >
                                {option}
                            </button>
                        ))}
                    </div>
                </div>
                <div className="grid grid-cols-1 gap-8 md:grid-cols-2">
                    <ReasonTable
                        title="Skipped"
                        rows={topReasons?.skip ?? []}
                        codeParam="reason_code"
                    />
                    <ReasonTable
                        title="Failed"
                        rows={topReasons?.failure ?? []}
                        codeParam="failure_code"
                    />
                </div>
            </section>

            {detailedStats.length > 0 && (
                <section className="space-y-3">
                    <h2 className="text-sm font-semibold text-helios-ink">Recently completed</h2>
                    <div className="overflow-x-auto">
                        <table className="w-full text-sm">
                            <thead>
                                <tr className="border-b border-helios-line/30 text-[13px] text-helios-slate">
                                    <th className="py-2 pr-2 text-left font-medium">File</th>
                                    <th className="px-2 py-2 text-right font-medium">Input</th>
                                    <th className="px-2 py-2 text-right font-medium">Output</th>
                                    <th className="px-2 py-2 text-right font-medium">Saved</th>
                                    <th className="px-2 py-2 text-right font-medium">Ratio</th>
                                    <th className="px-2 py-2 text-right font-medium">VMAF</th>
                                    <th className="py-2 pl-2 text-right font-medium">Time</th>
                                </tr>
                            </thead>
                            <tbody className="divide-y divide-helios-line/20">
                                {detailedStats.slice(0, 10).map((job) => {
                                    const saved = job.input_size_bytes - job.output_size_bytes;
                                    const savedPercent = job.input_size_bytes > 0
                                        ? ((saved / job.input_size_bytes) * 100).toFixed(1)
                                        : "0.0";
                                    const filename = job.input_path.split(/[/\\]/).pop() || job.input_path;
                                    return (
                                        <tr key={job.job_id}>
                                            <td className="max-w-[240px] truncate py-2.5 pr-2 text-helios-ink" title={job.input_path}>
                                                {filename}
                                            </td>
                                            <td className="px-2 py-2.5 text-right font-mono text-[13px] text-helios-slate">
                                                {formatBytes(job.input_size_bytes)}
                                            </td>
                                            <td className="px-2 py-2.5 text-right font-mono text-[13px] text-helios-slate">
                                                {formatBytes(job.output_size_bytes)}
                                            </td>
                                            <td className="px-2 py-2.5 text-right font-mono text-[13px] text-helios-ink">
                                                {savedPercent}%
                                            </td>
                                            <td className="px-2 py-2.5 text-right font-mono text-[13px] text-helios-slate">
                                                {job.compression_ratio.toFixed(2)}x
                                            </td>
                                            <td className="px-2 py-2.5 text-right font-mono text-[13px] text-helios-ink">
                                                {job.vmaf_score ? job.vmaf_score.toFixed(1) : "None"}
                                            </td>
                                            <td className="py-2.5 pl-2 text-right font-mono text-[13px] text-helios-slate">
                                                {formatTime(job.encode_time_seconds)}
                                            </td>
                                        </tr>
                                    );
                                })}
                            </tbody>
                        </table>
                    </div>
                </section>
            )}
        </div>
    );
}
