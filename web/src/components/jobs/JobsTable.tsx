import { Inbox, MoreHorizontal } from "lucide-react";
import { useRef } from "react";
import type { RefObject, MutableRefObject } from "react";
import type React from "react";
import type { Job, ConfirmConfig } from "./types";
import { isJobActive, retryCountdown } from "./types";
import { normalizeDecisionExplanation } from "./JobExplanations";
import TimeDisplay from "../ui/TimeDisplay";
import EmptyState from "../ui/EmptyState";
import { cn } from "../../lib/cn";

interface JobsTableProps {
    jobs: Job[];
    loading: boolean;
    selected: Set<number>;
    focusedJobId: number | null;
    tick: number;
    encodeStartTimes: MutableRefObject<Map<number, number>>;
    menuJobId: number | null;
    menuPosition: { x: number; y: number } | null;
    menuRef: RefObject<HTMLDivElement | null>;
    toggleSelect: (id: number, withShift?: boolean) => void;
    toggleSelectAll: () => void;
    fetchJobDetails: (id: number) => Promise<void>;
    setMenuJobId: (id: number | null) => void;
    setMenuPosition: (position: { x: number; y: number } | null) => void;
    copyInputPath: (path: string) => Promise<void>;
    openConfirm: (config: ConfirmConfig) => void;
    handleAction: (id: number, action: "cancel" | "restart" | "delete") => Promise<void>;
    handlePriority: (job: Job, priority: number, label: string) => Promise<void>;
    getStatusBadge: (status: string) => React.ReactElement;
}

const RUNNING_STATUSES = ["encoding", "analyzing", "remuxing"];

function calcEta(encodeStartTimes: MutableRefObject<Map<number, number>>, jobId: number, progress: number): string | null {
    if (progress <= 0 || progress >= 100) return null;
    const startMs = encodeStartTimes.current.get(jobId);
    if (!startMs) return null;
    const elapsedMs = Date.now() - startMs;
    const totalMs = elapsedMs / (progress / 100);
    const remainingMs = totalMs - elapsedMs;
    const remainingSecs = Math.round(remainingMs / 1000);
    if (remainingSecs < 0) return null;
    if (remainingSecs < 60) return `about ${remainingSecs}s left`;
    const mins = Math.ceil(remainingSecs / 60);
    return `about ${mins} min left`;
}

export function fileName(path: string): string {
    return path.split(/[/\\]/).pop() ?? path;
}

/** The last two folders above the file, e.g. "…/Some Show/Season 01". */
export function shortFolder(path: string): string {
    const parts = path.split(/[/\\]/).filter((part) => part.length > 0);
    parts.pop();
    if (parts.length === 0) return "/";
    if (parts.length <= 2) {
        return (path.startsWith("/") ? "/" : "") + parts.join("/");
    }
    return `…/${parts.slice(-2).join("/")}`;
}

function formatPriority(priority: number): string {
    return priority > 0 ? `Priority +${priority}` : `Priority ${priority}`;
}

function menuItemClass(danger = false) {
    return cn(
        "block w-full px-3 py-2 text-left text-sm",
        danger
            ? "text-status-error hover:bg-status-error/10"
            : "text-helios-ink hover:bg-helios-surface-soft",
    );
}

/** One line of secondary text under the status: why it failed or was
 *  skipped, how far along it is, or its quality score. */
function StatusDetail({ job, tick, encodeStartTimes }: {
    job: Job;
    tick: number;
    encodeStartTimes: MutableRefObject<Map<number, number>>;
}) {
    void tick;
    const parts: string[] = [];
    let title: string | undefined;

    if (RUNNING_STATUSES.includes(job.status)) {
        if (job.status === "encoding") {
            const eta = calcEta(encodeStartTimes, job.id, job.progress);
            if (eta) parts.push(eta);
            if (job.encoder) parts.push(job.encoder);
        }
    } else if (job.status === "failed" || job.status === "cancelled") {
        // Countdown first so a long summary can't truncate it away.
        const countdown = retryCountdown(job);
        if (countdown) parts.push(countdown);
        const summary = job.failure_explanation?.summary;
        if (summary) {
            parts.push(summary);
            title = summary;
        }
    } else if (job.status === "skipped") {
        const reason = normalizeDecisionExplanation(job.decision_explanation, job.decision_reason)?.summary;
        if (reason) {
            parts.push(reason);
            title = reason;
        }
    } else if (job.vmaf_score) {
        parts.push(`VMAF ${job.vmaf_score.toFixed(1)}`);
    }

    if (parts.length === 0) return null;
    return (
        <p className="mt-1 truncate text-[13px] text-helios-slate" title={title}>
            {parts.join(" · ")}
        </p>
    );
}

