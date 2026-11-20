import { Search, RefreshCw, ArrowDown, ArrowUp, X } from "lucide-react";
import type { ReactNode, RefObject } from "react";
import type React from "react";
import type { TabType, SortField } from "./types";
import { SORT_OPTIONS } from "./types";
import { cn } from "../../lib/cn";

const TABS: Array<{ value: TabType; label: string }> = [
    { value: "all", label: "All" },
    { value: "active", label: "Active" },
    { value: "queued", label: "Queued" },
    { value: "completed", label: "Completed" },
    { value: "failed", label: "Failed" },
    { value: "skipped", label: "Skipped" },
    { value: "archived", label: "Archived" },
];

const numberFormat = new Intl.NumberFormat();

interface JobsToolbarProps {
    activeTab: TabType;
    setActiveTab: (tab: TabType) => void;
    setPage: (page: number) => void;
    /** Whole-library counts per tab. Tabs without a known count show none. */
    tabCounts: Partial<Record<TabType, number>>;
    searchInput: string;
    setSearchInput: (s: string) => void;
    searchInputRef: RefObject<HTMLInputElement | null>;
    sortBy: SortField;
    setSortBy: (s: SortField) => void;
    sortDesc: boolean;
    setSortDesc: (fn: boolean | ((prev: boolean) => boolean)) => void;
    refreshing: boolean;
    fetchJobs: () => Promise<void>;
    viewsMenu: ReactNode;
    reasonCode?: string | null;
    onClearReasonCode?: () => void;
    failureCode?: string | null;
    onClearFailureCode?: () => void;
}

function FilterChip({ label, value, onClear, clearLabel }: {
    label: string;
    value: string;
    onClear?: () => void;
    clearLabel: string;
}) {
    return (
        <span className="inline-flex items-center gap-1.5 rounded-md border border-helios-line/30 py-1 pl-2.5 pr-1 text-[13px] text-helios-ink">
            <span className="text-helios-slate">{label}</span>
            <span className="font-mono">{value}</span>
            {onClear && (
                <button
                    type="button"
                    onClick={onClear}
                    className="inline-flex h-5 w-5 items-center justify-center rounded text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                    aria-label={clearLabel}
                >
                    <X size={12} />
                </button>
            )}
        </span>
    );
}

export function JobsToolbar({
    activeTab, setActiveTab, setPage, tabCounts,
    searchInput, setSearchInput, searchInputRef,
    sortBy, setSortBy, sortDesc, setSortDesc,
    refreshing, fetchJobs, viewsMenu,
    reasonCode, onClearReasonCode, failureCode, onClearFailureCode,
}: JobsToolbarProps) {
    return (
        <div className="space-y-4">
            <div className="overflow-x-auto overflow-y-hidden border-b border-helios-line/30">
                <div className="flex gap-1" role="group" aria-label="Filter by status">
                    {TABS.map((tab) => {
                        const active = activeTab === tab.value;
                        const count = tabCounts[tab.value];
                        return (
                            <button
                                key={tab.value}
                                type="button"
                                aria-pressed={active}
                                onClick={() => { setActiveTab(tab.value); setPage(1); }}
                                className={cn(
                                    "flex shrink-0 items-center gap-2 border-b-2 px-3 pb-2.5 pt-1 text-sm transition-colors",
                                    active
                                        ? "border-helios-solar font-medium text-helios-ink"
                                        : "border-transparent text-helios-slate hover:text-helios-ink"
                                )}
                            >
                                <span>{tab.label}</span>
                                {count !== undefined && (
                                    <span
                                        aria-hidden
                                        className={cn("font-mono text-[13px] tabular-nums", active ? "text-helios-ink" : "text-helios-slate")}
                                    >
                                        {numberFormat.format(count)}
                                    </span>
                                )}
                            </button>
                        );
                    })}
                </div>
            </div>

            <div className="flex flex-wrap items-center gap-2">
                <div className="relative min-w-[12rem] flex-1 sm:max-w-sm">
                    <Search className="pointer-events-none absolute left-3 top-1/2 -translate-y-1/2 text-helios-slate" size={14} />
                    <input
                        ref={searchInputRef as React.RefObject<HTMLInputElement>}
                        type="search"
                        placeholder="Search files or explanations..."
                        aria-label="Search jobs"
                        value={searchInput}
                        onChange={(e) => {
                            // A new query starts at page 1 (P2-60): staying on
                            // page N with fewer hits renders a phantom empty state.
                            setSearchInput(e.target.value);
                            setPage(1);
                        }}
                        className="h-9 w-full rounded-md border border-helios-line/30 bg-transparent pl-9 pr-3 text-sm text-helios-ink outline-none placeholder:text-helios-slate focus:border-helios-solar"
                    />
                </div>
                <div className="flex items-center gap-1">
                    <select
                        value={sortBy}
                        aria-label="Sort by"
                        onChange={(e) => {
                            setSortBy(e.target.value as SortField);
                            setPage(1);
                        }}
                        className="h-9 rounded-md border border-helios-line/30 bg-helios-main px-2.5 text-sm text-helios-ink outline-none focus:border-helios-solar"
                    >
                        {SORT_OPTIONS.map((option) => (
                            <option key={option.value} value={option.value}>
                                {option.label}
                            </option>
                        ))}
                    </select>
                    <button
                        type="button"
                        onClick={() => {
                            setSortDesc((current) => !current);
                            setPage(1);
                        }}
                        className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md border border-helios-line/30 text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                        title={sortDesc ? "Sort descending" : "Sort ascending"}
                        aria-label={sortDesc ? "Sort descending" : "Sort ascending"}
                    >
                        {sortDesc ? <ArrowDown size={16} /> : <ArrowUp size={16} />}
                    </button>
                </div>
                <div className="ml-auto flex items-center gap-1">
                    {viewsMenu}
                    <button
                        type="button"
                        onClick={() => void fetchJobs()}
                        className="flex h-9 w-9 shrink-0 items-center justify-center rounded-md text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                        title="Refresh jobs"
                        aria-label="Refresh jobs"
                    >
                        <RefreshCw size={16} className={refreshing ? "animate-spin" : undefined} />
                    </button>
                </div>
            </div>

            {(reasonCode || failureCode) && (
                <div className="flex flex-wrap items-center gap-2">
                    {reasonCode && (
                        <FilterChip
                            label="Skip reason"
                            value={reasonCode}
                            onClear={onClearReasonCode}
                            clearLabel="Clear skip-reason filter"
                        />
                    )}
                    {failureCode && (
                        <FilterChip
                            label="Failure code"
                            value={failureCode}
                            onClear={onClearFailureCode}
                            clearLabel="Clear failure-code filter"
                        />
                    )}
                </div>
            )}
        </div>
    );
}
