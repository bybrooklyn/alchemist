import type { LucideIcon } from "lucide-react";
import { cn } from "../../lib/cn";

interface EmptyStateProps {
    icon: LucideIcon;
    title: string;
    detail?: string;
    className?: string;
}

export default function EmptyState({ icon: Icon, title, detail, className }: EmptyStateProps) {
    return (
        <div className={cn("flex flex-col items-center justify-center gap-2 p-10 text-center", className)}>
            <Icon size={24} aria-hidden className="text-helios-slate" />
            <p className="text-sm font-medium text-helios-ink">{title}</p>
            {detail && <p className="max-w-xs text-sm text-helios-slate">{detail}</p>}
        </div>
    );
}
