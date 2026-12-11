import { useState, useEffect, useCallback, useRef } from "react";
import { RefreshCw, Trash2, Ban, Plus, X } from "lucide-react";
import { useSharedStats } from "../lib/statsStore";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { useDebouncedValue } from "../lib/useDebouncedValue";
import { uniqueId } from "../lib/uniqueId";
import { showToast } from "../lib/toast";
import ConfirmDialog from "./ui/ConfirmDialog";
import Modal from "./ui/Modal";
import { withErrorBoundary } from "./ErrorBoundary";
import type { Job, TabType, SortField, CountMessageResponse, SavedJobView } from "./jobs/types";
import { formatJobActionError, isJobActive } from "./jobs/types";
import { useJobSSE } from "./jobs/useJobSSE";
import { JobsToolbar } from "./jobs/JobsToolbar";
import { JobsTable } from "./jobs/JobsTable";
import { JobDetailModal } from "./jobs/JobDetailModal";
import { EnqueuePathDialog } from "./jobs/EnqueuePathDialog";
import { SaveViewDialog } from "./jobs/SaveViewDialog";
import { JobViewsMenu } from "./jobs/JobViewsMenu";
import { getStatusBadge } from "./jobs/jobStatusBadge";
import { useJobDetailController } from "./jobs/useJobDetailController";

const BUILT_IN_JOB_VIEWS: SavedJobView[] = [
    {
        id: "builtin-recent-failures",
        label: "Recent failures",
        activeTab: "failed",
        sortBy: "updated_at",
        sortDesc: true,
    },
    {
        id: "builtin-queued",
        label: "Queue, oldest first",
        activeTab: "queued",
        sortBy: "created_at",
        sortDesc: false,
    },
    {
        id: "builtin-recent-completions",
        label: "Recent completions",
        activeTab: "completed",
        sortBy: "updated_at",
        sortDesc: true,
    },
];

const TAB_TYPES: TabType[] = ["all", "active", "queued", "completed", "failed", "skipped", "archived"];
const SORT_FIELDS: SortField[] = ["updated_at", "created_at", "input_path", "size"];
// /api/jobs/table has no total-count field, so pagination relies on this
// heuristic: a full page might mean there's more, or might mean the next
// page happens to be exactly empty. Accepted tradeoff — see the Next button.
const JOBS_PAGE_LIMIT = 50;

function isTabType(value: unknown): value is TabType {
    return typeof value === "string" && TAB_TYPES.includes(value as TabType);
}

function isSortField(value: unknown): value is SortField {
    return typeof value === "string" && SORT_FIELDS.includes(value as SortField);
}

function normalizeSavedJobView(candidate: unknown): SavedJobView | null {
    if (!candidate || typeof candidate !== "object") {
        return null;
    }

    const view = candidate as Partial<Record<keyof SavedJobView, unknown>>;
    const id = typeof view.id === "string" ? view.id.trim() : "";
    const label = typeof view.label === "string" ? view.label.trim() : "";
    if (!id || !label || BUILT_IN_JOB_VIEWS.some((builtin) => builtin.id === id)) {
        return null;
    }
    if (!isTabType(view.activeTab) || !isSortField(view.sortBy) || typeof view.sortDesc !== "boolean") {
        return null;
    }

    const search = typeof view.search === "string" && view.search.trim() ? view.search.trim() : undefined;
    return {
        id,
        label,
        activeTab: view.activeTab,
        sortBy: view.sortBy,
        sortDesc: view.sortDesc,
        search,
    };
}

function parseSavedJobViews(raw: string): SavedJobView[] {
    const parsed = JSON.parse(raw) as unknown;
    if (!Array.isArray(parsed)) {
        return [];
    }
    return parsed
        .map(normalizeSavedJobView)
        .filter((view): view is SavedJobView => view !== null);
}

function viewMatchesCurrentState(
    view: SavedJobView,
    activeTab: TabType,
    sortBy: SortField,
    sortDesc: boolean,
    searchInput: string,
) {
    return (
        view.activeTab === activeTab &&
        view.sortBy === sortBy &&
        view.sortDesc === sortDesc &&
        (view.search ?? "") === searchInput.trim()
    );
}

