import { useEffect, useMemo, useState } from "react";
import { withErrorBoundary } from "./ErrorBoundary";
import {
    AreaChart,
    Area,
    XAxis,
    YAxis,
    Tooltip,
    ResponsiveContainer,
    BarChart,
    CartesianGrid,
    Bar,
} from "recharts";
import { apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";

interface CodecSavings {
    bytes_saved: number;
    codec: string;
    job_count: number;
}

interface DailySavings {
    bytes_saved: number;
    date: string;
}

interface SavingsSummary {
    job_count: number;
    savings_by_codec: CodecSavings[];
    savings_over_time: DailySavings[];
    savings_percent: number;
    total_bytes_saved: number;
    total_input_bytes: number;
    total_output_bytes: number;
}

const GIB = 1_073_741_824;
const TIB = 1_099_511_627_776;

function formatHeroStorage(bytes: number): string {
    if (bytes >= TIB) {
        return `${(bytes / TIB).toFixed(1)} TB`;
    }
    return `${(bytes / GIB).toFixed(1)} GB`;
}


function formatChartDate(date: string): string {
    const parsed = new Date(date);
    if (Number.isNaN(parsed.getTime())) {
        return date;
    }
    return parsed.toLocaleDateString("en-US", { month: "short", day: "numeric" });
}

export const SavingsOverviewSafe = withErrorBoundary(SavingsOverview, "Savings Overview");

export default function SavingsOverview() {
    const [summary, setSummary] = useState<SavingsSummary | null>(null);
    const [loading, setLoading] = useState(true);
    const [error, setError] = useState<string | null>(null);

    useEffect(() => {
        const fetchSummary = async () => {
            try {
                const data = await apiJson<SavingsSummary>("/api/stats/savings");
                setSummary(data);
                setError(null);
            } catch (err) {
                const message = isApiError(err) ? err.message : "Failed to load storage savings.";
                setError(message);
                showToast({ kind: "error", title: "Savings", message });
            } finally {
                setLoading(false);
            }
        };

        void fetchSummary();
    }, []);

    const chartData = useMemo(
        () =>
            (summary?.savings_over_time ?? []).map((entry) => ({
                date: entry.date,
                label: formatChartDate(entry.date),
                gb_saved: Number((entry.bytes_saved / GIB).toFixed(1)),
            })),
        [summary]
    );

    const heading = <h1 className="text-xl font-semibold text-helios-ink">Statistics</h1>;

    if (loading) {
        return (
            <div className="space-y-6">
                {heading}
                <div className="flex flex-wrap gap-x-12 gap-y-4">
                    {Array.from({ length: 4 }).map((_, index) => (
                        <div key={index} className="space-y-2">
                            <div className="h-3 w-20 animate-pulse rounded bg-helios-surface-soft" />
                            <div className="h-6 w-24 animate-pulse rounded bg-helios-surface-soft" />
                        </div>
                    ))}
                </div>
                <div className="h-[220px] animate-pulse rounded-md bg-helios-surface-soft/60" />
            </div>
        );
    }

    if (error || !summary) {
        return (
            <div className="space-y-6">
                {heading}
                <p role="alert" className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                    {error ?? "Unable to load storage savings."}
                </p>
            </div>
        );
    }

    if (summary.job_count === 0) {
        return (
            <div className="space-y-4">
                {heading}
                <p className="text-sm text-helios-slate">
                    No transcoding data yet. Savings show up here once jobs finish.
                </p>
            </div>
        );
    }

    const codecChartData = (summary?.savings_by_codec ?? []).map((entry) => ({
        codec: entry.codec.toUpperCase(),
        gb_saved: Number((entry.bytes_saved / GIB).toFixed(2)),
        job_count: entry.job_count,
    }));

    const tooltipStyle = {
        background: "rgb(var(--bg-panel))",
        border: "1px solid rgb(var(--border-subtle))",
        borderRadius: 6,
        fontSize: 12,
        color: "rgb(var(--text-primary))",
    };
    const axisTick = { fontSize: 12, fill: "rgb(var(--text-muted))" };
    const formatGb = (v: number) => (v >= 1 ? `${v.toFixed(1)} GB` : `${(v * 1024).toFixed(0)} MB`);

    return (
        <div className="space-y-10">
            <div className="space-y-5">
                {heading}
                <dl className="flex flex-wrap gap-x-12 gap-y-4">
                    <div>
                        <dt className="text-[13px] text-helios-slate">Total saved</dt>
                        <dd className="mt-0.5 font-mono text-lg font-medium text-helios-ink">
                            {formatHeroStorage(summary.total_bytes_saved)}
                        </dd>
                        <dd className="text-[13px] text-helios-slate">saved across {summary.job_count} files</dd>
                    </div>
                    <div>
                        <dt className="text-[13px] text-helios-slate">Average reduction</dt>
                        <dd className="mt-0.5 font-mono text-lg font-medium text-helios-ink">
                            {summary.savings_percent.toFixed(1)}%
                        </dd>
                    </div>
                    <div>
                        <dt className="text-[13px] text-helios-slate">Original size</dt>
                        <dd className="mt-0.5 font-mono text-lg font-medium text-helios-ink">
                            {formatHeroStorage(summary.total_input_bytes)}
                        </dd>
                    </div>
                    <div>
                        <dt className="text-[13px] text-helios-slate">Size now</dt>
                        <dd className="mt-0.5 font-mono text-lg font-medium text-helios-ink">
                            {formatHeroStorage(summary.total_output_bytes)}
                        </dd>
                    </div>
                </dl>
            </div>

            <div className="grid grid-cols-1 gap-10 lg:grid-cols-[2fr_1fr]">
                <section className="space-y-3">
                    <h2 className="text-sm font-semibold text-helios-ink">Saved in the last 30 days</h2>
                    {chartData.length === 0 ? (
                        <p className="py-10 text-sm text-helios-slate">No data yet.</p>
                    ) : (
                        <ResponsiveContainer width="100%" height={220}>
                            <AreaChart data={chartData} margin={{ top: 8, right: 8, left: 0, bottom: 0 }}>
                                <CartesianGrid vertical={false} stroke="rgb(var(--border-subtle))" strokeOpacity={0.5} />
                                <XAxis
                                    dataKey="label"
                                    tick={axisTick}
                                    tickLine={false}
                                    axisLine={false}
                                    interval="preserveStartEnd"
                                />
                                <YAxis
                                    tick={axisTick}
                                    tickLine={false}
                                    axisLine={false}
                                    tickFormatter={formatGb}
                                    width={60}
                                />
                                <Tooltip
                                    formatter={(value) => [formatGb(Number(value ?? 0)), "Saved"]}
                                    labelStyle={{ color: "rgb(var(--text-primary))", fontSize: 12 }}
                                    contentStyle={tooltipStyle}
                                />
                                <Area
                                    type="monotone"
                                    dataKey="gb_saved"
                                    stroke="rgb(var(--accent-primary))"
                                    strokeWidth={1.5}
                                    fill="rgb(var(--accent-primary))"
                                    fillOpacity={0.12}
                                    dot={false}
                                    activeDot={{ r: 3 }}
                                />
                            </AreaChart>
                        </ResponsiveContainer>
                    )}
                </section>

                <section className="space-y-3">
                    <h2 className="text-sm font-semibold text-helios-ink">Saved by codec</h2>
                    {codecChartData.length === 0 ? (
                        <p className="py-10 text-sm text-helios-slate">No data yet.</p>
                    ) : (
                        <ResponsiveContainer width="100%" height={220}>
                            <BarChart data={codecChartData} margin={{ top: 8, right: 8, left: 0, bottom: 0 }}>
                                <CartesianGrid vertical={false} stroke="rgb(var(--border-subtle))" strokeOpacity={0.5} />
                                <XAxis
                                    dataKey="codec"
                                    tick={{ fontSize: 12, fill: "rgb(var(--text-primary))" }}
                                    tickLine={false}
                                    axisLine={false}
                                />
                                <YAxis
                                    tick={axisTick}
                                    tickLine={false}
                                    axisLine={false}
                                    tickFormatter={formatGb}
                                    width={60}
                                />
                                <Tooltip
                                    cursor={{ fill: "rgb(var(--bg-elevated))" }}
                                    formatter={(value, _name, item) => {
                                        const payload = item.payload as { job_count?: number } | undefined;
                                        return [formatGb(Number(value ?? 0)), `Saved (${payload?.job_count ?? 0} jobs)`];
                                    }}
                                    contentStyle={tooltipStyle}
                                />
                                <Bar
                                    dataKey="gb_saved"
                                    radius={[2, 2, 0, 0]}
                                    maxBarSize={48}
                                    fill="rgb(var(--accent-primary))"
                                />
                            </BarChart>
                        </ResponsiveContainer>
                    )}
                </section>
            </div>
        </div>
    );
}
