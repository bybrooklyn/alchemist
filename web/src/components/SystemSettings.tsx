import { useState, useEffect } from "react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import {
    TELEMETRY_TEMPORARILY_DISABLED,
    TELEMETRY_TEMPORARILY_DISABLED_MESSAGE,
    TELEMETRY_USAGE_COPY,
} from "../lib/telemetryAvailability";
import { showToast } from "../lib/toast";
import LibraryDoctor from "./LibraryDoctor";
import { ToggleSwitch } from "./ui/FormControls";
import Button from "./ui/Button";

interface SystemSettingsPayload {
    monitoring_poll_interval: number;
    conversion_upload_limit_gb: number;
    conversion_download_retention_hours: number;
    enable_telemetry: boolean;
    watch_enabled: boolean;
    update_channel: "stable" | "rc" | "nightly";
    update_auto_check: boolean;
    update_check_interval_hours: number;
}

interface EngineStatus {
    status: "running" | "paused" | "draining";
    mode: "background" | "balanced" | "throughput";
    concurrent_limit: number;
    is_manual_override: boolean;
}

interface EngineMode {
    mode: "background" | "balanced" | "throughput";
    computed_limits: {
        background: number;
        balanced: number;
        throughput: number;
    };
    cpu_count: number;
}

export default function SystemSettings() {
    const [settings, setSettings] = useState<SystemSettingsPayload | null>(null);
    const [loading, setLoading] = useState(true);
    const [saving, setSaving] = useState(false);
    const [error, setError] = useState("");
    const [engineMode, setEngineMode] = useState<EngineMode | null>(null);
    const [engineStatus, setEngineStatus] =
        useState<EngineStatus | null>(null);
    const [modeLoading, setModeLoading] = useState(false);
    const [engineActionLoading, setEngineActionLoading] = useState(false);

    const updateSettings = <K extends keyof SystemSettingsPayload>(
        key: K,
        value: SystemSettingsPayload[K],
    ) => {
        setSettings((current) => current ? { ...current, [key]: value } : current);
    };

    useEffect(() => {
        void fetchSettings();

        const fetchEngineMode = async () => {
            try {
                const [mode, status] = await Promise.all([
                    apiJson<EngineMode>("/api/engine/mode"),
                    apiJson<EngineStatus>("/api/engine/status"),
                ]);
                setEngineMode(mode);
                setEngineStatus(status);
            } catch {
                // Non-critical: the engine section stays hidden on error
            }
        };

        void fetchEngineMode();
    }, []);

    const fetchSettings = async () => {
        try {
            const data = await apiJson<SystemSettingsPayload>("/api/settings/system");
            setSettings({ ...data, enable_telemetry: false });
            setError("");
        } catch (err) {
            setError(isApiError(err) ? err.message : "Unable to load system settings.");
        } finally {
            setLoading(false);
        }
    };

    const handleSave = async () => {
        if (!settings) return;
        setSaving(true);
        setError("");

        try {
            await apiAction("/api/settings/system", {
                method: "POST",
                body: JSON.stringify({ ...settings, enable_telemetry: false }),
            });
            showToast({ kind: "success", title: "System", message: "System settings saved." });
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to save settings.";
            setError(message);
            showToast({ kind: "error", title: "System", message });
        } finally {
            setSaving(false);
        }
    };

    const handleModeChange = async (
        mode: "background" | "balanced" | "throughput"
    ) => {
        setModeLoading(true);
        try {
            await apiAction("/api/engine/mode", {
                method: "POST",
                body: JSON.stringify({ mode }),
            });
            const [updatedMode, updatedStatus] = await Promise.all([
                apiJson<EngineMode>("/api/engine/mode"),
                apiJson<EngineStatus>("/api/engine/status"),
            ]);
            setEngineMode(updatedMode);
            setEngineStatus(updatedStatus);
            showToast({
                kind: "success",
                title: "Engine",
                message: `Mode set to ${mode}.`,
            });
        } catch (err) {
            showToast({
                kind: "error",
                title: "Engine",
                message: isApiError(err)
                    ? err.message
                    : "Failed to update engine mode.",
            });
        } finally {
            setModeLoading(false);
        }
    };

    const handleEngineAction = async (action: "pause" | "resume") => {
        setEngineActionLoading(true);
        try {
            await apiAction(`/api/engine/${action === "pause" ? "pause" : "resume"}`, {
                method: "POST",
            });
            const updatedStatus = await apiJson<EngineStatus>("/api/engine/status");
            setEngineStatus(updatedStatus);
            showToast({
                kind: "success",
                title: "Engine",
                message: action === "pause" ? "Engine paused." : "Engine resumed.",
            });
        } catch (err) {
            showToast({
                kind: "error",
                title: "Engine",
                message: isApiError(err)
                    ? err.message
                    : "Failed to update engine state.",
            });
        } finally {
            setEngineActionLoading(false);
        }
    };

    if (loading) {
        return <div className="text-sm text-helios-slate">Loading system settings...</div>;
    }

    if (!settings) {
        return <div className="text-sm text-status-error">Failed to load system settings.</div>;
    }

    const fieldClass = "w-full rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 text-sm text-helios-ink outline-none focus:border-helios-solar";
    const modeDescriptions: Record<EngineMode["mode"], string> = {
        background: "Runs few jobs so the machine stays usable.",
        balanced: "One job per source disk, to avoid seek contention on spinning drives.",
        throughput: "As many jobs as the machine allows, ignoring disks.",
    };

    return (
        <div className="space-y-8" aria-live="polite">
            {engineMode && engineStatus && (
                <section className="space-y-4">
                    <h3 className="text-sm font-semibold text-helios-ink">Engine</h3>

                    <div className="flex items-center justify-between gap-4">
                        <div>
                            <p className="text-sm text-helios-slate">State</p>
                            <p className="text-sm font-medium capitalize text-helios-ink">{engineStatus.status}</p>
                        </div>
                        <button
                            type="button"
                            onClick={() => void handleEngineAction(engineStatus.status === "paused" ? "resume" : "pause")}
                            disabled={engineActionLoading || engineStatus.status === "draining"}
                            className="rounded-md border border-helios-line/30 px-4 py-2 text-sm text-helios-ink transition-colors hover:bg-helios-surface-soft disabled:opacity-50"
                        >
                            {engineStatus.status === "paused" ? "Start" : "Pause"}
                        </button>
                    </div>

                    <div className="space-y-1.5">
                        <p id="system-engine-mode-label" className="text-sm text-helios-slate">Mode</p>
                        <div role="group" aria-labelledby="system-engine-mode-label" className="inline-flex flex-wrap rounded-md border border-helios-line/30 p-0.5">
                            {(["background", "balanced", "throughput"] as const).map((m) => {
                                const selected = engineStatus.mode === m;
                                return (
                                    <button
                                        key={m}
                                        type="button"
                                        aria-pressed={selected}
                                        onClick={() => void handleModeChange(m)}
                                        disabled={modeLoading}
                                        className={`rounded px-3 py-1.5 text-sm capitalize transition-colors disabled:opacity-50 ${
                                            selected
                                                ? "bg-helios-surface-soft font-medium text-helios-ink"
                                                : "text-helios-slate hover:text-helios-ink"
                                        }`}
                                    >
                                        {m}
                                    </button>
                                );
                            })}
                        </div>
                        <p className="text-[13px] text-helios-slate">{modeDescriptions[engineStatus.mode]}</p>
                        <p className="text-[13px] text-helios-slate">
                            Job limits on this machine ({engineMode.cpu_count} CPUs): background{" "}
                            <span className="font-mono text-helios-ink">{engineMode.computed_limits.background}</span>, balanced{" "}
                            <span className="font-mono text-helios-ink">{engineMode.computed_limits.balanced}</span>, throughput{" "}
                            <span className="font-mono text-helios-ink">{engineMode.computed_limits.throughput}</span>.
                        </p>
                        {engineStatus.is_manual_override && (
                            <p className="text-[13px] text-helios-ink">
                                Manual override active: {engineStatus.concurrent_limit} concurrent job
                                {engineStatus.concurrent_limit !== 1 ? "s" : ""}. Pick a mode to reset it.
                            </p>
                        )}
                    </div>
                </section>
            )}

            {error && (
                <div className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">{error}</div>
            )}

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">Dashboard</h3>
                <div className="space-y-1.5">
                    <label htmlFor="system-poll-interval" className="block text-sm text-helios-slate">Monitoring poll interval</label>
                    <div className="flex items-center gap-4">
                        <input
                            id="system-poll-interval"
                            type="range"
                            min="0.5"
                            max="10"
                            step="0.5"
                            value={settings.monitoring_poll_interval}
                            onChange={(e) => updateSettings("monitoring_poll_interval", parseFloat(e.target.value))}
                            className="h-1.5 flex-1 cursor-pointer accent-helios-solar"
                        />
                        <span className="w-12 text-right font-mono text-sm text-helios-ink">
                            {settings.monitoring_poll_interval.toFixed(1)}s
                        </span>
                    </div>
                    <p className="text-[13px] text-helios-slate">
                        How often system stats refresh. Lower is faster but uses a little more CPU. Default 2.0s.
                    </p>
                </div>
            </section>

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">Manual conversion</h3>
                <div className="grid gap-4 sm:grid-cols-2">
                    <div className="space-y-1.5">
                        <label htmlFor="system-upload-limit" className="block text-sm text-helios-slate">Upload limit (GiB)</label>
                        <input
                            id="system-upload-limit"
                            type="number"
                            min="1"
                            step="1"
                            value={settings.conversion_upload_limit_gb}
                            onChange={(e) => {
                                const next = Number.parseInt(e.target.value, 10);
                                if (!Number.isNaN(next)) {
                                    updateSettings("conversion_upload_limit_gb", next);
                                }
                            }}
                            className={fieldClass}
                        />
                        <p className="text-[13px] text-helios-slate">Larger uploads are refused.</p>
                    </div>

                    <div className="space-y-1.5">
                        <label htmlFor="system-retention" className="block text-sm text-helios-slate">Keep downloads for (hours)</label>
                        <input
                            id="system-retention"
                            type="number"
                            min="1"
                            max="24"
                            step="1"
                            value={settings.conversion_download_retention_hours}
                            onChange={(e) => {
                                const next = Number.parseInt(e.target.value, 10);
                                if (!Number.isNaN(next)) {
                                    updateSettings("conversion_download_retention_hours", next);
                                }
                            }}
                            className={fieldClass}
                        />
                        <p className="text-[13px] text-helios-slate">Finished files are deleted this long after you download them.</p>
                    </div>
                </div>
            </section>

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">Updates</h3>
                <div className="grid gap-4 sm:grid-cols-2">
                    <div className="space-y-1.5">
                        <label htmlFor="system-update-channel" className="block text-sm text-helios-slate">Release channel</label>
                        <select
                            id="system-update-channel"
                            value={settings.update_channel}
                            onChange={(e) => updateSettings("update_channel", e.target.value as SystemSettingsPayload["update_channel"])}
                            className={fieldClass}
                        >
                            <option value="stable">Stable</option>
                            <option value="rc">Release candidate</option>
                            <option value="nightly">Nightly</option>
                        </select>
                    </div>

                    <div className="space-y-1.5">
                        <label htmlFor="system-update-interval" className="block text-sm text-helios-slate">Check every (hours)</label>
                        <input
                            id="system-update-interval"
                            type="number"
                            min="1"
                            max="168"
                            step="1"
                            value={settings.update_check_interval_hours}
                            onChange={(e) => {
                                const next = Number.parseInt(e.target.value, 10);
                                if (!Number.isNaN(next)) {
                                    updateSettings("update_check_interval_hours", next);
                                }
                            }}
                            className={fieldClass}
                        />
                    </div>
                </div>
            </section>

            <section className="space-y-2">
                <h3 className="text-sm font-semibold text-helios-ink">Background</h3>
                <div className="divide-y divide-helios-line/20">
                    <div className="flex items-start justify-between gap-4 py-3">
                        <div>
                            <p className="text-sm font-medium text-helios-ink">Automatic update checks</p>
                            <p className="mt-0.5 text-[13px] text-helios-slate">Looks for new releases. Installing always asks first.</p>
                        </div>
                        <ToggleSwitch
                            checked={settings.update_auto_check}
                            onChange={(checked) => updateSettings("update_auto_check", checked)}
                            label="Automatic update checks"
                        />
                    </div>
                    <div className="flex items-start justify-between gap-4 py-3">
                        <div>
                            <p className="text-sm font-medium text-helios-ink">Watch library folders</p>
                            <p className="mt-0.5 text-[13px] text-helios-slate">Pick up new files in the setup folders. Extra watch folders are separate.</p>
                        </div>
                        <ToggleSwitch
                            checked={settings.watch_enabled}
                            onChange={(checked) => updateSettings("watch_enabled", checked)}
                            label="Watch library folders"
                        />
                    </div>
                    <div className="flex items-start justify-between gap-4 py-3">
                        <div>
                            <p className="text-sm font-medium text-helios-ink">Anonymous telemetry</p>
                            <p className="mt-0.5 text-[13px] text-helios-slate">{TELEMETRY_TEMPORARILY_DISABLED_MESSAGE}</p>
                            <p className="mt-0.5 text-[13px] text-helios-slate">{TELEMETRY_USAGE_COPY}</p>
                        </div>
                        <ToggleSwitch
                            checked={false}
                            disabled={TELEMETRY_TEMPORARILY_DISABLED}
                            onChange={(checked) => updateSettings("enable_telemetry", checked)}
                            label="Anonymous telemetry"
                        />
                    </div>
                </div>
            </section>

            <div className="flex justify-end border-t border-helios-line/20 pt-4">
                <Button onClick={handleSave} disabled={saving}>
                    {saving ? "Saving..." : "Save settings"}
                </Button>
            </div>

            <div className="border-t border-helios-line/20 pt-8">
                <LibraryDoctor />
            </div>
        </div>
    );
}
