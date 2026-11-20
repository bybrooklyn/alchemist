import { useEffect, useState } from "react";
import { apiJson, isApiError } from "../lib/api";

interface SystemResources {
    cpu_percent: number;
    memory_used_mb: number;
    memory_total_mb: number;
    memory_percent: number;
    uptime_seconds: number;
    active_jobs: number;
    concurrent_limit: number;
    cpu_count: number;
    gpu_utilization?: number;
    gpu_memory_percent?: number;
}

interface SystemSettings {
    monitoring_poll_interval: number;
}

const MIN_INTERVAL_MS = 500;
const MAX_INTERVAL_MS = 10000;

export default function ResourceMonitor() {
    const [stats, setStats] = useState<SystemResources | null>(null);
    const [error, setError] = useState<string | null>(null);
    const [pollInterval, setPollInterval] = useState<number>(2000);

    useEffect(() => {
        void apiJson<SystemSettings>("/api/settings/system")
            .then((data) => {
                const seconds = Number(data?.monitoring_poll_interval);
                if (!Number.isFinite(seconds)) {
                    return;
                }
                const intervalMs = Math.round(seconds * 1000);
                setPollInterval(Math.min(MAX_INTERVAL_MS, Math.max(MIN_INTERVAL_MS, intervalMs)));
            })
            .catch(() => {
                // Keep default poll interval if settings endpoint is unavailable.
            });
    }, []);

    useEffect(() => {
        let timer: number | null = null;
        let mounted = true;

        const run = async () => {
            if (typeof document !== "undefined" && document.visibilityState === "hidden") {
                schedule(pollInterval * 3);
                return;
            }

            try {
                const data = await apiJson<SystemResources>("/api/system/resources");
                if (!mounted) {
                    return;
                }
                setStats(data);
                setError(null);
            } catch (err) {
                if (!mounted) {
                    return;
                }
                setError(isApiError(err) ? err.message : "Connection error");
            } finally {
                schedule(pollInterval);
            }
        };

        const schedule = (delayMs: number) => {
            if (!mounted) {
                return;
            }
            if (timer !== null) {
                window.clearTimeout(timer);
            }
            timer = window.setTimeout(() => {
                void run();
            }, delayMs);
        };

        const onVisibilityChange = () => {
            if (document.visibilityState === "visible") {
                void run();
            }
        };

        document.addEventListener("visibilitychange", onVisibilityChange);
        void run();

        return () => {
            mounted = false;
            document.removeEventListener("visibilitychange", onVisibilityChange);
            if (timer !== null) {
                window.clearTimeout(timer);
            }
        };
    }, [pollInterval]);

    const formatUptime = (seconds: number) => {
        const d = Math.floor(seconds / (3600 * 24));
        const h = Math.floor((seconds % (3600 * 24)) / 3600);
        const m = Math.floor((seconds % 3600) / 60);

        if (d > 0) return `${d}d ${h}h`;
        if (h > 0) return `${h}h ${m}m`;
        return `${m}m`;
    };

    const getUsageColor = (percent: number) => {
        if (percent > 90) return "text-status-error";
        if (percent > 70) return "text-helios-ink";
        return "text-helios-ink";
    };

    const getBarColor = (percent: number) => {
        if (percent > 90) return "bg-status-error";
        if (percent > 70) return "bg-helios-solar";
        return "bg-helios-solar";
    };

    if (!stats) {
        if (!error) {
            return (
                <div className="grid grid-cols-2 md:grid-cols-4 gap-x-8 gap-y-5" aria-live="polite">
                    {Array.from({ length: 4 }).map((_, index) => (
                        <div
                            key={index}
                            className="min-w-0"
                        >
                            <div className="h-4 w-24 rounded-md bg-helios-surface-soft/60 animate-pulse" />
                            <div className="mt-4 h-7 w-20 rounded-md bg-helios-surface-soft/60 animate-pulse" />
                            <div className="mt-4 h-2 w-full rounded-full bg-helios-surface-soft/60 animate-pulse" />
                            <div className="mt-3 flex justify-between">
                                <div className="h-3 w-16 rounded-md bg-helios-surface-soft/60 animate-pulse" />
                                <div className="h-3 w-14 rounded-md bg-helios-surface-soft/60 animate-pulse" />
                            </div>
                        </div>
                    ))}
                </div>
            );
        }

        return (
            <div className="h-24 flex items-center justify-center">
                <div className="text-center" aria-live="polite">
                    <div className="text-sm text-status-error">Unable to load system stats.</div>
                    <div className="text-xs text-helios-slate mt-2">{error} Retrying automatically...</div>
                </div>
            </div>
        );
    }

    return (
        <div className="grid grid-cols-2 md:grid-cols-4 gap-x-8 gap-y-5" aria-live="polite">
            <div
                className="min-w-0"
            >
                <div className="flex items-center justify-between mb-2">
                    <div className="text-sm text-helios-slate">
                        CPU
                    </div>
                    <span className={`font-mono text-sm ${getUsageColor(stats.cpu_percent)}`}>
                        {stats.cpu_percent.toFixed(1)}%
                    </span>
                </div>
                <div className="space-y-1">
                    <div className="h-1.5 w-full bg-helios-line/30 rounded-full overflow-hidden">
                        <div
                            className={`h-full rounded-full transition-all duration-500 ${getBarColor(stats.cpu_percent)}`}
                            style={{ width: `${Math.min(stats.cpu_percent, 100)}%` }}
                        />
                    </div>
                    <div className="flex justify-between text-xs text-helios-slate">
                        <span>Cores</span>
                        <span>{stats.cpu_count} logical</span>
                    </div>
                </div>
            </div>

            <div
                className="min-w-0"
            >
                <div className="flex items-center justify-between mb-2">
                    <div className="text-sm text-helios-slate">
                        Memory
                    </div>
                    <span className={`font-mono text-sm ${getUsageColor(stats.memory_percent)}`}>
                        {stats.memory_percent.toFixed(1)}%
                    </span>
                </div>
                <div className="space-y-1">
                    <div className="h-1.5 w-full bg-helios-line/30 rounded-full overflow-hidden">
                        <div
                            className={`h-full rounded-full transition-all duration-500 ${getBarColor(stats.memory_percent)}`}
                            style={{ width: `${Math.min(stats.memory_percent, 100)}%` }}
                        />
                    </div>
                    <div className="flex justify-between text-xs text-helios-slate">
                        <span>{(stats.memory_used_mb / 1024).toFixed(1)} GB used</span>
                        <span>{(stats.memory_total_mb / 1024).toFixed(0)} GB total</span>
                    </div>
                </div>
            </div>

            <div
                className="min-w-0"
            >
                <div className="flex items-center justify-between mb-2">
                    <div className="text-sm text-helios-slate">
                        GPU
                    </div>
                    {stats.gpu_utilization != null ? (
                        <span className={`font-mono text-sm ${getUsageColor(stats.gpu_utilization)}`}>
                            {stats.gpu_utilization.toFixed(1)}%
                        </span>
                    ) : (
                        <span className="text-xs text-helios-slate">Not available</span>
                    )}
                </div>
                <div className="space-y-1">
                    <div className="h-1.5 w-full bg-helios-line/30 rounded-full overflow-hidden">
                        {stats.gpu_utilization != null && (
                            <div
                                className={`h-full rounded-full transition-all duration-500 ${getBarColor(stats.gpu_utilization)}`}
                                style={{ width: `${Math.min(stats.gpu_utilization, 100)}%` }}
                            />
                        )}
                    </div>
                    <div className="flex justify-between text-xs text-helios-slate">
                        <span>VRAM</span>
                        <span>{stats.gpu_memory_percent?.toFixed(0) || "-"}% used</span>
                    </div>
                </div>
            </div>

            <div
                className="min-w-0 flex flex-col justify-between"
            >
                <div className="flex items-center justify-between">
                    <div className="text-sm text-helios-slate">
                        Uptime
                    </div>
                </div>
                <div className="font-mono text-sm text-helios-ink">{formatUptime(stats.uptime_seconds)}</div>
            </div>
        </div>
    );
}
