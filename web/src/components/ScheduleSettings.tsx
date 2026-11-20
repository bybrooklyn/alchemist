import { useState, useEffect } from "react";
import { Plus, Trash2, X } from "lucide-react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import ConfirmDialog from "./ui/ConfirmDialog";

interface ScheduleWindow {
    days_of_week: string;
    enabled: boolean;
    end_time: string;
    id: number;
    start_time: string;
}

const DAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

export default function ScheduleSettings() {
    const [windows, setWindows] = useState<ScheduleWindow[]>([]);
    const [loading, setLoading] = useState(true);
    const [error, setError] = useState<string | null>(null);

    const [newStart, setNewStart] = useState("00:00");
    const [newEnd, setNewEnd] = useState("08:00");
    const [selectedDays, setSelectedDays] = useState<number[]>([0, 1, 2, 3, 4, 5, 6]);
    const [showForm, setShowForm] = useState(false);
    const [pendingDeleteId, setPendingDeleteId] = useState<number | null>(null);

    useEffect(() => {
        void fetchSchedule();
    }, []);

    const fetchSchedule = async () => {
        try {
            const data = await apiJson<ScheduleWindow[]>("/api/settings/schedule");
            setWindows(data);
            setError(null);
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to load schedule windows";
            setError(message);
        } finally {
            setLoading(false);
        }
    };

    const handleAdd = async (e: React.FormEvent) => {
        e.preventDefault();
        try {
            await apiAction("/api/settings/schedule", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                    start_time: newStart,
                    end_time: newEnd,
                    days_of_week: selectedDays,
                    enabled: true,
                }),
            });
            setShowForm(false);
            setError(null);
            await fetchSchedule();
            showToast({ kind: "success", title: "Schedule", message: "Schedule added." });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to add schedule";
            setError(message);
            showToast({ kind: "error", title: "Schedule", message });
        }
    };

    const handleDelete = async (id: number) => {
        try {
            await apiAction(`/api/settings/schedule/${id}`, { method: "DELETE" });
            setError(null);
            await fetchSchedule();
            showToast({ kind: "success", title: "Schedule", message: "Schedule removed." });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to remove schedule";
            setError(message);
            showToast({ kind: "error", title: "Schedule", message });
        }
    };

    const toggleDay = (dayIndex: number) => {
        if (selectedDays.includes(dayIndex)) {
            setSelectedDays(selectedDays.filter(d => d !== dayIndex));
        } else {
            setSelectedDays([...selectedDays, dayIndex].sort());
        }
    };

    const parseDays = (json: string) => {
        try {
            return JSON.parse(json) as number[];
        } catch {
            return [];
        }
    };

    const fieldClass = "w-full rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 font-mono text-sm text-helios-ink outline-none focus:border-helios-solar";

    return (
        <div className="space-y-8" aria-live="polite">
            <section className="space-y-4">
                <div className="flex items-start justify-between gap-4">
                    <div className="space-y-1">
                        <h3 className="text-sm font-semibold text-helios-ink">Processing windows</h3>
                        {!loading && (
                            <p className="text-[13px] text-helios-slate">
                                {windows.length > 0
                                    ? "Jobs only run inside these windows. The engine pauses outside them."
                                    : "No schedules active. Processing is allowed 24/7."}
                            </p>
                        )}
                    </div>
                    <button
                        type="button"
                        onClick={() => setShowForm(!showForm)}
                        className="inline-flex shrink-0 items-center gap-1.5 rounded-md border border-helios-line/30 px-3 py-1.5 text-sm text-helios-ink hover:bg-helios-surface-soft"
                    >
                        {showForm ? <X size={14} /> : <Plus size={14} />}
                        {showForm ? "Cancel" : "Add schedule"}
                    </button>
                </div>

                {error && (
                    <div className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                        {error}
                    </div>
                )}

                {loading && <div className="text-sm text-helios-slate">Loading schedules…</div>}

                {showForm && (
                    <form onSubmit={handleAdd} className="space-y-4 border-y border-helios-line/20 py-4">
                        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                            <div className="space-y-1.5">
                                <label htmlFor="schedule-start" className="block text-sm text-helios-slate">Start time</label>
                                <input
                                    id="schedule-start"
                                    type="time"
                                    value={newStart}
                                    onChange={e => setNewStart(e.target.value)}
                                    className={fieldClass}
                                    required
                                />
                            </div>
                            <div className="space-y-1.5">
                                <label htmlFor="schedule-end" className="block text-sm text-helios-slate">End time</label>
                                <input
                                    id="schedule-end"
                                    type="time"
                                    value={newEnd}
                                    onChange={e => setNewEnd(e.target.value)}
                                    className={fieldClass}
                                    required
                                />
                            </div>
                        </div>

                        <div className="space-y-1.5">
                            <p id="schedule-days-label" className="text-sm text-helios-slate">Days</p>
                            <div role="group" aria-labelledby="schedule-days-label" className="inline-flex flex-wrap rounded-md border border-helios-line/30 p-0.5">
                                {DAYS.map((day, idx) => {
                                    const selected = selectedDays.includes(idx);
                                    return (
                                        <button
                                            key={day}
                                            type="button"
                                            aria-pressed={selected}
                                            onClick={() => toggleDay(idx)}
                                            className={`rounded px-3 py-1.5 text-sm transition-colors ${
                                                selected
                                                    ? "bg-helios-surface-soft font-medium text-helios-ink"
                                                    : "text-helios-slate hover:text-helios-ink"
                                            }`}
                                        >
                                            {day}
                                        </button>
                                    );
                                })}
                            </div>
                        </div>

                        <div className="flex justify-end">
                            <button type="submit" className="rounded-md bg-helios-solar px-4 py-2 text-sm font-medium text-helios-main hover:brightness-110">
                                Save schedule
                            </button>
                        </div>
                    </form>
                )}

                {windows.length > 0 && (
                    <ul className="divide-y divide-helios-line/20 border-y border-helios-line/20">
                        {windows.map(win => {
                            const days = parseDays(win.days_of_week);
                            return (
                                <li key={win.id} className="flex items-center justify-between gap-4 py-3">
                                    <div className="min-w-0 space-y-1">
                                        <div className="flex items-center gap-3">
                                            <span className="font-mono text-sm font-medium text-helios-ink">
                                                {win.start_time} - {win.end_time}
                                            </span>
                                            <span className={`text-[13px] ${win.enabled ? "text-status-success" : "text-helios-slate"}`}>
                                                {win.enabled ? "Active" : "Disabled"}
                                            </span>
                                        </div>
                                        <p className="text-[13px] text-helios-slate">
                                            {days.length === 7 ? "Every day" : DAYS.filter((_, idx) => days.includes(idx)).join(", ") || "No days"}
                                        </p>
                                    </div>
                                    <button
                                        type="button"
                                        onClick={() => setPendingDeleteId(win.id)}
                                        className="rounded-md p-2 text-helios-slate transition-colors hover:bg-status-error/10 hover:text-status-error"
                                        aria-label={`Delete schedule ${win.start_time}-${win.end_time}`}
                                    >
                                        <Trash2 size={16} />
                                    </button>
                                </li>
                            );
                        })}
                    </ul>
                )}
            </section>

            <ConfirmDialog
                open={pendingDeleteId !== null}
                title="Remove schedule"
                description="Remove this schedule window?"
                confirmLabel="Remove"
                tone="danger"
                onClose={() => setPendingDeleteId(null)}
                onConfirm={async () => {
                    if (pendingDeleteId === null) return;
                    await handleDelete(pendingDeleteId);
                }}
            />
        </div>
    );
}
