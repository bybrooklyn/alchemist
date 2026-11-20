import { useEffect, useRef, useState } from "react";
import { Check, ChevronDown, X } from "lucide-react";
import type { SavedJobView } from "./types";
import { cn } from "../../lib/cn";

interface JobViewsMenuProps {
    builtInViews: SavedJobView[];
    savedViews: SavedJobView[];
    activeViewId: string | null;
    onApply: (view: SavedJobView) => void;
    onDelete: (id: string) => void;
    onSaveCurrent: () => void;
}

/** Saved views live behind one button so they don't compete with the
 *  status tabs. */
export function JobViewsMenu({
    builtInViews,
    savedViews,
    activeViewId,
    onApply,
    onDelete,
    onSaveCurrent,
}: JobViewsMenuProps) {
    const [open, setOpen] = useState(false);
    const containerRef = useRef<HTMLDivElement | null>(null);
    const activeView = [...builtInViews, ...savedViews].find((view) => view.id === activeViewId);

    useEffect(() => {
        if (!open) return;
        const handlePointer = (event: MouseEvent) => {
            if (containerRef.current && !containerRef.current.contains(event.target as Node)) {
                setOpen(false);
            }
        };
        const handleKey = (event: KeyboardEvent) => {
            if (event.key === "Escape") {
                setOpen(false);
            }
        };
        document.addEventListener("mousedown", handlePointer);
        document.addEventListener("keydown", handleKey);
        return () => {
            document.removeEventListener("mousedown", handlePointer);
            document.removeEventListener("keydown", handleKey);
        };
    }, [open]);

    const renderView = (view: SavedJobView, deletable: boolean) => (
        <div key={view.id} className="group flex items-center">
            <button
                type="button"
                role="menuitem"
                onClick={() => {
                    onApply(view);
                    setOpen(false);
                }}
                className="flex min-w-0 flex-1 items-center gap-2 px-3 py-2 text-left text-sm text-helios-ink hover:bg-helios-surface-soft"
            >
                <Check
                    size={14}
                    aria-hidden
                    className={cn("shrink-0 text-helios-solar", activeViewId === view.id ? "opacity-100" : "opacity-0")}
                />
                <span className="truncate">{view.label}</span>
            </button>
            {deletable && (
                <button
                    type="button"
                    onClick={() => onDelete(view.id)}
                    className="mr-1 rounded p-1.5 text-helios-slate hover:bg-helios-surface-soft hover:text-status-error"
                    title="Delete view"
                    aria-label={`Delete ${view.label}`}
                >
                    <X size={14} />
                </button>
            )}
        </div>
    );

    return (
        <div ref={containerRef} className="relative">
            <button
                type="button"
                onClick={() => setOpen((value) => !value)}
                aria-haspopup="menu"
                aria-expanded={open}
                className="inline-flex h-9 max-w-[14rem] items-center gap-1.5 rounded-md border border-helios-line/30 px-3 text-sm text-helios-ink hover:bg-helios-surface-soft"
            >
                <span className="truncate">{activeView ? activeView.label : "Views"}</span>
                <ChevronDown size={14} className="shrink-0 text-helios-slate" />
            </button>
            {open && (
                <div
                    role="menu"
                    aria-label="Saved views"
                    className="absolute right-0 z-30 mt-1 w-64 overflow-hidden rounded-md border border-helios-line/30 bg-helios-surface py-1 shadow-lg"
                >
                    {builtInViews.map((view) => renderView(view, false))}
                    {savedViews.length > 0 && <div className="my-1 border-t border-helios-line/20" />}
                    {savedViews.map((view) => renderView(view, true))}
                    <div className="my-1 border-t border-helios-line/20" />
                    <button
                        type="button"
                        role="menuitem"
                        onClick={() => {
                            setOpen(false);
                            onSaveCurrent();
                        }}
                        className="block w-full px-3 py-2 pl-9 text-left text-sm text-helios-ink hover:bg-helios-surface-soft"
                    >
                        Save current view…
                    </button>
                </div>
            )}
        </div>
    );
}