function isEditableTarget(target: EventTarget | null): boolean {
    if (!(target instanceof HTMLElement)) {
        return false;
    }

    if (target.isContentEditable) {
        return true;
    }

    return ["INPUT", "TEXTAREA", "SELECT"].includes(target.tagName);
}

function JobManager() {
    const [jobs, setJobs] = useState<Job[]>([]);
    const [loading, setLoading] = useState(true);
    const [selected, setSelected] = useState<Set<number>>(new Set());
    const [selectionAnchor, setSelectionAnchor] = useState<number | null>(null);
    const [activeTab, setActiveTab] = useState<TabType>("all");
    const [searchInput, setSearchInput] = useState("");
    const debouncedSearch = useDebouncedValue(searchInput, 350);
    const [page, setPage] = useState(1);
    const [sortBy, setSortBy] = useState<SortField>("updated_at");
    const [sortDesc, setSortDesc] = useState(true);
    const [refreshing, setRefreshing] = useState(false);
    const [savedViews, setSavedViews] = useState<SavedJobView[]>([]);
    const [activeViewId, setActiveViewId] = useState<string | null>(null);
    const [actionError, setActionError] = useState<string | null>(null);
    const [shortcutsOpen, setShortcutsOpen] = useState(false);
    const [reasonCode, setReasonCode] = useState<string | null>(() => {
        if (typeof window === "undefined") return null;
        const value = new URLSearchParams(window.location.search).get("reason_code");
        return value && value.length > 0 ? value : null;
    });
    const [failureCode, setFailureCode] = useState<string | null>(() => {
        if (typeof window === "undefined") return null;
        const value = new URLSearchParams(window.location.search).get("failure_code");
        return value && value.length > 0 ? value : null;
    });

    const clearReasonCode = useCallback(() => {
        setReasonCode(null);
        if (typeof window === "undefined") return;
        const params = new URLSearchParams(window.location.search);
        params.delete("reason_code");
        const next = params.toString();
        window.history.replaceState(
            null,
            "",
            next.length > 0 ? `${window.location.pathname}?${next}` : window.location.pathname,
        );
    }, []);

    const clearFailureCode = useCallback(() => {
        setFailureCode(null);
        if (typeof window === "undefined") return;
        const params = new URLSearchParams(window.location.search);
        params.delete("failure_code");
        const next = params.toString();
        window.history.replaceState(
            null,
            "",
            next.length > 0 ? `${window.location.pathname}?${next}` : window.location.pathname,
        );
    }, []);

    useEffect(() => {
        const loadSavedViews = async () => {
            try {
                const pref = await apiJson<{ value: string }>("/api/settings/preferences/saved_job_views");
                if (pref.value) {
                    setSavedViews(parseSavedJobViews(pref.value));
                }
            } catch (error) {
                if (isApiError(error) && error.status === 404) {
                    return;
                }
                showToast({ kind: "error", title: "Jobs", message: "Saved job views could not be loaded" });
            }
        };
        void loadSavedViews();
    }, []);

    useEffect(() => {
        if (!activeViewId) {
            return;
        }

        const activeView = [...BUILT_IN_JOB_VIEWS, ...savedViews].find((view) => view.id === activeViewId);
        if (!activeView || !viewMatchesCurrentState(activeView, activeTab, sortBy, sortDesc, searchInput)) {
            setActiveViewId(null);
        }
    }, [activeTab, activeViewId, savedViews, searchInput, sortBy, sortDesc]);

    const persistSavedViews = async (views: SavedJobView[]) => {
        await apiAction("/api/settings/preferences", {
            method: "POST",
            body: JSON.stringify({
                key: "saved_job_views",
                value: JSON.stringify(views),
            }),
        });
    };

    const applyView = (view: SavedJobView) => {
        setActiveTab(view.activeTab);
        setSortBy(view.sortBy);
        setSortDesc(view.sortDesc);
        setSearchInput(view.search ?? "");
        setActiveViewId(view.id);
        setPage(1);
    };

    const saveCurrentView = async (label: string): Promise<boolean> => {
        const trimmedLabel = label.trim();
        if (!trimmedLabel) {
            showToast({ kind: "error", title: "Jobs", message: "View name is required" });
            return false;
        }

        const previousViews = savedViews;
        const previousActiveViewId = activeViewId;
        const newView: SavedJobView = {
            id: uniqueId("custom"),
            label: trimmedLabel,
            activeTab,
            sortBy,
            sortDesc,
            search: searchInput.trim() || undefined,
        };
        const nextViews = [...savedViews, newView];
        setSavedViews(nextViews);
        setActiveViewId(newView.id);

        try {
            await persistSavedViews(nextViews);
            return true;
        } catch (e) {
            setSavedViews(previousViews);
            setActiveViewId(previousActiveViewId);
            showToast({ kind: "error", title: "Jobs", message: "Failed to save view" });
            return false;
        }
    };

    const deleteView = async (id: string) => {
        const previousViews = savedViews;
        const previousActiveViewId = activeViewId;
        const nextViews = savedViews.filter(v => v.id !== id);
        setSavedViews(nextViews);
        if (activeViewId === id) setActiveViewId(null);

        try {
            await persistSavedViews(nextViews);
        } catch (e) {
            setSavedViews(previousViews);
            setActiveViewId(previousActiveViewId);
            showToast({ kind: "error", title: "Jobs", message: "Failed to delete view" });
        }
    };
    const [menuJobId, setMenuJobId] = useState<number | null>(null);
    const [menuPosition, setMenuPosition] = useState<{ x: number; y: number } | null>(null);
    const [enqueueDialogOpen, setEnqueueDialogOpen] = useState(false);
    const [enqueuePath, setEnqueuePath] = useState("");
    const [enqueueSubmitting, setEnqueueSubmitting] = useState(false);
    const [saveViewOpen, setSaveViewOpen] = useState(false);
    const [saveViewName, setSaveViewName] = useState("");
    const [saveViewSubmitting, setSaveViewSubmitting] = useState(false);

    const handleSaveViewSubmit = async () => {
        setSaveViewSubmitting(true);
        try {
            const saved = await saveCurrentView(saveViewName);
            if (saved) {
                setSaveViewOpen(false);
                setSaveViewName("");
            }
        } catch {
            showToast({ kind: "error", title: "Jobs", message: "Failed to save view" });
        } finally {
            setSaveViewSubmitting(false);
        }
    };
    const menuRef = useRef<HTMLDivElement | null>(null);
    const searchInputRef = useRef<HTMLInputElement | null>(null);
    const encodeStartTimes = useRef<Map<number, number>>(new Map());
    const focusedJobIdRef = useRef<number | null>(null);
    const refreshFocusedJobRef = useRef<() => Promise<void>>(async () => undefined);
    const [tick, setTick] = useState(0);

    useEffect(() => {
        const id = window.setInterval(() => setTick(t => t + 1), 30_000);
        return () => window.clearInterval(id);
    }, []);

    const getStatusFilter = (tab: TabType) => {
        switch (tab) {
            case "active": return ["analyzing", "encoding", "remuxing", "resuming"];
            case "queued": return ["queued"];
            case "completed": return ["completed"];
            case "failed": return ["failed", "cancelled"];
            case "skipped": return ["skipped"];
            default: return [];
        }
    };

    const fetchSeqRef = useRef(0);
    const refreshSeqRef = useRef(0);
    const fetchJobs = useCallback(async (silent = false) => {
        const seq = ++fetchSeqRef.current;
        if (!silent) {
            refreshSeqRef.current = seq;
            setRefreshing(true);
        }
        try {
            const params = new URLSearchParams({
                limit: String(JOBS_PAGE_LIMIT),
                page: page.toString(),
                sort: sortBy,
                sort_desc: String(sortDesc),
                archived: String(activeTab === "archived"),
            });
            params.set("sort_by", sortBy);

            const statusFilter = getStatusFilter(activeTab);
            if (statusFilter.length > 0) {
                params.set("status", statusFilter.join(","));
            }
            if (debouncedSearch) {
                params.set("search", debouncedSearch);
            }
            if (reasonCode) {
                params.set("reason_code", reasonCode);
            }
            if (failureCode) {
                params.set("failure_code", failureCode);
            }

            const data = await apiJson<Job[]>(`/api/jobs/table?${params}`);
            if (seq !== fetchSeqRef.current) {
                return;
            }
            setJobs(data);
            // Prune selection to visible rows (P2-59): after a delete,
            // clear-completed, or external archive, dead IDs would otherwise
            // ride along into the next batch and fail the whole batch with
            // 409 BATCH_ACTION_CONFLICT.
            const visibleIds = new Set(data.map((job) => job.id));
            setSelected((prev) => {
                if ([...prev].every((id) => visibleIds.has(id))) {
                    return prev;
                }
                return new Set([...prev].filter((id) => visibleIds.has(id)));
            });
            setActionError(null);
            // A mutation may have emptied this page (UX-17): step back so
            // the user never sits on a "Showing 0 jobs" page. The page
            // effect refetches after the state update.
            if (data.length === 0 && page > 1) {
                setPage(page - 1);
            }
        } catch (e) {
            if (seq !== fetchSeqRef.current) {
                return;
            }
            const message = isApiError(e) ? e.message : "Failed to fetch jobs";
            setActionError(message);
            if (!silent) {
                showToast({ kind: "error", title: "Jobs", message });
            }
        } finally {
            setLoading(false);
            if (!silent && refreshSeqRef.current === seq) {
                setRefreshing(false);
            }
        }
    }, [activeTab, debouncedSearch, page, sortBy, sortDesc, reasonCode, failureCode]);

    const fetchJobsRef = useRef<() => Promise<void>>(async () => undefined);
    // The refresh after a job action runs once the action's request returns.
    // By then the user may have changed tab, sort, page or search; a fetch
    // for the view captured when the action started would be the newest
    // request, pass the sequence guard and replace the current rows.
    const latestFetchJobsRef = useRef(fetchJobs);

    useEffect(() => {
        latestFetchJobsRef.current = fetchJobs;
        fetchJobsRef.current = async () => {
            await fetchJobs(true);
        };
    }, [fetchJobs]);

    useEffect(() => {
        void fetchJobs(false);
    }, [fetchJobs]);

    // Selection only ever refers to the loaded page. Clear it whenever the
    // query shape changes so batch actions can never target rows that are no
    // longer visible.
    useEffect(() => {
        setSelected(new Set());
        setSelectionAnchor(null);
    }, [activeTab, sortBy, sortDesc, page, debouncedSearch, reasonCode, failureCode]);

    useEffect(() => {
        const pollVisible = () => {
            if (document.visibilityState === "visible") {
                void fetchJobsRef.current();
            }
        };

        const interval = window.setInterval(pollVisible, 5000);
        document.addEventListener("visibilitychange", pollVisible);
        return () => {
            window.clearInterval(interval);
            document.removeEventListener("visibilitychange", pollVisible);
        };
    }, []);

    const {
        focusedJob,
        setFocusedJob,
        detailLoading,
        confirmState,
        detailDialogRef,
        openJobDetails,
        handleAction,
        handlePriority,
        openConfirm,
        setConfirmState,
        closeJobDetails,
        focusedDecision,
        focusedFailure,
        focusedJobLogs,
        shouldShowFfmpegOutput,
        completedEncodeStats,
        focusedEmptyState,
    } = useJobDetailController({
        onRefresh: async () => {
            await latestFetchJobsRef.current();
        },
    });

    useEffect(() => {
        const focusSearch = () => {
            searchInputRef.current?.focus();
            searchInputRef.current?.select();
        };

        const handleShortcut = (event: KeyboardEvent) => {
            if (event.defaultPrevented || event.metaKey || event.ctrlKey || event.altKey) {
                return;
            }

            if (shortcutsOpen) {
                if (event.key === "Escape") {
                    event.preventDefault();
                    setShortcutsOpen(false);
                }
                return;
            }

            if (confirmState || enqueueDialogOpen || focusedJob) {
                return;
            }

            if (isEditableTarget(event.target)) {
                return;
            }

            if (event.key === "/" && !event.shiftKey) {
                event.preventDefault();
                focusSearch();
                return;
            }

            if (event.key === "?" || (event.key === "/" && event.shiftKey)) {
                event.preventDefault();
                setShortcutsOpen(true);
            }
        };

        document.addEventListener("keydown", handleShortcut);
        return () => document.removeEventListener("keydown", handleShortcut);
    }, [confirmState, enqueueDialogOpen, focusedJob, shortcutsOpen]);

    useEffect(() => {
        focusedJobIdRef.current = focusedJob?.job.id ?? null;
    }, [focusedJob?.job.id]);

    useEffect(() => {
        refreshFocusedJobRef.current = async () => {
            const jobId = focusedJobIdRef.current;
            if (jobId !== null) {
                await openJobDetails(jobId);
            }
        };
    }, [openJobDetails]);

    useJobSSE({
        setJobs,
        setFocusedJob,
        fetchJobsRef,
        focusedJobIdRef,
        refreshFocusedJobRef,
        encodeStartTimes,
        // Drop rows the moment they transition out of the active tab
        // instead of leaving them visible until the throttled refetch
        // (UX-14). An empty filter list (all/archived tabs) keeps everything.
        shouldKeepRow: (status: string) => {
            const filter = getStatusFilter(activeTab);
            return filter.length === 0 || filter.includes(status);
        },
    });

    useEffect(() => {
        const encodingJobIds = new Set<number>();
        const now = Date.now();

        for (const job of jobs) {
            if (job.status !== "encoding") {
                continue;
            }

            encodingJobIds.add(job.id);
            if (!encodeStartTimes.current.has(job.id)) {
                encodeStartTimes.current.set(job.id, now);
            }
        }

        for (const jobId of Array.from(encodeStartTimes.current.keys())) {
            if (!encodingJobIds.has(jobId)) {
                encodeStartTimes.current.delete(jobId);
            }
        }
    }, [jobs]);

    useEffect(() => {
        if (!menuJobId) return;
        const handleClick = (event: MouseEvent) => {
            if (menuRef.current && !menuRef.current.contains(event.target as Node)) {
                setMenuJobId(null);
                setMenuPosition(null);
            }
        };
        document.addEventListener("mousedown", handleClick);
        return () => document.removeEventListener("mousedown", handleClick);
    }, [menuJobId]);

    const toggleSelect = (id: number, withShift = false) => {
        const anchorIndex =
            selectionAnchor === null
                ? -1
                : jobs.findIndex((j) => j.id === selectionAnchor);
        const targetIndex = jobs.findIndex((j) => j.id === id);

        if (withShift && anchorIndex !== -1 && targetIndex !== -1) {
            const [lo, hi] =
                anchorIndex < targetIndex
                    ? [anchorIndex, targetIndex]
                    : [targetIndex, anchorIndex];
            const newSet = new Set(selected);
            for (let i = lo; i <= hi; i += 1) {
                newSet.add(jobs[i].id);
            }
            setSelected(newSet);
            return;
        }

        const newSet = new Set(selected);
        if (newSet.has(id)) newSet.delete(id);
        else newSet.add(id);
        setSelected(newSet);
        setSelectionAnchor(id);
    };

    const toggleSelectAll = () => {
        if (selected.size === jobs.length && jobs.length > 0) {
            setSelected(new Set());
        } else {
            setSelected(new Set(jobs.map(j => j.id)));
        }
        setSelectionAnchor(null);
    };

    const selectedJobs = jobs.filter((job) => selected.has(job.id));
    const hasSelectedActiveJobs = selectedJobs.some(isJobActive);
    const { stats } = useSharedStats();
    // /api/stats only knows these three; the other tabs show no count rather
    // than a number that disagrees with their rows.
    // Counts describe the whole library, so hide them while a search or
    // code filter narrows the rows.
    const filtered = Boolean(debouncedSearch.trim() || reasonCode || failureCode);
    const tabCounts: Partial<Record<TabType, number>> = stats && !filtered
        ? { all: stats.total, active: stats.active, completed: stats.completed }
        : {};
    const pageStart = (page - 1) * JOBS_PAGE_LIMIT;

    const handleBatch = async (action: "cancel" | "restart" | "delete") => {
        if (selected.size === 0) return;
        setActionError(null);

        try {
            // Batch cancel reports how many jobs it actually cancelled
            // (UX-15): toast the real outcome instead of unconditional
            // success so "nothing to cancel" is visible.
            let message = `${action[0].toUpperCase()}${action.slice(1)} request sent for selected jobs.`;
            if (action === "cancel") {
                const result = await apiJson<{ count: number }>("/api/jobs/batch", {
                    method: "POST",
                    body: JSON.stringify({
                        action,
                        ids: Array.from(selected)
                    })
                });
                message = result.count === 0
                    ? "Nothing to cancel: no selected job could be cancelled."
                    : `Cancelled ${result.count} job${result.count === 1 ? "" : "s"}.`;
            } else {
                await apiAction("/api/jobs/batch", {
                    method: "POST",
                    body: JSON.stringify({
                        action,
                        ids: Array.from(selected)
                    })
                });
            }
            setSelected(new Set());
            showToast({
                kind: "success",
                title: "Jobs",
                message,
            });
            await fetchJobs();
            requestAnimationFrame(() => {
                searchInputRef.current?.focus();
            });
        } catch (e) {
            const message = formatJobActionError(e, "Batch action failed");
            setActionError(message);
            showToast({ kind: "error", title: "Jobs", message });
        }
    };

    const clearCompleted = async () => {
        setActionError(null);
        try {
            const result = await apiJson<CountMessageResponse>("/api/jobs/clear-completed", {
                method: "POST",
            });
            showToast({ kind: "success", title: "Jobs", message: result.message });
            if (activeTab === "completed" && result.count > 0) {
                showToast({
                    kind: "info",
                    title: "Jobs",
                    message: "Completed jobs archived. View them in the Archived tab.",
                });
            }
            await fetchJobs();
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to clear completed jobs";
            setActionError(message);
            showToast({ kind: "error", title: "Jobs", message });
        }
    };

    const copyInputPath = async (path: string) => {
        try {
            await navigator.clipboard.writeText(path);
            showToast({ kind: "success", title: "Jobs", message: "Input path copied" });
        } catch {
            const message = "Failed to copy input path";
            setActionError(message);
            showToast({ kind: "error", title: "Jobs", message });
        }
    };

    const handleEnqueuePath = async () => {
        setActionError(null);
        setEnqueueSubmitting(true);
        try {
            const payload = await apiJson<{ enqueued: boolean; message: string }>("/api/jobs/enqueue", {
                method: "POST",
                body: JSON.stringify({ path: enqueuePath }),
            });
            showToast({
                kind: payload.enqueued ? "success" : "info",
                title: "Jobs",
                message: payload.message,
            });
            setEnqueueDialogOpen(false);
            setEnqueuePath("");
            // New rows land on page 1 (UX-17): jump there so the enqueue
            // is visible instead of refetching a possibly distant page.
            setPage(1);
            await fetchJobs();
        } catch (error) {
            const message = isApiError(error) ? error.message : "Failed to enqueue file";
            setActionError(message);
            showToast({ kind: "error", title: "Jobs", message });
        } finally {
            setEnqueueSubmitting(false);
        }
    };

    return (
        <div className="relative space-y-5">
            <div className="flex items-center justify-between gap-4">
                <h1 className="text-xl font-semibold text-helios-ink">Jobs</h1>
                <button
                    type="button"
                    onClick={() => setEnqueueDialogOpen(true)}
                    className="inline-flex h-9 items-center gap-2 rounded-md border border-helios-line px-3 text-sm font-medium text-helios-ink hover:bg-helios-surface-soft"
                >
                    <Plus size={16} />
                    <span>Add file</span>
                </button>
            </div>

            <JobsToolbar
                activeTab={activeTab}
                setActiveTab={setActiveTab}
                setPage={setPage}
                tabCounts={tabCounts}
                searchInput={searchInput}
                setSearchInput={setSearchInput}
                searchInputRef={searchInputRef}
                sortBy={sortBy}
                setSortBy={setSortBy}
                sortDesc={sortDesc}
                setSortDesc={setSortDesc}
                refreshing={refreshing}
                fetchJobs={fetchJobs}
                viewsMenu={
                    <JobViewsMenu
                        builtInViews={BUILT_IN_JOB_VIEWS}
                        savedViews={savedViews}
                        activeViewId={activeViewId}
                        onApply={applyView}
                        onDelete={(id) => void deleteView(id)}
                        onSaveCurrent={() => {
                            setSaveViewName("");
                            setSaveViewOpen(true);
                        }}
                    />
                }
                reasonCode={reasonCode}
                onClearReasonCode={clearReasonCode}
                failureCode={failureCode}
                onClearFailureCode={clearFailureCode}
            />

            {actionError && (
                <div role="alert" aria-live="polite" className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                    {actionError}
                </div>
            )}

            {selected.size > 0 && (
                <div className="flex flex-wrap items-center gap-x-4 gap-y-2 rounded-md border border-helios-line bg-helios-surface-soft px-4 py-2">
                    <span className="text-sm font-medium text-helios-ink">
                        {selected.size} selected
                    </span>
                    {hasSelectedActiveJobs && (
                        <span className="text-[13px] text-helios-slate">
                            Cancel running jobs before restarting or deleting them.
                        </span>
                    )}
                    <div className="ml-auto flex items-center gap-1">
                        <button
                            type="button"
                            onClick={() =>
                                openConfirm({
                                    title: "Restart jobs",
                                    body: `Restart ${selected.size} selected jobs?`,
                                    confirmLabel: "Restart",
                                    onConfirm: () => handleBatch("restart"),
                                })
                            }
                            disabled={hasSelectedActiveJobs}
                            className="inline-flex h-8 items-center gap-1.5 rounded-md px-2.5 text-sm text-helios-ink hover:bg-helios-surface disabled:opacity-40 disabled:hover:bg-transparent"
                            title="Restart"
                        >
                            <RefreshCw size={14} /> Restart
                        </button>
                        <button
                            type="button"
                            onClick={() =>
                                openConfirm({
                                    title: "Cancel jobs",
                                    body: `Cancel ${selected.size} selected jobs?`,
                                    confirmLabel: "Cancel jobs",
                                    cancelLabel: "Keep them",
                                    confirmTone: "danger",
                                    onConfirm: () => handleBatch("cancel"),
                                })
                            }
                            className="inline-flex h-8 items-center gap-1.5 rounded-md px-2.5 text-sm text-helios-ink hover:bg-helios-surface"
                            title="Cancel"
                        >
                            <Ban size={14} /> Cancel
                        </button>
                        <button
                            type="button"
                            onClick={() =>
                                openConfirm({
                                    title: "Delete jobs",
                                    body: `Remove ${selected.size} selected jobs from history? Files are not touched.`,
                                    confirmLabel: "Delete",
                                    confirmTone: "danger",
                                    onConfirm: () => handleBatch("delete"),
                                })
                            }
                            disabled={hasSelectedActiveJobs}
                            className="inline-flex h-8 items-center gap-1.5 rounded-md px-2.5 text-sm text-status-error hover:bg-status-error/10 disabled:opacity-40 disabled:hover:bg-transparent"
                            title="Delete"
                        >
                            <Trash2 size={14} /> Delete
                        </button>
                        <button
                            type="button"
                            onClick={() => setSelected(new Set())}
                            className="ml-1 rounded-md p-1.5 text-helios-slate hover:bg-helios-surface hover:text-helios-ink"
                            aria-label="Clear selection"
                            title="Clear selection"
                        >
                            <X size={14} />
                        </button>
                    </div>
                </div>
            )}

            <JobsTable
                jobs={jobs}
                loading={loading}
                selected={selected}
                focusedJobId={focusedJob?.job.id ?? null}
                tick={tick}
                encodeStartTimes={encodeStartTimes}
                menuJobId={menuJobId}
                menuPosition={menuPosition}
                menuRef={menuRef}
                toggleSelect={toggleSelect}
                toggleSelectAll={toggleSelectAll}
                fetchJobDetails={openJobDetails}
                setMenuJobId={setMenuJobId}
                setMenuPosition={setMenuPosition}
                copyInputPath={copyInputPath}
                openConfirm={openConfirm}
                handleAction={handleAction}
                handlePriority={handlePriority}
                getStatusBadge={getStatusBadge}
            />

            <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex items-center gap-3 text-[13px] text-helios-slate">
                    <span className="font-mono tabular-nums">
                        {jobs.length > 0 ? `${pageStart + 1}–${pageStart + jobs.length}` : "0"}
                    </span>
                    <div className="flex items-center gap-1">
                        <button
                            type="button"
                            onClick={() => setPage((p) => Math.max(1, p - 1))}
                            disabled={page <= 1}
                            className="rounded-md border border-helios-line px-2.5 py-1 text-[13px] text-helios-ink hover:bg-helios-surface-soft disabled:opacity-40 disabled:hover:bg-transparent"
                        >
                            Previous
                        </button>
                        <button
                            type="button"
                            onClick={() => setPage((p) => p + 1)}
                            disabled={jobs.length < JOBS_PAGE_LIMIT}
                            className="rounded-md border border-helios-line px-2.5 py-1 text-[13px] text-helios-ink hover:bg-helios-surface-soft disabled:opacity-40 disabled:hover:bg-transparent"
                        >
                            Next
                        </button>
                    </div>
                </div>
                <button
                    type="button"
                    onClick={() =>
                        openConfirm({
                            title: "Clear completed jobs",
                            body: "Move every completed job to the archive? Stats are kept.",
                            confirmLabel: "Clear",
                            confirmTone: "danger",
                            onConfirm: () => clearCompleted(),
                        })
                    }
                    className="rounded-md px-2.5 py-1 text-[13px] text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                >
                    Clear completed
                </button>
            </div>

            {/* Detail Overlay */}
            <JobDetailModal
                focusedJob={focusedJob}
                detailDialogRef={detailDialogRef}
                detailLoading={detailLoading}
                onClose={closeJobDetails}
                focusedDecision={focusedDecision}
                focusedFailure={focusedFailure}
                focusedJobLogs={focusedJobLogs}
                shouldShowFfmpegOutput={shouldShowFfmpegOutput}
                completedEncodeStats={completedEncodeStats}
                focusedEmptyState={focusedEmptyState}
                openConfirm={openConfirm}
                handleAction={handleAction}
                handlePriority={handlePriority}
                getStatusBadge={getStatusBadge}
            />

            <EnqueuePathDialog
                open={enqueueDialogOpen}
                path={enqueuePath}
                submitting={enqueueSubmitting}
                onPathChange={setEnqueuePath}
                onClose={() => {
                    if (!enqueueSubmitting) {
                        setEnqueueDialogOpen(false);
                    }
                }}
                onSubmit={handleEnqueuePath}
            />

            <SaveViewDialog
                open={saveViewOpen}
                name={saveViewName}
                submitting={saveViewSubmitting}
                existingLabels={savedViews.map((view) => view.label)}
                onNameChange={setSaveViewName}
                onClose={() => {
                    if (!saveViewSubmitting) {
                        setSaveViewOpen(false);
                    }
                }}
                onSubmit={handleSaveViewSubmit}
            />

            <Modal
                open={shortcutsOpen}
                onClose={() => setShortcutsOpen(false)}
                labelledBy="jobs-shortcuts-title"
                maxWidth="max-w-sm"
                panelClassName="p-6"
                zIndexBase={210}
            >
                <div className="flex items-start justify-between gap-4">
                    <div>
                        <h2 id="jobs-shortcuts-title" className="text-lg font-semibold text-helios-ink">
                            Keyboard shortcuts
                        </h2>
                    </div>
                    <button
                        type="button"
                        onClick={() => setShortcutsOpen(false)}
                        className="rounded-lg p-2 text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                        aria-label="Close shortcuts"
                    >
                        <X size={16} />
                    </button>
                </div>
                <div className="mt-5 space-y-3 text-sm">
                    <div className="flex items-center justify-between gap-4">
                        <span className="text-helios-slate">Focus search</span>
                        <kbd className="rounded-md border border-helios-line bg-helios-surface-soft px-2 py-1 font-mono text-xs text-helios-ink">/</kbd>
                    </div>
                    <div className="flex items-center justify-between gap-4">
                        <span className="text-helios-slate">Show shortcuts</span>
                        <kbd className="rounded-md border border-helios-line bg-helios-surface-soft px-2 py-1 font-mono text-xs text-helios-ink">?</kbd>
                    </div>
                    <div className="flex items-center justify-between gap-4">
                        <span className="text-helios-slate">Close dialogs</span>
                        <kbd className="rounded-md border border-helios-line bg-helios-surface-soft px-2 py-1 font-mono text-xs text-helios-ink">Esc</kbd>
                    </div>
                </div>
            </Modal>

            <ConfirmDialog
                open={confirmState !== null}
                title={confirmState?.title ?? ""}
                description={confirmState?.body ?? ""}
                confirmLabel={confirmState?.confirmLabel ?? "Confirm"}
                cancelLabel={confirmState?.cancelLabel}
                tone={confirmState?.confirmTone ?? "primary"}
                onClose={() => setConfirmState(null)}
                onConfirm={async () => {
                    if (!confirmState) {
                        return;
                    }
                    await confirmState.onConfirm();
                }}
            />
        </div>
    );
}

export default withErrorBoundary(JobManager, "Job Management");
