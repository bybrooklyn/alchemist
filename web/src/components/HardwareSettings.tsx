import { useState, useEffect, useRef } from "react";
import { CheckCircle2, AlertCircle, XCircle } from "lucide-react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import { ToggleSwitch } from "./ui/FormControls";

interface HardwareInfo {
    vendor: string;
    device_path: string | null;
    supported_codecs: string[];
    selection_reason?: string;
    probe_summary?: {
        attempted: number;
        succeeded: number;
        failed: number;
    };
    backends?: Array<{
        codec: string;
        device_path: string | null;
        encoder: string;
        kind: string;
    }>;
    detection_notes?: string[];
}

interface HardwareProbeEntry {
    backend: string;
    codec: string;
    device_path: string | null;
    encoder: string;
    selected: boolean;
    stderr?: string | null;
    success: boolean;
    summary: string;
    vendor: string;
}

interface HardwareProbeLog {
    entries: HardwareProbeEntry[];
}

interface HardwareSettings {
    allow_cpu_encoding: boolean;
    allow_cpu_fallback: boolean;
    cpu_preset: string;
    device_path: string | null;
    preferred_vendor: string | null;
}

const isHardwarePendingError = (err: unknown) =>
    isApiError(err) &&
    err.status === 503 &&
    err.message.toLowerCase().includes("hardware state");

