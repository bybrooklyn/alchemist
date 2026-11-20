import { motion } from "framer-motion";
import { AlertCircle, Plus, Trash2 } from "lucide-react";
import clsx from "clsx";
import { DEFAULT_NOTIFICATION_DRAFT, EVENT_OPTIONS, WEEKDAY_OPTIONS } from "./constants";
import { LabeledInput, LabeledSelect, Notice, ToggleRow, SectionHeader, StepHeader } from "./SetupControls";
import type { HardwareInfo, NotificationTargetConfig, ScheduleWindowConfig, SetupSettings } from "./types";

interface RuntimeStepProps {
    hardwareInfo: HardwareInfo | null;
    hardware: SetupSettings["hardware"];
    notifications: SetupSettings["notifications"];
    schedule: SetupSettings["schedule"];
    scheduleDraft: ScheduleWindowConfig;
    notificationDraft: NotificationTargetConfig;
    onHardwareChange: (value: SetupSettings["hardware"]) => void;
    onNotificationsChange: (value: SetupSettings["notifications"]) => void;
    onScheduleChange: (value: SetupSettings["schedule"]) => void;
    onScheduleDraftChange: (value: ScheduleWindowConfig) => void;
    onNotificationDraftChange: (value: NotificationTargetConfig) => void;
}

const formatCodec = (codec: string) => (codec === "h264" ? "H.264" : codec.toUpperCase());

