import { useEffect, useRef, useState } from "react";
import { withErrorBoundary } from "./ErrorBoundary";
import { Pause, Play, Trash2, RefreshCw, Search, Download } from "lucide-react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import { cn } from "../lib/cn";
import ConfirmDialog from "./ui/ConfirmDialog";

interface LogEntry {
    id: number;
    level: string;
    job_id?: number;
    message: string;
    created_at: string;
}

export const LogViewerSafe = withErrorBoundary(LogViewer, "Logs");

export default function LogViewer() {
    const [logs, setLogs] = useState<LogEntry[]>([]);
    const [paused, setPaused] = useState(false);
    const [loading, setLoading] = useState(true);
    const [streamError, setStreamError] = useState<string | null>(null);
    const [confirmClear, setConfirmClear] = useState(false);
    const [query, setQuery] = useState("");
    const [levelFilter, setLevelFilter] = useState<"all" | "info" | "warn" | "error">("all");

    const scrollRef = useRef<HTMLDivElement>(null);
    const pausedRef = useRef(paused);
    const reconnectTimeoutRef = useRef<number | null>(null);
    const maxLogs = 1000;

    useEffect(() => {
        pausedRef.current = paused;
    }, [paused]);

    const fetchHistory = async () => {
        setLoading(true);
        try {
            const history = await apiJson<LogEntry[]>("/api/logs/history?limit=200");
            setLogs(history.reverse());
            setStreamError(null);
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to fetch logs";
            setStreamError(message);
        } finally {
            setLoading(false);
        }
    };

    const clearLogs = async () => {
        try {
            await apiAction("/api/logs", { method: "DELETE" });
            setLogs([]);
            showToast({ kind: "success", title: "Logs", message: "Server logs cleared." });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to clear logs";
            showToast({ kind: "error", title: "Logs", message });
        }
    };

    useEffect(() => {
        void fetchHistory();

        let eventSource: EventSource | null = null;
        let cancelled = false;
        let reconnectAttempts = 0;

        const connect = () => {
            if (cancelled) return;

            setStreamError(null);
            eventSource?.close();
            eventSource = new EventSource("/api/events");

            eventSource.onopen = () => {
                reconnectAttempts = 0;
                setStreamError(null);
            };

            const appendLog = (message: string, level: string, jobId?: number) => {
                if (pausedRef.current) {
                    return;
                }

                const entry: LogEntry = {
                    id: Date.now() + Math.random(),
                    level,
                    message,
                    job_id: jobId,
                    created_at: new Date().toISOString(),
                };

                setLogs((prev) => {
                    const next = [...prev, entry];
                    if (next.length > maxLogs) {
                        return next.slice(next.length - maxLogs);
                    }
                    return next;
                });
            };

            eventSource.addEventListener("log", (event) => {
                const data = event.data;
                try {
                    const parsed = JSON.parse(data) as { message?: string; level?: string; job_id?: number };
                    if (parsed.message) {
                        appendLog(parsed.message, parsed.level ?? "info", parsed.job_id);
                        return;
                    }
                } catch {
                    // Fall back to plain text handling.
                }

                appendLog(data, data.toLowerCase().includes("error") ? "error" : "info");
            });

            eventSource.addEventListener("decision", (event) => {
                try {
                    const data = JSON.parse(event.data) as {
                        action: string;
                        reason: string;
                        job_id?: number;
                        explanation?: { summary?: string };
                    };
                    const detail = data.explanation?.summary ?? data.reason;
                    appendLog(`Decision: ${data.action.toUpperCase()} - ${detail}`, "info", data.job_id);
                } catch {
                    // Ignore malformed SSE payload.
                }
            });

            eventSource.addEventListener("status", (event) => {
                try {
                    const data = JSON.parse(event.data) as { status: string; job_id?: number };
                    appendLog(`Status changed to ${data.status}`, "info", data.job_id);
                } catch {
                    // Ignore malformed SSE payload.
                }
            });

            eventSource.addEventListener("lagged", () => {
                showToast({
                    kind: "warning",
                    title: "Connection interrupted",
                    message: "Refreshing data…",
                });
                void fetchHistory();
                eventSource?.close();
                eventSource = null;
                if (reconnectTimeoutRef.current !== null) {
                    window.clearTimeout(reconnectTimeoutRef.current);
                }
                reconnectTimeoutRef.current = window.setTimeout(connect, 100);
            });

            eventSource.onerror = () => {
                eventSource?.close();
                eventSource = null;
                reconnectAttempts += 1;
                setStreamError("Log stream unavailable. Reconnecting…");

                if (reconnectTimeoutRef.current !== null) {
                    window.clearTimeout(reconnectTimeoutRef.current);
                }
                const baseDelay = 1000;
                const maxDelay = 30000;
                const delay = Math.min(baseDelay * Math.pow(2, reconnectAttempts - 1), maxDelay);
                const jitter = delay * 0.25 * (Math.random() * 2 - 1);
                reconnectTimeoutRef.current = window.setTimeout(connect, Math.round(delay + jitter));
            };
        };

        connect();
        return () => {
            cancelled = true;
            if (reconnectTimeoutRef.current !== null) {
                window.clearTimeout(reconnectTimeoutRef.current);
                reconnectTimeoutRef.current = null;
            }
            eventSource?.close();
        };
    }, []);

    useEffect(() => {
        if (!paused && scrollRef.current) {
            scrollRef.current.scrollTop = scrollRef.current.scrollHeight;
        }
    }, [logs, paused]);

    const formatTime = (iso: string) => {
        try {
            return new Date(iso).toLocaleTimeString();
        } catch {
            return iso;
        }
    };

    const filteredLogs = logs.filter((log) => {
        const level = log.level.toLowerCase();
        if (levelFilter !== "all" && !level.includes(levelFilter)) {
            return false;
        }
        if (!query.trim()) {
            return true;
        }
        const haystack = `${log.message} ${log.job_id ?? ""}`.toLowerCase();
        return haystack.includes(query.trim().toLowerCase());
    });

    type LogGroup =
        | { kind: "system"; entries: LogEntry[] }
        | { kind: "job"; job_id: number; entries: LogEntry[] };

    const groupedLogs = (() => {
        const groups: LogGroup[] = [];
        const currentJobGroup: Map<number, { entries: LogEntry[]; index: number }> = new Map();

        for (const entry of filteredLogs) {
            if (!entry.job_id) {
                const last = groups[groups.length - 1];
                if (last?.kind === "system") {
                    last.entries.push(entry);
                } else {
                    groups.push({
                        kind: "system",
                        entries: [entry],
                    });
                }
            } else {
                if (!currentJobGroup.has(entry.job_id)) {
                    const group: LogGroup = {
                        kind: "job",
                        job_id: entry.job_id,
                        entries: [],
                    };
                    groups.push(group);
                    currentJobGroup.set(entry.job_id, {
                        entries: (group as Extract<LogGroup, { kind: "job" }>).entries,
                        index: groups.length - 1,
                    });
                }
                currentJobGroup.get(entry.job_id)!.entries.push(entry);
            }
        }
        return groups;
    })();

    const [expandedJobs, setExpandedJobs] = useState<Set<number>>(new Set());

    const toggleJob = (jobId: number) => {
        setExpandedJobs((prev) => {
            const next = new Set(prev);
            if (next.has(jobId)) next.delete(jobId);
            else next.add(jobId);
            return next;
        });
    };

    const levelClass = (level: string) => {
        const value = level.toLowerCase();
        if (value.includes("error")) return "text-status-error";
        if (value.includes("warn")) return "text-status-warning";
        return "text-helios-ink";
    };

    const iconButton =
        "rounded-md p-2 text-helios-slate transition-colors hover:bg-helios-surface-soft hover:text-helios-ink";

    const renderLine = (log: LogEntry, indent: boolean) => (
        <div key={log.id} className={cn("flex gap-3 py-0.5 hover:bg-helios-surface-soft/60", indent ? "pl-10 pr-4" : "px-4")}>
            <span className="w-20 shrink-0 select-none text-right tabular-nums text-helios-slate">
                {formatTime(log.created_at)}
            </span>
            <span className={cn("min-w-0 flex-1 break-all", levelClass(log.level))}>
                {log.message}
            </span>
        </div>
    );

    return (
        <div className="flex h-full flex-col gap-4">
            <div className="flex flex-wrap items-center justify-between gap-3">
                <h1 className="text-xl font-semibold text-helios-ink">
                    Server logs
                    {loading && (
                        <span className="ml-3 text-sm font-normal text-helios-slate">Loading…</span>
                    )}
                </h1>
                <div className="flex items-center gap-1">
                    <button
                        onClick={() => void fetchHistory()}
                        className={iconButton}
                        title="Reload history"
                        aria-label="Reload history"
                    >
                        <RefreshCw size={16} />
                    </button>
                    <button
                        onClick={() => setPaused(!paused)}
                        className={iconButton}
                        title={paused ? "Resume auto-scroll" : "Pause auto-scroll"}
                        aria-label={paused ? "Resume auto-scroll" : "Pause auto-scroll"}
                    >
                        {paused ? <Play size={16} /> : <Pause size={16} />}
                    </button>
                    <a
                        href="/api/logs/download"
                        download="alchemist.log"
                        className={iconButton}
                        title="Download full log file"
                        aria-label="Download full log file"
                    >
                        <Download size={16} />
                    </a>
                    <button
                        onClick={() => setConfirmClear(true)}
                        className="rounded-md p-2 text-helios-slate transition-colors hover:bg-status-error/10 hover:text-status-error"
                        title="Clear server logs"
                        aria-label="Clear server logs"
                    >
                        <Trash2 size={16} />
                    </button>
                </div>
            </div>

            <div className="flex flex-wrap gap-2">
                <div className="relative min-w-[12rem] flex-1 sm:max-w-sm">
                    <Search className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-helios-slate" size={14} />
                    <input
                        type="text"
                        value={query}
                        onChange={(e) => setQuery(e.target.value)}
                        placeholder="Filter by text or job id…"
                        aria-label="Filter logs"
                        className="h-9 w-full rounded-md border border-helios-line/30 bg-transparent pl-9 pr-3 text-sm text-helios-ink outline-none placeholder:text-helios-slate focus:border-helios-solar"
                    />
                </div>
                <select
                    value={levelFilter}
                    aria-label="Log level"
                    onChange={(e) => setLevelFilter(e.target.value as typeof levelFilter)}
                    className="h-9 rounded-md border border-helios-line/30 bg-helios-main px-2.5 text-sm text-helios-ink outline-none focus:border-helios-solar"
                >
                    <option value="all">All levels</option>
                    <option value="info">Info</option>
                    <option value="warn">Warnings</option>
                    <option value="error">Errors</option>
                </select>
            </div>

            <div
                ref={scrollRef}
                className="max-h-[calc(100vh-15rem)] min-h-[16rem] flex-1 overflow-y-auto rounded-md border border-helios-line/30 bg-helios-main py-2 font-mono text-[13px] leading-relaxed"
                aria-live="polite"
            >
                {streamError && (
                    <p className="px-4 py-3 text-center font-display text-sm text-status-warning">
                        {streamError}
                    </p>
                )}

                {!loading && !streamError && logs.length === 0 && (
                    <div className="px-4 py-16 text-center font-display">
                        <p className="text-sm font-medium text-helios-ink">No log entries yet</p>
                        <p className="mt-1 text-sm text-helios-slate">
                            Entries appear once the engine starts working.
                        </p>
                    </div>
                )}

                {!loading && !streamError && logs.length > 0 && groupedLogs.length === 0 && (
                    <div className="px-4 py-16 text-center font-display">
                        <p className="text-sm font-medium text-helios-ink">No matching log entries</p>
                        <p className="mt-1 text-sm text-helios-slate">Try another filter or level.</p>
                    </div>
                )}

                {groupedLogs.map((group, gi) => {
                    if (group.kind === "system") {
                        return (
                            <div key={`sys-${gi}`}>
                                {group.entries.map((log) => renderLine(log, false))}
                            </div>
                        );
                    }

                    const isExpanded = expandedJobs.has(group.job_id);
                    const hasError = group.entries.some((e) =>
                        e.level.toLowerCase().includes("error")
                    );
                    const firstMsg = group.entries[0]?.message ?? "";

                    return (
                        <div key={`job-${group.job_id}`} className="border-y border-helios-line/20">
                            <button
                                onClick={() => toggleJob(group.job_id)}
                                aria-expanded={isExpanded}
                                className="flex w-full items-center gap-3 px-4 py-1.5 text-left transition-colors hover:bg-helios-surface-soft/60"
                            >
                                <span className="w-3 shrink-0 text-helios-slate" aria-hidden>
                                    {isExpanded ? "▾" : "▸"}
                                </span>
                                <span className="shrink-0 text-helios-ink">Job {group.job_id}</span>
                                {hasError && (
                                    <span className="shrink-0 text-status-error">error</span>
                                )}
                                <span className="min-w-0 flex-1 truncate text-helios-slate">
                                    {firstMsg}
                                </span>
                                <span className="shrink-0 text-helios-slate">
                                    {group.entries.length} lines
                                </span>
                            </button>

                            {isExpanded && (
                                <div className="pb-1">
                                    {group.entries.map((log) => renderLine(log, true))}
                                </div>
                            )}
                        </div>
                    );
                })}
            </div>

            <ConfirmDialog
                open={confirmClear}
                title="Clear server logs"
                description="Delete all stored server logs? This cannot be undone."
                confirmLabel="Clear logs"
                tone="danger"
                onClose={() => setConfirmClear(false)}
                onConfirm={clearLogs}
            />
        </div>
    );
}