export default function HardwareSettings() {
    const [info, setInfo] = useState<HardwareInfo | null>(null);
    const [settings, setSettings] = useState<HardwareSettings | null>(null);
    const [probeLog, setProbeLog] = useState<HardwareProbeLog>({ entries: [] });
    const [loading, setLoading] = useState(true);
    const [hardwarePending, setHardwarePending] = useState(false);
    const [loadError, setLoadError] = useState("");
    const [saveError, setSaveError] = useState("");
    const [saving, setSaving] = useState(false);
    const [draftDevicePath, setDraftDevicePath] = useState("");
    const [devicePathDirty, setDevicePathDirty] = useState(false);
    const hardwareSettingsRef = useRef<HTMLDivElement | null>(null);

    useEffect(() => {
        void Promise.all([fetchHardware(), fetchSettings(), fetchProbeLog()]).finally(() => setLoading(false));
    }, []);

    useEffect(() => {
        const eventSource = new EventSource("/api/events");
        eventSource.addEventListener("hardware_state_changed", () => {
            void Promise.all([fetchHardware(), fetchProbeLog()]);
        });

        return () => eventSource.close();
    }, []);

    const fetchHardware = async () => {
        try {
            const data = await apiJson<HardwareInfo>("/api/system/hardware");
            setInfo(data);
            setHardwarePending(false);
            setLoadError("");
        } catch (err) {
            if (isHardwarePendingError(err)) {
                setInfo(null);
                setHardwarePending(true);
                setLoadError("");
                return;
            }
            setHardwarePending(false);
            setLoadError(
                isApiError(err)
                    ? err.message
                    : "Unable to detect hardware acceleration support."
            );
        }
    };

    const fetchSettings = async () => {
        try {
            const data = await apiJson<HardwareSettings>("/api/settings/hardware");
            setSettings(data);
            if (!devicePathDirty) {
                setDraftDevicePath(data.device_path ?? "");
            }
        } catch (err) {
            setLoadError(isApiError(err) ? err.message : "Failed to fetch hardware settings.");
        }
    };

    const fetchProbeLog = async () => {
        try {
            const data = await apiJson<HardwareProbeLog>("/api/system/hardware/probe-log");
            setProbeLog(data);
        } catch {
            setProbeLog({ entries: [] });
        }
    };

    const persistSettings = async (
        previousSettings: HardwareSettings,
        nextSettings: HardwareSettings,
        message: string,
        syncDevicePath: boolean,
    ) => {
        setSaving(true);
        setSettings(nextSettings);
        setSaveError("");
        try {
            await apiAction("/api/settings/hardware", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify(nextSettings),
            });
            if (syncDevicePath) {
                setDraftDevicePath(nextSettings.device_path ?? "");
                setDevicePathDirty(false);
            }
            await Promise.all([fetchHardware(), fetchProbeLog()]);
            showToast({ kind: "success", title: "Hardware", message });
        } catch (err) {
            const errorMessage = isApiError(err) ? err.message : "Failed to update hardware settings";
            setSettings(previousSettings);
            setSaveError(errorMessage);
            showToast({ kind: "error", title: "Hardware", message: errorMessage });
        } finally {
            setSaving(false);
        }
    };

    const normalizedDraftDevicePath = () => draftDevicePath.trim() || null;

    const saveImmediateSettings = async (patch: Partial<HardwareSettings>) => {
        if (!settings) return;
        const previousSettings = settings;
        const shouldSyncDevicePath = devicePathDirty;
        const nextSettings: HardwareSettings = {
            ...settings,
            ...patch,
            device_path: shouldSyncDevicePath ? normalizedDraftDevicePath() : settings.device_path,
        };
        await persistSettings(
            previousSettings,
            nextSettings,
            "Hardware settings saved.",
            shouldSyncDevicePath,
        );
    };

    const commitDevicePath = async () => {
        if (!settings) return;
        const nextDevicePath = normalizedDraftDevicePath();
        if (nextDevicePath === settings.device_path) {
            setDraftDevicePath(settings.device_path ?? "");
            setDevicePathDirty(false);
            return;
        }
        await persistSettings(
            settings,
            { ...settings, device_path: nextDevicePath },
            "Hardware settings saved.",
            true,
        );
    };

    if (loading) {
        return (
            <div className="flex flex-col gap-4">
                <div className="h-10 w-full animate-pulse rounded-md bg-helios-surface-soft" />
                <div className="h-32 w-full animate-pulse rounded-md bg-helios-surface-soft" />
            </div>
        );
    }

    if (loadError) {
        return (
            <div className="flex items-center gap-2 rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error" aria-live="polite">
                <AlertCircle size={16} className="shrink-0" />
                <span>{loadError}</span>
            </div>
        );
    }

    if (hardwarePending || !info) {
        return (
            <p className="text-sm text-helios-slate" aria-live="polite">
                Hardware detection is still running. This page updates when it finishes.
            </p>
        );
    }

    const normalizeVendor = (vendor: string): "nvidia" | "amd" | "intel" | "apple" | "cpu" => {
        switch (vendor.toLowerCase()) {
            case "nvidia": return "nvidia";
            case "amd": return "amd";
            case "intel": return "intel";
            case "apple": return "apple";
            default: return "cpu";
        }
    };

    const intelTechLabel = (() => {
        const backendKinds = new Set((info.backends ?? []).map((backend) => backend.kind.toLowerCase()));
        const hasVaapi = backendKinds.has("vaapi");
        const hasQsv = backendKinds.has("qsv");
        if (hasVaapi && hasQsv) return "VAAPI/QSV";
        if (hasVaapi) return "VAAPI";
        if (hasQsv) return "QSV";
        return "Auto";
    })();

    const getVendorDetails = (vendor: string) => {
        switch (normalizeVendor(vendor)) {
            case "nvidia": return { name: "NVIDIA", tech: "NVENC" };
            case "amd": return { name: "AMD", tech: "VAAPI/AMF" };
            case "intel": return { name: "Intel", tech: intelTechLabel };
            case "apple": return { name: "Apple", tech: "VideoToolbox" };
            default: return { name: "CPU", tech: "software encoding" };
        }
    };

    const vendor = normalizeVendor(info.vendor);
    const details = getVendorDetails(info.vendor);
    const detectionNotes = info.detection_notes ?? [];
    const intelVaapiDetected = vendor === "intel" && (info.backends ?? []).some((backend) => backend.kind.toLowerCase() === "vaapi");
    const fieldClass = "w-full rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 text-sm text-helios-ink outline-none focus:border-helios-solar";

    const handleHardwareSettingsBlur = (event: React.FocusEvent<HTMLDivElement>) => {
        const nextTarget = event.relatedTarget as Node | null;
        if (nextTarget && hardwareSettingsRef.current?.contains(nextTarget)) {
            return;
        }
        void commitDevicePath();
    };

    return (
        <div className="space-y-8" aria-live="polite">
            {saveError && (
                <div className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                    {saveError}
                </div>
            )}

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">Detected hardware</h3>
                <dl className="grid grid-cols-[minmax(8rem,auto)_1fr] gap-x-6 gap-y-2 text-sm">
                    <dt className="text-helios-slate">Active device</dt>
                    <dd className="text-helios-ink">{details.name} {details.tech}</dd>
                    <dt className="text-helios-slate">Device path</dt>
                    <dd className="font-mono text-[13px] text-helios-ink">
                        {info.device_path || (vendor === "nvidia" ? "NVIDIA driver (direct)" : "Auto-detected")}
                    </dd>
                    {info.selection_reason && (
                        <>
                            <dt className="text-helios-slate">Why this device</dt>
                            <dd className="text-helios-ink">{info.selection_reason}</dd>
                        </>
                    )}
                    <dt className="text-helios-slate">Hardware codecs</dt>
                    <dd className="text-helios-ink">
                        {info.supported_codecs.length > 0
                            ? info.supported_codecs.join(", ")
                            : <span className="text-helios-slate">None found</span>}
                    </dd>
                    {info.probe_summary && (
                        <>
                            <dt className="text-helios-slate">Encoder probes</dt>
                            <dd className="text-helios-ink">
                                {info.probe_summary.attempted} tried, {info.probe_summary.succeeded} worked
                                {info.probe_summary.failed > 0 && (
                                    <span className="text-status-error">, {info.probe_summary.failed} failed</span>
                                )}
                            </dd>
                        </>
                    )}
                </dl>

                {intelVaapiDetected && (
                    <p className="text-[13px] leading-relaxed text-helios-slate">
                        Intel Arc found through VAAPI (i915/xe driver). This is the recommended path for Arc on Linux.
                    </p>
                )}

                {vendor === "cpu" && (
                    <div className="space-y-2 border-l-2 border-status-warning pl-4">
                        <p className="text-sm font-medium text-helios-ink">Using the CPU</p>
                        <p className="text-[13px] leading-relaxed text-helios-slate">
                            No usable GPU encoder was found, so encodes run in software (SVT-AV1, x264). This is much slower and uses far more CPU.
                        </p>
                        {detectionNotes.length > 0 && (
                            <div>
                                <p className="text-[13px] font-medium text-helios-ink">What was tried</p>
                                <ul className="mt-1 list-disc space-y-1 pl-4 text-[13px] leading-relaxed text-helios-slate">
                                    {detectionNotes.map((note) => (
                                        <li key={note}>{note}</li>
                                    ))}
                                </ul>
                            </div>
                        )}
                    </div>
                )}

                {vendor !== "cpu" && detectionNotes.length > 0 && (
                    <details>
                        <summary className="cursor-pointer text-sm text-helios-slate hover:text-helios-ink">
                            Detection notes
                        </summary>
                        <ul className="mt-2 list-disc space-y-1 pl-4 text-[13px] leading-relaxed text-helios-slate">
                            {detectionNotes.map((note) => (
                                <li key={note}>{note}</li>
                            ))}
                        </ul>
                    </details>
                )}

                <details>
                    <summary className="cursor-pointer text-sm text-helios-slate hover:text-helios-ink">
                        Show detection log
                    </summary>
                    <div className="mt-2">
                        {probeLog.entries.length > 0 ? (
                            <ul className="divide-y divide-helios-line/20 border-y border-helios-line/20">
                                {probeLog.entries.map((entry, index) => (
                                    <li key={`${entry.encoder}-${entry.backend}-${entry.device_path ?? "auto"}-${index}`} className="py-2">
                                        <details>
                                            <summary className="cursor-pointer text-[13px] text-helios-slate">
                                                <span className="inline-flex flex-wrap items-center gap-2">
                                                    {entry.success
                                                        ? <CheckCircle2 size={14} className="text-status-success" aria-label="Worked" />
                                                        : <XCircle size={14} className="text-status-error" aria-label="Failed" />}
                                                    <span className="font-medium text-helios-ink">{entry.encoder}</span>
                                                    <span className="font-mono">{entry.codec}</span>
                                                    {entry.selected && <span className="text-helios-solar">Selected</span>}
                                                    <span>{entry.summary}</span>
                                                </span>
                                            </summary>
                                            <div className="mt-2 space-y-2 pl-6">
                                                <p className="text-[13px] text-helios-slate">
                                                    {entry.vendor}, {entry.backend}
                                                    {entry.device_path ? `, ${entry.device_path}` : ""}
                                                </p>
                                                {entry.stderr && (
                                                    <pre className="overflow-x-auto whitespace-pre-wrap break-words rounded-md bg-helios-main p-2 font-mono text-xs text-helios-slate">
                                                        {entry.stderr}
                                                    </pre>
                                                )}
                                            </div>
                                        </details>
                                    </li>
                                ))}
                            </ul>
                        ) : (
                            <p className="text-[13px] text-helios-slate">No encoder probes were recorded.</p>
                        )}
                    </div>
                </details>
            </section>

            {settings && (
                <div
                    ref={hardwareSettingsRef}
                    onBlurCapture={handleHardwareSettingsBlur}
                    className="space-y-8"
                >
                    <section className="space-y-4">
                        <h3 className="text-sm font-semibold text-helios-ink">Encoder choice</h3>
                        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                            <div className="space-y-1.5">
                                <label htmlFor="hardware-preferred-vendor" className="block text-sm text-helios-slate">Preferred vendor</label>
                                <select
                                    id="hardware-preferred-vendor"
                                    value={settings.preferred_vendor ?? ""}
                                    onChange={(e) => void saveImmediateSettings({
                                        preferred_vendor: e.target.value || null,
                                    })}
                                    className={fieldClass}
                                >
                                    <option value="">Auto-detect</option>
                                    <option value="nvidia">NVIDIA</option>
                                    <option value="amd">AMD</option>
                                    <option value="intel">Intel</option>
                                    <option value="apple">Apple</option>
                                    <option value="cpu">CPU</option>
                                </select>
                            </div>

                            <div className="space-y-1.5">
                                <label htmlFor="hardware-cpu-preset" className="block text-sm text-helios-slate">CPU preset</label>
                                <select
                                    id="hardware-cpu-preset"
                                    value={settings.cpu_preset}
                                    onChange={(e) => void saveImmediateSettings({ cpu_preset: e.target.value })}
                                    className={fieldClass}
                                >
                                    <option value="slow">Slow</option>
                                    <option value="medium">Medium</option>
                                    <option value="fast">Fast</option>
                                    <option value="faster">Faster</option>
                                </select>
                            </div>
                        </div>

                        <div className="divide-y divide-helios-line/20">
                            <div className="flex items-start justify-between gap-4 py-3">
                                <div>
                                    <p className="text-sm font-medium text-helios-ink">Allow CPU encoding</p>
                                    <p className="mt-0.5 text-[13px] text-helios-slate">Turn off to encode on the GPU only.</p>
                                </div>
                                <ToggleSwitch
                                    checked={settings.allow_cpu_encoding}
                                    onChange={(checked) => void saveImmediateSettings({ allow_cpu_encoding: checked })}
                                    disabled={saving}
                                    label="Allow CPU encoding"
                                />
                            </div>
                            <div className="flex items-start justify-between gap-4 py-3">
                                <div>
                                    <p className="text-sm font-medium text-helios-ink">Allow CPU fallback</p>
                                    <p className="mt-0.5 text-[13px] text-helios-slate">Use software encoding when the preferred GPU can't be used.</p>
                                </div>
                                <ToggleSwitch
                                    checked={settings.allow_cpu_fallback}
                                    onChange={(checked) => void saveImmediateSettings({ allow_cpu_fallback: checked })}
                                    disabled={saving}
                                    label="Allow CPU fallback"
                                />
                            </div>
                        </div>
                    </section>

                    <section className="space-y-1.5">
                        <label htmlFor="hardware-device-path" className="block text-sm text-helios-slate">Explicit device path</label>
                        <input
                            id="hardware-device-path"
                            type="text"
                            value={draftDevicePath}
                            onChange={(e) => {
                                setDraftDevicePath(e.target.value);
                                setDevicePathDirty(true);
                            }}
                            onKeyDown={(e) => {
                                if (e.key === "Enter") {
                                    e.preventDefault();
                                    void commitDevicePath();
                                }
                            }}
                            placeholder="/dev/dri/renderD128"
                            className={`${fieldClass} font-mono`}
                        />
                        <p className="text-[13px] text-helios-slate">
                            Linux only. Pins QSV or VAAPI to one render node. Leave blank to auto-detect. Saves when you press Enter or leave the field.
                        </p>
                    </section>
                </div>
            )}
        </div>
    );
}
