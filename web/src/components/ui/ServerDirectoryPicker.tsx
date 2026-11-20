import { useEffect, useMemo, useState } from "react";
import { Folder, AlertTriangle } from "lucide-react";
import { apiJson, isApiError } from "../../lib/api";

interface FsBreadcrumb {
    label: string;
    path: string;
}

interface FsDirEntry {
    name: string;
    path: string;
    readable: boolean;
    hidden: boolean;
    media_hint: "high" | "medium" | "low" | "unknown";
    warning?: string | null;
}

interface FsBrowseResponse {
    path: string;
    readable: boolean;
    breadcrumbs: FsBreadcrumb[];
    warnings: string[];
    entries: FsDirEntry[];
}

interface FsRecommendation {
    path: string;
    label: string;
    reason: string;
    media_hint: "high" | "medium" | "low" | "unknown";
}

interface FsRecommendationsResponse {
    recommendations: FsRecommendation[];
}

interface ServerDirectoryPickerProps {
    open: boolean;
    title: string;
    description: string;
    onClose: () => void;
    onSelect: (path: string) => void;
}

function mediaBadgeTone(hint: FsDirEntry["media_hint"] | FsRecommendation["media_hint"]) {
    switch (hint) {
        case "high":
            return "text-status-success";
        case "medium":
            return "text-helios-ink";
        case "low":
            return "text-helios-slate";
        default:
            return "text-helios-slate";
    }
}

