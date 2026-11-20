import { cn } from "../../lib/cn";

const STATUS_LABELS: Record<string, string> = {
    queued: "Queued",
    analyzing: "Analyzing",
    encoding: "Encoding",
    remuxing: "Remuxing",
    resuming: "Resuming",
    completed: "Completed",
    failed: "Failed",
    cancelled: "Cancelled",
    skipped: "Skipped",
    archived: "Archived",
};

const DOT_STYLES: Record<string, string> = {
    queued: "bg-helios-slate/60",
    analyzing: "bg-helios-solar",
    encoding: "bg-helios-solar",
    remuxing: "bg-helios-solar",
    resuming: "bg-helios-solar",
    completed: "bg-status-success",
    failed: "bg-status-error",
    cancelled: "bg-status-warning",
    skipped: "bg-helios-slate/60",
    archived: "bg-helios-slate/40",
};

export function statusLabel(status: string): string {
    return STATUS_LABELS[status] ?? status.charAt(0).toUpperCase() + status.slice(1);
}

/** A static coloured dot plus the status word. No pill, no border. */
export function getStatusBadge(status: string) {
    return (
        <span className="inline-flex items-center gap-2 text-sm text-helios-ink">
            <span
                aria-hidden
                className={cn("h-2 w-2 shrink-0 rounded-full", DOT_STYLES[status] ?? DOT_STYLES.queued)}
            />
            {statusLabel(status)}
        </span>
    );
}
