import type { ReactNode } from "react";
import clsx from "clsx";

export { RangeControl, LabeledInput, LabeledSelect, ToggleSwitch, ToggleRow } from "../ui/FormControls";

interface SectionHeaderProps {
    title: string;
    body?: string;
}

/** Sub-section header used within a setup step: a short heading and one line. */
export function SectionHeader({ title, body }: SectionHeaderProps) {
    return (
        <div>
            <h3 className="text-sm font-semibold text-helios-ink">{title}</h3>
            {body && <p className="mt-1 text-[13px] leading-relaxed text-helios-slate">{body}</p>}
        </div>
    );
}

interface StepHeaderProps {
    title: string;
    subtitle: ReactNode;
    className?: string;
}

/** Top-of-step title used by every setup wizard step (h2 + one line). */
export function StepHeader({ title, subtitle, className = "space-y-1" }: StepHeaderProps) {
    return (
        <div className={className}>
            <h2 className="text-xl font-semibold text-helios-ink">{title}</h2>
            <p className="text-sm leading-relaxed text-helios-slate">{subtitle}</p>
        </div>
    );
}

interface SegmentedControlProps<T extends string> {
    label: string;
    value: T;
    options: Array<{ value: T; label: string; description?: string }>;
    onChange: (value: T) => void;
}

/** A compact row of mutually exclusive choices; the chosen option's
 *  description is shown once underneath. */
export function SegmentedControl<T extends string>({ label, value, options, onChange }: SegmentedControlProps<T>) {
    const selected = options.find((option) => option.value === value);
    return (
        <div className="space-y-2">
            <h3 className="text-sm font-semibold text-helios-ink">{label}</h3>
            <div role="group" aria-label={label} className="inline-flex flex-wrap rounded-md border border-helios-line/30 p-0.5">
                {options.map((option) => {
                    const active = option.value === value;
                    return (
                        <button
                            key={option.value}
                            type="button"
                            aria-pressed={active}
                            onClick={() => onChange(option.value)}
                            className={clsx(
                                "rounded px-3 py-1.5 text-sm transition-colors",
                                active
                                    ? "bg-helios-surface-soft font-medium text-helios-ink"
                                    : "text-helios-slate hover:text-helios-ink"
                            )}
                        >
                            {option.label}
                        </button>
                    );
                })}
            </div>
            {selected?.description && (
                <p className="text-[13px] text-helios-slate">{selected.description}</p>
            )}
        </div>
    );
}

interface ReviewListProps {
    title: string;
    rows: Array<[string, ReactNode]>;
}

/** One quiet group of label/value rows for the review step. */
export function ReviewList({ title, rows }: ReviewListProps) {
    return (
        <section className="space-y-2">
            <h3 className="text-sm font-semibold text-helios-ink">{title}</h3>
            <dl className="grid grid-cols-[minmax(9rem,auto)_1fr] gap-x-6 gap-y-1.5">
                {rows.map(([label, value]) => (
                    <div key={label} className="contents">
                        <dt className="text-[13px] text-helios-slate">{label}</dt>
                        <dd className="min-w-0 break-words text-sm text-helios-ink">{value}</dd>
                    </div>
                ))}
            </dl>
        </section>
    );
}

interface NoticeProps {
    tone: "warning" | "info" | "error";
    icon: ReactNode;
    children: ReactNode;
    role?: "status" | "alert" | "note";
}

/** A small inline notice: neutral text, only the icon carries colour. */
export function Notice({ tone, icon, children, role }: NoticeProps) {
    return (
        <div
            role={role}
            className={clsx(
                "flex items-start gap-2 rounded-md border px-3 py-2.5 text-sm text-helios-ink",
                tone === "warning" && "border-status-warning/30 bg-status-warning/10",
                tone === "error" && "border-status-error/30 bg-status-error/10",
                tone === "info" && "border-helios-line/30 bg-helios-surface-soft"
            )}
        >
            <span
                aria-hidden
                className={clsx(
                    "mt-0.5 shrink-0",
                    tone === "warning" && "text-status-warning",
                    tone === "error" && "text-status-error",
                    tone === "info" && "text-helios-slate"
                )}
            >
                {icon}
            </span>
            <div className="min-w-0 leading-relaxed">{children}</div>
        </div>
    );
}
