import { cn } from "../../lib/cn";

export function getStatusBadge(status: string) {
    const styles: Record<string, string> = {
        queued: "bg-helios-slate/10 text-helios-slate border-helios-slate/20",
        analyzing: "bg-blue-500/10 text-blue-500 border-blue-500/20",
        encoding: "bg-helios-solar/10 text-helios-solar border-helios-solar/20",
        remuxing: "bg-helios-solar/10 text-helios-solar border-helios-solar/20",
        completed: "bg-status-success/10 text-status-success border-status-success/20",
        failed: "bg-status-error/10 text-status-error border-status-error/20",
        cancelled: "bg-status-error/10 text-status-error border-status-error/20",
        skipped: "bg-gray-500/10 text-gray-500 border-gray-500/20",
        archived: "bg-zinc-500/10 text-zinc-400 border-zinc-500/20",
        resuming: "bg-helios-solar/10 text-helios-solar border-helios-solar/20",
    };

    return (
        <span
            className={cn(
                "px-2.5 py-1 rounded-md text-xs font-medium border capitalize",
                styles[status] || styles.queued,
            )}
        >
            {status}
        </span>
    );
}
