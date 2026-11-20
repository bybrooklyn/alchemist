import { useEffect, useRef, useState } from "react";
import { motion, AnimatePresence, MotionConfig } from "framer-motion";
import { X } from "lucide-react";
import { useSharedStats } from "../lib/statsStore";

function focusables(root: HTMLElement): HTMLElement[] {
    const selector = [
        "a[href]",
        "button:not([disabled])",
        "input:not([disabled])",
        "select:not([disabled])",
        "textarea:not([disabled])",
        "[tabindex]:not([tabindex='-1'])",
    ].join(",");

    return Array.from(root.querySelectorAll<HTMLElement>(selector));
}

export default function SystemStatus() {
    const { stats, error } = useSharedStats();
    const [isExpanded, setIsExpanded] = useState(false);
    const modalRef = useRef<HTMLDivElement | null>(null);
    const closeRef = useRef<HTMLButtonElement | null>(null);
    const lastFocusedRef = useRef<HTMLElement | null>(null);

    useEffect(() => {
        if (!isExpanded) {
            return;
        }

        lastFocusedRef.current = document.activeElement as HTMLElement | null;
        closeRef.current?.focus();

        const onKeyDown = (event: KeyboardEvent) => {
            if (event.key === "Escape") {
                event.preventDefault();
                setIsExpanded(false);
                return;
            }
            if (event.key !== "Tab") {
                return;
            }

            const root = modalRef.current;
            if (!root) {
                return;
            }

            const list = focusables(root);
            if (list.length === 0) {
                return;
            }

            const first = list[0];
            const last = list[list.length - 1];
            const current = document.activeElement as HTMLElement | null;

            if (event.shiftKey && current === first) {
                event.preventDefault();
                last.focus();
            } else if (!event.shiftKey && current === last) {
                event.preventDefault();
                first.focus();
            }
        };

        document.addEventListener("keydown", onKeyDown);
        return () => {
            document.removeEventListener("keydown", onKeyDown);
            lastFocusedRef.current?.focus();
        };
    }, [isExpanded]);

    if (!stats) {
        return (
            <div className="mb-2 flex items-center justify-between" aria-live="polite">
                <span className="text-[13px] text-helios-slate">
                    {error ? "Status unavailable" : "Loading…"}
                </span>
                {error && <span className="h-2 w-2 rounded-full bg-status-error" aria-hidden></span>}
            </div>
        );
    }

    const isActive = stats.active > 0;
    const isFull = stats.active >= stats.concurrent_limit;
    const percentage = Math.min((stats.active / stats.concurrent_limit) * 100, 100);

    return (
        <MotionConfig reducedMotion="user">
            <div
                onClick={() => setIsExpanded(true)}
                className="group flex cursor-pointer flex-col gap-2 rounded-md px-3 py-3 transition-colors hover:bg-helios-surface-soft"
            >
                <div className="flex items-baseline justify-between">
                    <span className="text-[13px] text-helios-slate transition-colors group-hover:text-helios-ink">Encoding now</span>
                    <span className="font-mono text-[13px] text-helios-ink">
                        {stats.active}
                        <span className="text-helios-slate"> / {stats.concurrent_limit}</span>
                    </span>
                </div>

                <div className="h-1 w-full overflow-hidden rounded-full bg-helios-line/30">
                    <div
                        className={`h-full rounded-full transition-[width] duration-500 ${isFull ? "bg-status-warning" : "bg-helios-solar"}`}
                        style={{ width: `${percentage}%` }}
                    />
                </div>
            </div>

            <AnimatePresence>
                {isExpanded && (
                    <motion.div
                        initial={{ opacity: 0 }}
                        animate={{ opacity: 1 }}
                        exit={{ opacity: 0 }}
                        transition={{ duration: 0.18 }}
                        onClick={() => setIsExpanded(false)}
                        className="fixed inset-0 z-50 flex items-center justify-center bg-black/60 backdrop-blur-sm p-4"
                    >
                        <motion.div
                            ref={modalRef}
                            role="dialog"
                            aria-modal="true"
                            aria-labelledby="system-status-title"
                            initial={{ opacity: 0, scale: 0.96, y: 8 }}
                            animate={{ opacity: 1, scale: 1, y: 0 }}
                            exit={{ opacity: 0, scale: 0.96, y: 8 }}
                            transition={{ duration: 0.18, ease: [0.22, 1, 0.36, 1] }}
                            className="w-full max-w-sm overflow-hidden rounded-lg border border-helios-line/30 bg-helios-surface shadow-2xl outline-none"
                            onClick={(e) => e.stopPropagation()}
                            tabIndex={-1}
                        >
                            <div className="flex items-start justify-between gap-4 px-6 pb-4 pt-5">
                                <div>
                                    <h2 id="system-status-title" className="text-lg font-semibold text-helios-ink">System status</h2>
                                    <p className="mt-0.5 text-sm text-helios-slate">
                                        {isActive ? "Encoding" : "Nothing encoding right now"}
                                    </p>
                                </div>
                                <button
                                    ref={closeRef}
                                    onClick={() => setIsExpanded(false)}
                                    className="rounded-md p-2 text-helios-slate transition-colors hover:bg-helios-surface-soft hover:text-helios-ink"
                                    aria-label="Close system status dialog"
                                >
                                    <X size={18} />
                                </button>
                            </div>

                            <dl className="grid grid-cols-[1fr_auto] gap-x-6 gap-y-2 px-6 pb-6 text-sm">
                                <dt className="text-helios-slate">Encoding now</dt>
                                <dd className="font-mono text-helios-ink">{stats.active} of {stats.concurrent_limit}</dd>
                                <dt className="text-helios-slate">Completed</dt>
                                <dd className="font-mono text-helios-ink">{stats.completed}</dd>
                                <dt className="text-helios-slate">Failed</dt>
                                <dd className={`font-mono ${stats.failed > 0 ? "text-status-error" : "text-helios-ink"}`}>{stats.failed}</dd>
                                <dt className="text-helios-slate">All jobs</dt>
                                <dd className="font-mono text-helios-ink">{stats.total}</dd>
                            </dl>
                        </motion.div>
                    </motion.div>
                )}
            </AnimatePresence>
        </MotionConfig>
    );
}