export default function RuntimeStep({
    hardwareInfo,
    hardware,
    notifications,
    schedule,
    scheduleDraft,
    notificationDraft,
    onHardwareChange,
    onNotificationsChange,
    onScheduleChange,
    onScheduleDraftChange,
    onNotificationDraftChange,
}: RuntimeStepProps) {
    const updateHardware = (patch: Partial<SetupSettings["hardware"]>) => onHardwareChange({ ...hardware, ...patch });
    const vendorLabel = (vendor: string): string => {
        const map: Record<string, string> = {
            nvidia: "NVIDIA",
            amd: "AMD",
            intel: "Intel",
            apple: "Apple",
            cpu: "CPU",
        };
        return map[vendor.toLowerCase()] ?? vendor;
    };
    const canAddScheduleWindow = scheduleDraft.start_time.length > 0 && scheduleDraft.end_time.length > 0 && scheduleDraft.days_of_week.length > 0;
    const canAddNotificationTarget = notifications.enabled && notificationDraft.name.trim().length > 0 && notificationDraft.endpoint_url.trim().length > 0;
    const addScheduleWindow = () => {
        if (!canAddScheduleWindow) return;
        onScheduleChange({ windows: [...schedule.windows, { ...scheduleDraft }] });
    };
    const addNotificationTarget = () => {
        if (!canAddNotificationTarget) return;
        onNotificationsChange({ ...notifications, targets: [...notifications.targets, { ...notificationDraft }] });
        onNotificationDraftChange(DEFAULT_NOTIFICATION_DRAFT);
    };

    const addButton =
        "inline-flex items-center gap-2 rounded-md border border-helios-line/30 px-3 py-1.5 text-sm text-helios-ink transition-colors hover:bg-helios-surface-soft disabled:cursor-not-allowed disabled:opacity-50";
    const removeButton =
        "inline-flex shrink-0 items-center gap-1.5 rounded-md px-2.5 py-1.5 text-[13px] text-status-error hover:bg-status-error/10";
    const chip = (selected: boolean) =>
        clsx(
            "rounded-md border px-2.5 py-1.5 text-[13px] transition-colors disabled:cursor-not-allowed disabled:opacity-50",
            selected
                ? "border-helios-solar bg-helios-solar/10 text-helios-ink"
                : "border-helios-line/30 text-helios-slate hover:text-helios-ink"
        );

    return (
        <motion.div key="runtime" initial={{ opacity: 0, x: 20 }} animate={{ opacity: 1, x: 0 }} exit={{ opacity: 0, x: -20 }} className="space-y-10">
            <StepHeader
                title="Hardware and schedule"
                subtitle="Which encoders may run, when, and who gets told."
                className="max-w-3xl space-y-1"
            />

            <section className="max-w-3xl space-y-5">
                <SectionHeader
                    title="Hardware"
                    body="Alchemist uses the encoder it detected. Change this only if the machine has more than one GPU."
                />

                {hardwareInfo ? (
                    <dl className="grid grid-cols-[minmax(9rem,auto)_1fr] gap-x-6 gap-y-1.5">
                        <dt className="text-[13px] text-helios-slate">Detected vendor</dt>
                        <dd className="text-sm text-helios-ink">{vendorLabel(hardwareInfo.vendor)}</dd>
                        <dt className="text-[13px] text-helios-slate">Codec support</dt>
                        <dd className="text-sm text-helios-ink">
                            {hardwareInfo.supported_codecs.length > 0 ? hardwareInfo.supported_codecs.map(formatCodec).join(", ") : "Pending"}
                        </dd>
                    </dl>
                ) : (
                    <Notice tone="info" icon={<AlertCircle size={16} />}>
                        Hardware detection is still running. You can carry on; this updates when it finishes.
                    </Notice>
                )}

                <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                    <LabeledSelect label="Preferred vendor" value={hardware.preferred_vendor ?? ""} onChange={(preferred_vendor) => updateHardware({ preferred_vendor: preferred_vendor || null })} options={[{ value: "", label: "Auto detect" }, { value: "nvidia", label: "NVIDIA" }, { value: "amd", label: "AMD" }, { value: "intel", label: "Intel" }, { value: "apple", label: "Apple" }, { value: "cpu", label: "CPU" }]} />
                    <LabeledSelect
                        label="CPU preset"
                        value={hardware.cpu_preset}
                        onChange={(cpu_preset) => updateHardware({ cpu_preset: cpu_preset as SetupSettings["hardware"]["cpu_preset"] })}
                        options={[{ value: "slow", label: "Slow" }, { value: "medium", label: "Medium" }, { value: "fast", label: "Fast" }, { value: "faster", label: "Faster" }]}
                        helperText="Used when CPU encoding is allowed."
                    />
                </div>

                <div className="divide-y divide-helios-line/20">
                    <ToggleRow title="Allow CPU fallback" body="Use software encoding if the GPU path is unavailable." checked={hardware.allow_cpu_fallback} onChange={(allow_cpu_fallback) => updateHardware({ allow_cpu_fallback })} />
                    <ToggleRow title="Allow CPU encoding" body="Let CPU encoders run even when a GPU is available." checked={hardware.allow_cpu_encoding} onChange={(allow_cpu_encoding) => updateHardware({ allow_cpu_encoding })} />
                </div>

                <details>
                    <summary className="cursor-pointer text-sm font-semibold text-helios-ink">Advanced hardware override</summary>
                    <div className="mt-4">
                        <LabeledInput
                            label="Device path"
                            value={hardware.device_path ?? ""}
                            onChange={(device_path) => updateHardware({ device_path: device_path || null })}
                            placeholder="/dev/dri/renderD128"
                            helperText="Linux only. Leave blank unless a specific render node is needed."
                        />
                    </div>
                </details>
            </section>

            <section className="max-w-3xl space-y-5">
                <SectionHeader
                    title="Schedule"
                    body="With no windows, encoding runs whenever there is work."
                />

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                    <LabeledInput label="Start" type="time" value={scheduleDraft.start_time} onChange={(start_time) => onScheduleDraftChange({ ...scheduleDraft, start_time })} />
                    <LabeledInput label="End" type="time" value={scheduleDraft.end_time} onChange={(end_time) => onScheduleDraftChange({ ...scheduleDraft, end_time })} />
                </div>
                <div className="flex flex-wrap gap-2" role="group" aria-label="Days">
                    {WEEKDAY_OPTIONS.map((day, index) => {
                        const selected = scheduleDraft.days_of_week.includes(index);
                        return (
                            <button
                                key={day}
                                type="button"
                                aria-pressed={selected}
                                onClick={() => onScheduleDraftChange({ ...scheduleDraft, days_of_week: selected ? scheduleDraft.days_of_week.filter((value) => value !== index) : [...scheduleDraft.days_of_week, index].sort() })}
                                className={chip(selected)}
                            >
                                {day}
                            </button>
                        );
                    })}
                </div>
                <button type="button" onClick={addScheduleWindow} disabled={!canAddScheduleWindow} className={addButton}>
                    <Plus size={15} />
                    Add schedule window
                </button>
                {schedule.windows.length > 0 ? (
                    <ul className="divide-y divide-helios-line/20 border-y border-helios-line/20">
                        {schedule.windows.map((window, index) => (
                            <li key={`${window.start_time}-${window.end_time}-${index}`} className="flex items-center justify-between gap-4 py-2.5">
                                <div>
                                    <div className="text-sm text-helios-ink">{window.start_time} to {window.end_time}</div>
                                    <div className="mt-0.5 text-[13px] text-helios-slate">{window.days_of_week.map((day) => WEEKDAY_OPTIONS[day]).join(", ")}</div>
                                </div>
                                <button type="button" onClick={() => onScheduleChange({ windows: schedule.windows.filter((_, current) => current !== index) })} className={removeButton}>
                                    <Trash2 size={13} />
                                    Remove
                                </button>
                            </li>
                        ))}
                    </ul>
                ) : (
                    <p className="text-[13px] text-helios-slate">No windows yet.</p>
                )}
            </section>

            <section className="max-w-3xl space-y-5">
                <SectionHeader
                    title="Notifications"
                    body="Optional. You can set these up later in Settings."
                />
                <ToggleRow title="Enable notifications" body="Send alerts for the events you pick." checked={notifications.enabled} onChange={(enabled) => onNotificationsChange({ ...notifications, enabled })} />

                <div className="grid grid-cols-1 gap-4 lg:grid-cols-[1fr_180px]">
                    <LabeledInput label="Target name" value={notificationDraft.name} onChange={(name) => onNotificationDraftChange({ ...notificationDraft, name })} placeholder="Discord" disabled={!notifications.enabled} />
                    <LabeledSelect label="Type" value={notificationDraft.target_type} onChange={(target_type) => onNotificationDraftChange({ ...notificationDraft, target_type })} options={[{ value: "discord", label: "Discord" }, { value: "webhook", label: "Webhook" }, { value: "gotify", label: "Gotify" }]} disabled={!notifications.enabled} />
                </div>
                <LabeledInput label="Endpoint URL" value={notificationDraft.endpoint_url} onChange={(endpoint_url) => onNotificationDraftChange({ ...notificationDraft, endpoint_url })} placeholder="https://example.com/webhook" disabled={!notifications.enabled} />
                <div className="flex flex-wrap gap-2" role="group" aria-label="Events">
                    {EVENT_OPTIONS.map((eventName) => {
                        const selected = notificationDraft.events.includes(eventName);
                        return (
                            <button
                                key={eventName}
                                type="button"
                                aria-pressed={selected}
                                disabled={!notifications.enabled}
                                onClick={() => onNotificationDraftChange({ ...notificationDraft, events: selected ? notificationDraft.events.filter((candidate) => candidate !== eventName) : [...notificationDraft.events, eventName] })}
                                className={chip(selected)}
                            >
                                {eventName}
                            </button>
                        );
                    })}
                </div>
                <button type="button" onClick={addNotificationTarget} disabled={!canAddNotificationTarget} className={addButton}>
                    <Plus size={15} />
                    Add notification target
                </button>
                {notifications.targets.length > 0 ? (
                    <ul className="divide-y divide-helios-line/20 border-y border-helios-line/20">
                        {notifications.targets.map((target, index) => (
                            <li key={`${target.name}-${target.endpoint_url}-${index}`} className="flex items-center justify-between gap-4 py-2.5">
                                <div className="min-w-0">
                                    <div className="text-sm text-helios-ink">{target.name}</div>
                                    <div className="mt-0.5 truncate text-[13px] text-helios-slate" title={target.endpoint_url}>{target.endpoint_url}</div>
                                </div>
                                <button type="button" onClick={() => onNotificationsChange({ ...notifications, targets: notifications.targets.filter((_, current) => current !== index) })} className={removeButton}>
                                    <Trash2 size={13} />
                                    Remove
                                </button>
                            </li>
                        ))}
                    </ul>
                ) : (
                    <p className="text-[13px] text-helios-slate">No targets yet.</p>
                )}
            </section>
        </motion.div>
    );
}