export default function ServerDirectoryPicker({
    open,
    title,
    description,
    onClose,
    onSelect,
}: ServerDirectoryPickerProps) {
    const [browse, setBrowse] = useState<FsBrowseResponse | null>(null);
    const [recommendations, setRecommendations] = useState<FsRecommendation[]>([]);
    const [error, setError] = useState("");
    const [loading, setLoading] = useState(false);
    const [manualPath, setManualPath] = useState("");

    // Escape closes the picker like every other dialog.
    useEffect(() => {
        if (!open) return;
        const onKeyDown = (event: KeyboardEvent) => {
            if (event.key === "Escape") {
                event.preventDefault();
                onClose();
            }
        };
        document.addEventListener("keydown", onKeyDown);
        return () => document.removeEventListener("keydown", onKeyDown);
    }, [open, onClose]);

    const loadBrowse = async (path?: string) => {
        setLoading(true);
        try {
            const query = path ? `?path=${encodeURIComponent(path)}` : "";
            const data = await apiJson<FsBrowseResponse>(`/api/fs/browse${query}`);
            setBrowse(data);
            setManualPath(data.path);
            setError("");
        } catch (err) {
            setError(isApiError(err) ? err.message : "Failed to browse server folders.");
        } finally {
            setLoading(false);
        }
    };

    const loadRecommendations = async () => {
        try {
            const data = await apiJson<FsRecommendationsResponse>("/api/fs/recommendations");
            setRecommendations(data.recommendations);
        } catch (err) {
            setError(isApiError(err) ? err.message : "Failed to load folder recommendations.");
        }
    };

    useEffect(() => {
        if (!open) return;
        void Promise.all([loadBrowse(), loadRecommendations()]);
    }, [open]);

    const visibleRecommendations = useMemo(
        () => recommendations.slice(0, 8),
        [recommendations]
    );

    if (!open) {
        return null;
    }

    return (
        <div className="fixed inset-0 z-[220]">
            <button
                type="button"
                aria-label="Close directory picker"
                onClick={onClose}
                className="absolute inset-0 bg-helios-main/80"
            />

            <div className="absolute inset-0 flex items-center justify-center px-4 py-6">
                <div className="w-full max-w-7xl rounded-lg border border-helios-line/30 bg-helios-surface shadow-2xl overflow-hidden flex flex-col max-h-[min(95vh,1000px)]">
                    <div className="border-b border-helios-line/20 px-6 py-5 flex items-start justify-between gap-4">
                        <div>
                            <h2 className="text-lg font-semibold text-helios-ink">{title}</h2>
                            <p className="mt-1 text-sm text-helios-slate">{description} These are folders on the server, not on this computer.</p>
                        </div>
                        <button
                            type="button"
                            onClick={onClose}
                            className="rounded-md px-3 py-2 text-sm text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                        >
                            Close
                        </button>
                    </div>

                    <div className="grid grid-cols-1 lg:grid-cols-[320px_1fr] flex-1 min-h-0 overflow-hidden">
                        <aside className="space-y-6 border-r border-helios-line/20 px-5 py-5">
                            <div className="space-y-2">
                                <label htmlFor="server-path-input" className="text-sm text-helios-slate">
                                    Go to a path
                                </label>
                                <div className="flex gap-2">
                                    <input
                                        id="server-path-input"
                                        type="text"
                                        value={manualPath}
                                        onChange={(e) => setManualPath(e.target.value)}
                                        placeholder="/media/movies"
                                        className="min-w-0 flex-1 rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 font-mono text-sm text-helios-ink outline-none focus:border-helios-solar"
                                    />
                                    <button
                                        type="button"
                                        onClick={() => void loadBrowse(manualPath)}
                                        className="rounded-md border border-helios-line/30 px-3 py-2 text-sm text-helios-ink hover:bg-helios-surface-soft"
                                    >
                                        Open
                                    </button>
                                </div>
                            </div>

                            <div className="space-y-3">
                                <h3 className="text-sm font-semibold text-helios-ink">Suggested folders</h3>
                                <div className="divide-y divide-helios-line/20 border-y border-helios-line/20">
                                    {visibleRecommendations.map((recommendation) => (
                                        <button
                                            key={recommendation.path}
                                            type="button"
                                            onClick={() => void loadBrowse(recommendation.path)}
                                            className="w-full px-2 py-3 text-left transition-colors hover:bg-helios-surface-soft"
                                        >
                                            <div className="flex items-start justify-between gap-3">
                                                <div>
                                                    <div className="text-sm font-medium text-helios-ink">{recommendation.label}</div>
                                                    <div className="mt-0.5 break-all font-mono text-[13px] text-helios-slate">{recommendation.path}</div>
                                                </div>
                                                <span className={`shrink-0 text-[13px] ${mediaBadgeTone(recommendation.media_hint)}`}>
                                                    {recommendation.media_hint}
                                                </span>
                                            </div>
                                            <p className="mt-1 text-[13px] text-helios-slate">{recommendation.reason}</p>
                                        </button>
                                    ))}
                                </div>
                            </div>
                        </aside>

                        <section className="px-6 py-5 flex flex-col overflow-y-auto min-h-0">
                            {error && (
                                <div role="alert" className="mb-4 rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                                    {error}
                                </div>
                            )}

                            {browse && (
                                <>
                                    <nav aria-label="Path" className="mb-4 flex flex-wrap items-center gap-1 text-sm">
                                        {browse.breadcrumbs.map((crumb) => (
                                            <button
                                                key={crumb.path}
                                                type="button"
                                                onClick={() => void loadBrowse(crumb.path)}
                                                className="rounded px-1.5 py-0.5 text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                                            >
                                                {crumb.label}
                                            </button>
                                        ))}
                                    </nav>

                                    <div className="mb-6">
                                        <div className="flex items-start justify-between gap-4">
                                            <div>
                                                <p className="text-sm text-helios-slate">
                                                    Current folder
                                                </p>
                                                <p className="mt-1 break-all font-mono text-sm text-helios-ink">
                                                    {browse.path}
                                                </p>
                                            </div>
                                            <button
                                                type="button"
                                                onClick={() => onSelect(browse.path)}
                                                className="shrink-0 rounded-md bg-helios-solar px-4 py-2 text-sm font-medium text-helios-main hover:brightness-110"
                                            >
                                                Use this folder
                                            </button>
                                        </div>
                                        {browse.warnings.length > 0 && (
                                            <div className="mt-4 space-y-2">
                                                {browse.warnings.map((warning) => (
                                                    <div
                                                        key={warning}
                                                        className="flex items-start gap-2 text-[13px] text-helios-ink"
                                                    >
                                                        <AlertTriangle size={14} aria-hidden className="mt-0.5 shrink-0 text-status-warning" />
                                                        <span>{warning}</span>
                                                    </div>
                                                ))}
                                            </div>
                                        )}
                                    </div>

                                    <div className="flex items-center justify-between mb-3">
                                        <h3 className="text-sm font-semibold text-helios-ink">
                                            Folders here
                                        </h3>
                                        {loading && <div className="text-[13px] text-helios-slate" aria-live="polite">Loading…</div>}
                                    </div>

                                    <div className="flex-1 overflow-y-auto rounded-md border border-helios-line/30">
                                        {browse.entries.length === 0 ? (
                                            <div className="flex h-full min-h-[120px] items-center justify-center px-6 text-sm text-helios-slate">
                                                No child directories were found here.
                                            </div>
                                        ) : (
                                            <div className="divide-y divide-helios-line/20">
                                                {browse.entries.map((entry) => (
                                                    <div
                                                        key={entry.path}
                                                        className="flex items-start justify-between gap-4 px-4 py-3 transition-colors hover:bg-helios-surface-soft/50"
                                                    >
                                                        <button
                                                            type="button"
                                                            onClick={() => void loadBrowse(entry.path)}
                                                            className="min-w-0 flex-1 text-left"
                                                        >
                                                            <div className="flex items-center gap-3">
                                                                <Folder size={16} aria-hidden className="shrink-0 text-helios-slate" />
                                                                <div className="min-w-0">
                                                                    <div className="flex items-center gap-2">
                                                                        <span className="truncate text-sm font-medium text-helios-ink">{entry.name}</span>
                                                                        <span className={`text-[13px] ${mediaBadgeTone(entry.media_hint)}`}>
                                                                            {entry.media_hint}
                                                                        </span>
                                                                        {entry.hidden && (
                                                                            <span className="text-[13px] text-helios-slate">
                                                                                hidden
                                                                            </span>
                                                                        )}
                                                                    </div>
                                                                    <div className="mt-0.5 break-all font-mono text-[13px] text-helios-slate">
                                                                        {entry.path}
                                                                    </div>
                                                                    {entry.warning && (
                                                                        <div className="mt-1 text-[13px] text-status-warning">{entry.warning}</div>
                                                                    )}
                                                                </div>
                                                            </div>
                                                        </button>
                                                        <button
                                                            type="button"
                                                            onClick={() => onSelect(entry.path)}
                                                            className="shrink-0 rounded-md border border-helios-line/30 px-3 py-1.5 text-sm text-helios-ink hover:bg-helios-surface-soft"
                                                        >
                                                            Select
                                                        </button>
                                                    </div>
                                                ))}
                                            </div>
                                        )}
                                    </div>
                                </>
                            )}

                            {!browse && loading && (
                                <div className="flex flex-1 items-center justify-center text-helios-slate" aria-live="polite">
                                    Loading server folders…
                                </div>
                            )}
                        </section>
                    </div>
                </div>
            </div>
        </div>
    );
}