export function JobsTable({
    jobs, loading, selected, focusedJobId, tick, encodeStartTimes,
    menuJobId, menuPosition, menuRef, toggleSelect, toggleSelectAll,
    fetchJobDetails, setMenuJobId, setMenuPosition, copyInputPath, openConfirm, handleAction, handlePriority,
    getStatusBadge,
}: JobsTableProps) {
    // Click handlers fire before change events; capture the shift modifier so
    // range-selection works for mouse users while keyboard activation (Space)
    // still toggles through onChange.
    const shiftClickRef = useRef(false);

    const closeMenu = () => {
        setMenuJobId(null);
        setMenuPosition(null);
    };

    return (
        <div className="overflow-hidden rounded-lg border border-helios-line/30">
            <table className="w-full table-fixed border-collapse text-left">
                <thead className="border-b border-helios-line/30 text-[13px] text-helios-slate">
                    <tr>
                        <th className="w-10 py-3 pl-3 pr-1 sm:w-12 sm:pl-4 sm:pr-2">
                            <input type="checkbox"
                                checked={jobs.length > 0 && jobs.every(j => selected.has(j.id))}
                                onChange={toggleSelectAll}
                                aria-label="Select all loaded jobs"
                                className="rounded border-helios-line/30 bg-helios-surface-soft accent-helios-solar"
                            />
                        </th>
                        <th className="px-3 py-3 font-medium">File</th>
                        <th className="w-32 px-3 py-3 font-medium sm:w-60">Status</th>
                        <th className="hidden w-36 px-3 py-3 font-medium md:table-cell">Updated</th>
                        <th className="w-12 py-3 pl-1 pr-2 sm:w-14 sm:pl-2 sm:pr-4"><span className="sr-only">Actions</span></th>
                    </tr>
                </thead>
                <tbody className="divide-y divide-helios-line/20">
                    {loading && jobs.length === 0 ? (
                        Array.from({ length: 5 }).map((_, index) => (
                            <tr key={`loading-${index}`}>
                                <td colSpan={5} className="px-4 py-4">
                                    <div className="h-10 w-full rounded-md bg-helios-surface-soft/60 animate-pulse" />
                                </td>
                            </tr>
                        ))
                    ) : jobs.length === 0 ? (
                        <tr>
                            <td colSpan={5} className="px-4 py-10">
                                <EmptyState
                                    icon={Inbox}
                                    title="No jobs found"
                                    detail="Try another tab or search."
                                    className="border-none bg-transparent p-4"
                                />
                            </td>
                        </tr>
                    ) : (
                        jobs.map((job) => {
                            const running = RUNNING_STATUSES.includes(job.status);
                            return (
                                <tr
                                    key={job.id}
                                    onClick={() => void fetchJobDetails(job.id)}
                                    onContextMenu={(event) => {
                                        event.preventDefault();
                                        // Clamp to the viewport so a right-click near an edge
                                        // doesn't render the menu partially offscreen.
                                        const MENU_WIDTH = 192;
                                        const MENU_HEIGHT_ESTIMATE = 300;
                                        setMenuPosition({
                                            x: Math.max(8, Math.min(event.clientX, window.innerWidth - MENU_WIDTH - 8)),
                                            y: Math.max(8, Math.min(event.clientY, window.innerHeight - MENU_HEIGHT_ESTIMATE - 8)),
                                        });
                                        setMenuJobId(job.id);
                                    }}
                                    className={cn(
                                        "cursor-pointer transition-colors hover:bg-helios-surface-soft/50",
                                        selected.has(job.id) && "bg-helios-surface-soft",
                                        focusedJobId === job.id && "bg-helios-solar/5"
                                    )}
                                >
                                    <td className="py-4 pl-3 pr-1 align-top sm:pl-4 sm:pr-2" onClick={(e) => e.stopPropagation()}>
                                        <input type="checkbox"
                                            checked={selected.has(job.id)}
                                            onClick={(e) => {
                                                e.stopPropagation();
                                                shiftClickRef.current = e.shiftKey;
                                            }}
                                            onChange={(e) => {
                                                e.stopPropagation();
                                                toggleSelect(job.id, shiftClickRef.current);
                                            }}
                                            aria-label={`Select ${fileName(job.input_path)}`}
                                            className="mt-0.5 rounded border-helios-line/30 bg-helios-surface-soft accent-helios-solar"
                                        />
                                    </td>
                                    <td className="min-w-0 px-3 py-4 align-top">
                                        <span className="block truncate text-sm font-medium text-helios-ink" title={job.input_path}>
                                            {fileName(job.input_path)}
                                        </span>
                                        <span className="mt-1 flex min-w-0 items-center gap-3 text-[13px] text-helios-slate">
                                            <span className="min-w-0 truncate">{shortFolder(job.input_path)}</span>
                                            {job.priority !== 0 && (
                                                <span className="hidden shrink-0 md:inline">{formatPriority(job.priority)}</span>
                                            )}
                                        </span>
                                    </td>
                                    <td className="min-w-0 px-3 py-4 align-top">
                                        <div className="flex items-center gap-2">
                                            {getStatusBadge(job.status)}
                                            {running && (
                                                <span className="font-mono text-[13px] text-helios-slate">
                                                    {job.progress.toFixed(0)}%
                                                </span>
                                            )}
                                        </div>
                                        {running && (
                                            <div
                                                className="mt-2 h-1 w-full max-w-[12rem] overflow-hidden rounded-full bg-helios-line/30"
                                                role="progressbar"
                                                aria-valuemin={0}
                                                aria-valuemax={100}
                                                aria-valuenow={Math.round(job.progress)}
                                                aria-label={`${fileName(job.input_path)} progress`}
                                            >
                                                <div className="h-full rounded-full bg-helios-solar transition-[width] duration-500" style={{ width: `${job.progress}%` }} />
                                            </div>
                                        )}
                                        <StatusDetail job={job} tick={tick} encodeStartTimes={encodeStartTimes} />
                                    </td>
                                    <td className="hidden px-3 py-4 align-top text-sm text-helios-slate md:table-cell">
                                        <TimeDisplay value={job.updated_at} />
                                    </td>
                                    <td className="py-3 pl-1 pr-2 align-top sm:pl-2 sm:pr-4" onClick={(e) => e.stopPropagation()}>
                                        <div className="relative" ref={menuJobId === job.id ? (menuRef as React.RefObject<HTMLDivElement>) : null}>
                                            <button
                                                onClick={() => {
                                                    setMenuPosition(null);
                                                    setMenuJobId(menuJobId === job.id ? null : job.id);
                                                }}
                                                aria-haspopup="menu"
                                                aria-expanded={menuJobId === job.id}
                                                className="rounded-md p-2 text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                                                title="Actions"
                                            >
                                                <MoreHorizontal size={16} />
                                            </button>
                                            {menuJobId === job.id && (
                                                <div
                                                    role="menu"
                                                    aria-label={`Actions for job ${job.id}`}
                                                    style={menuPosition ? { left: menuPosition.x, top: menuPosition.y } : undefined}
                                                    className={cn(
                                                        "z-20 w-48 overflow-hidden rounded-md border border-helios-line/30 bg-helios-surface py-1 shadow-lg",
                                                        menuPosition ? "fixed" : "absolute right-0 mt-1"
                                                    )}
                                                >
                                                    <button role="menuitem" onClick={() => { closeMenu(); void fetchJobDetails(job.id); }} className={menuItemClass()}>View details</button>
                                                    <button role="menuitem" onClick={() => { closeMenu(); void copyInputPath(job.input_path); }} className={menuItemClass()}>Copy input path</button>
                                                    {(job.status === "failed" || job.status === "cancelled") && (
                                                        <button
                                                            role="menuitem"
                                                            onClick={() => { closeMenu(); openConfirm({ title: "Retry job", body: "Retry this job now?", confirmLabel: "Retry", onConfirm: () => handleAction(job.id, "restart") }); }}
                                                            className={menuItemClass()}
                                                        >
                                                            Retry
                                                        </button>
                                                    )}
                                                    {running && (
                                                        <button
                                                            role="menuitem"
                                                            onClick={() => { closeMenu(); openConfirm({ title: "Cancel job", body: "Stop this job now?", confirmLabel: "Cancel job", cancelLabel: "Keep running", confirmTone: "danger", onConfirm: () => handleAction(job.id, "cancel") }); }}
                                                            className={menuItemClass()}
                                                        >
                                                            Cancel job
                                                        </button>
                                                    )}
                                                    {!isJobActive(job) && (
                                                        <>
                                                            <div className="my-1 border-t border-helios-line/20" />
                                                            <button role="menuitem" onClick={() => { closeMenu(); void handlePriority(job, job.priority + 10, "Priority raised"); }} className={menuItemClass()}>Raise priority</button>
                                                            <button role="menuitem" onClick={() => { closeMenu(); void handlePriority(job, job.priority - 10, "Priority lowered"); }} className={menuItemClass()}>Lower priority</button>
                                                            {job.priority !== 0 && (
                                                                <button role="menuitem" onClick={() => { closeMenu(); void handlePriority(job, 0, "Priority reset"); }} className={menuItemClass()}>Reset priority</button>
                                                            )}
                                                            <div className="my-1 border-t border-helios-line/20" />
                                                            <button
                                                                role="menuitem"
                                                                onClick={() => { closeMenu(); openConfirm({ title: "Delete job", body: "Remove this job from history? The file is not touched.", confirmLabel: "Delete", confirmTone: "danger", onConfirm: () => handleAction(job.id, "delete") }); }}
                                                                className={menuItemClass(true)}
                                                            >
                                                                Delete
                                                            </button>
                                                        </>
                                                    )}
                                                </div>
                                            )}
                                        </div>
                                    </td>
                                </tr>
                            );
                        })
                    )}
                </tbody>
            </table>
        </div>
    );
}
