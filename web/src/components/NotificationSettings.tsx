import { useEffect, useId, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import ConfirmDialog from "./ui/ConfirmDialog";
import Button from "./ui/Button";
import SkeletonList from "./ui/Skeleton";
import { ToggleSwitch } from "./ui/FormControls";

type NotificationTargetType =
    | "discord_webhook"
    | "discord_bot"
    | "gotify"
    | "ntfy"
    | "webhook"
    | "telegram"
    | "email";

interface NotificationTarget {
    id: number;
    name: string;
    target_type: NotificationTargetType;
    config_json: Record<string, unknown>;
    events: string[];
    enabled: boolean;
    created_at: string;
}

interface NotificationsSettingsResponse {
    daily_summary_time_local: string;
    quiet_hours_enabled?: boolean;
    quiet_hours_start_local?: string;
    quiet_hours_end_local?: string;
    targets: NotificationTarget[];
}

interface LegacyNotificationTarget {
    id: number;
    name: string;
    target_type: "discord" | "gotify" | "webhook";
    endpoint_url: string;
    auth_token: string | null;
    events: string;
    enabled: boolean;
    created_at?: string;
}

const TARGET_TYPES: Array<{ value: NotificationTargetType; label: string }> = [
    { value: "discord_webhook", label: "Discord webhook" },
    { value: "discord_bot", label: "Discord bot" },
    { value: "gotify", label: "Gotify" },
    { value: "ntfy", label: "ntfy" },
    { value: "webhook", label: "Webhook" },
    { value: "telegram", label: "Telegram" },
    { value: "email", label: "Email" },
];

const EVENT_OPTIONS = [
    "encode.queued",
    "encode.started",
    "encode.completed",
    "encode.failed",
    "scan.completed",
    "engine.idle",
    "disk.space_low",
    "daily.summary",
];

function targetSummary(target: NotificationTarget): string {
    const config = target.config_json;
    switch (target.target_type) {
        case "discord_webhook":
            return String(config.webhook_url ?? "");
        case "discord_bot":
            return `channel ${String(config.channel_id ?? "")}`;
        case "gotify":
            return String(config.server_url ?? "");
        case "ntfy":
            return `${String(config.server_url ?? "")}/${String(config.topic ?? "")}`;
        case "webhook":
            return String(config.url ?? "");
        case "telegram":
            return `chat ${String(config.chat_id ?? "")}`;
        case "email":
            return String((config.to_addresses as string[] | undefined)?.join(", ") ?? "");
        default:
            return "";
    }
}

function normalizeTarget(target: NotificationTarget | LegacyNotificationTarget): NotificationTarget {
    if ("config_json" in target) {
        return target;
    }

    const normalizedType: NotificationTargetType =
        target.target_type === "discord" ? "discord_webhook" : target.target_type;
    const config_json =
        normalizedType === "discord_webhook"
            ? { webhook_url: target.endpoint_url }
            : normalizedType === "gotify"
              ? { server_url: target.endpoint_url, app_token: target.auth_token ?? "" }
              : { url: target.endpoint_url, auth_token: target.auth_token ?? "" };

    return {
        id: target.id,
        name: target.name,
        target_type: normalizedType,
        config_json,
        events: JSON.parse(target.events),
        enabled: target.enabled,
        created_at: target.created_at ?? new Date().toISOString(),
    };
}

function defaultConfigForType(type: NotificationTargetType): Record<string, unknown> {
    switch (type) {
        case "discord_webhook":
            return { webhook_url: "" };
        case "discord_bot":
            return { bot_token: "", channel_id: "" };
        case "gotify":
            return { server_url: "", app_token: "" };
        case "ntfy":
            return { server_url: "", topic: "", access_token: "" };
        case "webhook":
            return { url: "", auth_token: "" };
        case "telegram":
            return { bot_token: "", chat_id: "" };
        case "email":
            return {
                smtp_host: "",
                smtp_port: 587,
                username: "",
                password: "",
                from_address: "",
                to_addresses: [""],
                security: "starttls",
            };
    }
}

export default function NotificationSettings() {
    const [targets, setTargets] = useState<NotificationTarget[]>([]);
    const [dailySummaryTime, setDailySummaryTime] = useState("09:00");
    const [quietHoursEnabled, setQuietHoursEnabled] = useState(false);
    const [quietHoursStart, setQuietHoursStart] = useState("22:00");
    const [quietHoursEnd, setQuietHoursEnd] = useState("08:00");
    const [loading, setLoading] = useState(true);
    const [savingSchedule, setSavingSchedule] = useState(false);
    const [testingId, setTestingId] = useState<number | null>(null);
    const [error, setError] = useState<string | null>(null);

    const [showForm, setShowForm] = useState(false);
    const [draftName, setDraftName] = useState("");
    const [draftType, setDraftType] = useState<NotificationTargetType>("discord_webhook");
    const [draftConfig, setDraftConfig] = useState<Record<string, unknown>>(defaultConfigForType("discord_webhook"));
    const [draftEvents, setDraftEvents] = useState<string[]>(["encode.completed", "encode.failed"]);
    const [pendingDeleteId, setPendingDeleteId] = useState<number | null>(null);

    useEffect(() => {
        void fetchTargets();
    }, []);

    const fetchTargets = async () => {
        try {
            const data = await apiJson<NotificationsSettingsResponse | LegacyNotificationTarget[]>(
                "/api/settings/notifications",
            );
            if (Array.isArray(data)) {
                setTargets(data.map(normalizeTarget));
                setDailySummaryTime("09:00");
                setQuietHoursEnabled(false);
                setQuietHoursStart("22:00");
                setQuietHoursEnd("08:00");
            } else {
                setTargets(data.targets.map(normalizeTarget));
                setDailySummaryTime(data.daily_summary_time_local);
                setQuietHoursEnabled(data.quiet_hours_enabled ?? false);
                setQuietHoursStart(data.quiet_hours_start_local ?? "22:00");
                setQuietHoursEnd(data.quiet_hours_end_local ?? "08:00");
            }
            setError(null);
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to load notification targets";
            setError(message);
        } finally {
            setLoading(false);
        }
    };

    const saveNotificationSettings = async () => {
        setSavingSchedule(true);
        try {
            await apiAction("/api/settings/notifications", {
                method: "PUT",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                    daily_summary_time_local: dailySummaryTime,
                    quiet_hours_enabled: quietHoursEnabled,
                    quiet_hours_start_local: quietHoursStart,
                    quiet_hours_end_local: quietHoursEnd,
                }),
            });
            await fetchTargets();
            showToast({
                kind: "success",
                title: "Notifications",
                message: "Notification timing saved.",
            });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to save notification schedule settings";
            setError(message);
            showToast({ kind: "error", title: "Notifications", message });
        } finally {
            setSavingSchedule(false);
        }
    };

    const resetDraft = (type: NotificationTargetType = "discord_webhook") => {
        setDraftName("");
        setDraftType(type);
        setDraftConfig(defaultConfigForType(type));
        setDraftEvents(["encode.completed", "encode.failed"]);
    };

    const handleAdd = async (e: React.FormEvent) => {
        e.preventDefault();
        try {
            await apiAction("/api/settings/notifications", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                    name: draftName,
                    target_type: draftType,
                    config_json: draftConfig,
                    events: draftEvents,
                    enabled: true,
                }),
            });
            setShowForm(false);
            resetDraft();
            setError(null);
            await fetchTargets();
            showToast({ kind: "success", title: "Notifications", message: "Target added." });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to add notification target";
            setError(message);
            showToast({ kind: "error", title: "Notifications", message });
        }
    };

    const handleDelete = async (id: number) => {
        try {
            await apiAction(`/api/settings/notifications/${id}`, { method: "DELETE" });
            setError(null);
            await fetchTargets();
            showToast({ kind: "success", title: "Notifications", message: "Target removed." });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to remove target";
            setError(message);
            showToast({ kind: "error", title: "Notifications", message });
        }
    };

    const handleTest = async (target: NotificationTarget) => {
        setTestingId(target.id);
        try {
            await apiAction("/api/settings/notifications/test", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                    name: target.name,
                    target_type: target.target_type,
                    config_json: target.config_json,
                    events: target.events,
                    enabled: target.enabled,
                }),
            });
            showToast({ kind: "success", title: "Notifications", message: "Test notification sent." });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Test notification failed";
            setError(message);
            showToast({ kind: "error", title: "Notifications", message });
        } finally {
            setTestingId(null);
        }
    };

    const toggleEvent = (evt: string) => {
        setDraftEvents((current) =>
            current.includes(evt)
                ? current.filter((candidate) => candidate !== evt)
                : [...current, evt],
        );
    };

    const setConfigField = (key: string, value: unknown) => {
        setDraftConfig((current) => ({ ...current, [key]: value }));
    };

    return (
        <div className="space-y-8" aria-live="polite">
            {error && (
                <div className="rounded-md border border-status-error/30 bg-status-error/10 px-3 py-2 text-sm text-status-error">
                    {error}
                </div>
            )}

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">Timing</h3>
                <div className="space-y-1.5">
                    <label htmlFor="notif-daily-summary" className="text-sm text-helios-slate">Daily summary time</label>
                    <input
                        id="notif-daily-summary"
                        type="time"
                        value={dailySummaryTime}
                        onChange={(event) => setDailySummaryTime(event.target.value)}
                        className={`${FIELD_CLASS} max-w-[10rem]`}
                    />
                    <p className="text-[13px] text-helios-slate">
                        One send time for every target that has daily summaries turned on.
                    </p>
                </div>
                <div className="space-y-3">
                    <div className="flex items-start justify-between gap-4">
                        <div>
                            <p className="text-sm font-medium text-helios-ink">Quiet hours</p>
                            <p className="mt-0.5 text-[13px] text-helios-slate">
                                Hold back non-critical notifications during this window.
                            </p>
                        </div>
                        <ToggleSwitch
                            checked={quietHoursEnabled}
                            onChange={setQuietHoursEnabled}
                            label="Quiet hours"
                        />
                    </div>
                    <div className="grid max-w-sm grid-cols-2 gap-3">
                        <div className="space-y-1.5">
                            <label htmlFor="notif-quiet-start" className="text-sm text-helios-slate">Start</label>
                            <input
                                id="notif-quiet-start"
                                type="time"
                                value={quietHoursStart}
                                onChange={(event) => setQuietHoursStart(event.target.value)}
                                disabled={!quietHoursEnabled}
                                className={FIELD_CLASS}
                            />
                        </div>
                        <div className="space-y-1.5">
                            <label htmlFor="notif-quiet-end" className="text-sm text-helios-slate">End</label>
                            <input
                                id="notif-quiet-end"
                                type="time"
                                value={quietHoursEnd}
                                onChange={(event) => setQuietHoursEnd(event.target.value)}
                                disabled={!quietHoursEnabled}
                                className={FIELD_CLASS}
                            />
                        </div>
                    </div>
                </div>
                <Button
                    onClick={() => void saveNotificationSettings()}
                    disabled={savingSchedule}
                >
                    {savingSchedule ? "Saving..." : "Save timing"}
                </Button>
            </section>

            <section className="space-y-4">
                <div className="flex items-center justify-between gap-4">
                    <h3 className="text-sm font-semibold text-helios-ink">Targets</h3>
                    <button
                        type="button"
                        onClick={() => setShowForm((current) => !current)}
                        className="inline-flex items-center gap-1.5 rounded-md border border-helios-line/30 px-3 py-1.5 text-sm text-helios-ink transition-colors hover:bg-helios-surface-soft"
                    >
                        {!showForm && <Plus size={14} />}
                        {showForm ? "Cancel" : "Add target"}
                    </button>
                </div>

                {showForm && (
                    <form onSubmit={handleAdd} className="space-y-4 border-b border-helios-line/20 pb-6">
                        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                            <div className="space-y-1.5">
                                <label htmlFor="notif-target-name" className="text-sm text-helios-slate">Name</label>
                                <input
                                    id="notif-target-name"
                                    value={draftName}
                                    onChange={(event) => setDraftName(event.target.value)}
                                    className={FIELD_CLASS}
                                    placeholder="My Discord"
                                    required
                                />
                            </div>
                            <div className="space-y-1.5">
                                <label htmlFor="notif-target-type" className="text-sm text-helios-slate">Type</label>
                                <select
                                    id="notif-target-type"
                                    value={draftType}
                                    onChange={(event) => {
                                        const nextType = event.target.value as NotificationTargetType;
                                        setDraftType(nextType);
                                        setDraftConfig(defaultConfigForType(nextType));
                                    }}
                                    className={FIELD_CLASS}
                                >
                                    {TARGET_TYPES.map((type) => (
                                        <option key={type.value} value={type.value}>
                                            {type.label}
                                        </option>
                                    ))}
                                </select>
                            </div>
                        </div>

                        {draftType === "discord_webhook" && (
                            <TextField
                                label="Webhook URL"
                                value={String(draftConfig.webhook_url ?? "")}
                                onChange={(value) => setConfigField("webhook_url", value)}
                                placeholder="https://discord.com/api/webhooks/..."
                            />
                        )}

                        {draftType === "discord_bot" && (
                            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                                <TextField
                                    label="Bot token"
                                    value={String(draftConfig.bot_token ?? "")}
                                    onChange={(value) => setConfigField("bot_token", value)}
                                    placeholder="Discord bot token"
                                />
                                <TextField
                                    label="Channel ID"
                                    value={String(draftConfig.channel_id ?? "")}
                                    onChange={(value) => setConfigField("channel_id", value)}
                                    placeholder="123456789012345678"
                                />
                            </div>
                        )}

                        {draftType === "gotify" && (
                            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                                <TextField
                                    label="Server URL"
                                    value={String(draftConfig.server_url ?? "")}
                                    onChange={(value) => setConfigField("server_url", value)}
                                    placeholder="https://gotify.example.com/message"
                                />
                                <TextField
                                    label="App token"
                                    value={String(draftConfig.app_token ?? "")}
                                    onChange={(value) => setConfigField("app_token", value)}
                                    placeholder="Gotify app token"
                                />
                            </div>
                        )}

                        {draftType === "ntfy" && (
                            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                                <TextField
                                    label="Server URL"
                                    value={String(draftConfig.server_url ?? "")}
                                    onChange={(value) => setConfigField("server_url", value)}
                                    placeholder="https://ntfy.sh"
                                />
                                <TextField
                                    label="Topic"
                                    value={String(draftConfig.topic ?? "")}
                                    onChange={(value) => setConfigField("topic", value)}
                                    placeholder="alchemist-alerts"
                                />
                                <TextField
                                    label="Access token (optional)"
                                    value={String(draftConfig.access_token ?? "")}
                                    onChange={(value) => setConfigField("access_token", value)}
                                    placeholder="ntfy access token"
                                />
                            </div>
                        )}

                        {draftType === "webhook" && (
                            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                                <TextField
                                    label="Endpoint URL"
                                    value={String(draftConfig.url ?? "")}
                                    onChange={(value) => setConfigField("url", value)}
                                    placeholder="https://example.com/webhook"
                                />
                                <TextField
                                    label="Bearer token (optional)"
                                    value={String(draftConfig.auth_token ?? "")}
                                    onChange={(value) => setConfigField("auth_token", value)}
                                    placeholder="Bearer token"
                                />
                            </div>
                        )}

                        {draftType === "telegram" && (
                            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                                <TextField
                                    label="Bot token"
                                    value={String(draftConfig.bot_token ?? "")}
                                    onChange={(value) => setConfigField("bot_token", value)}
                                    placeholder="Telegram bot token"
                                />
                                <TextField
                                    label="Chat ID"
                                    value={String(draftConfig.chat_id ?? "")}
                                    onChange={(value) => setConfigField("chat_id", value)}
                                    placeholder="Telegram chat ID"
                                />
                            </div>
                        )}

                        {draftType === "email" && (
                            <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                                <TextField
                                    label="SMTP host"
                                    value={String(draftConfig.smtp_host ?? "")}
                                    onChange={(value) => setConfigField("smtp_host", value)}
                                    placeholder="smtp.example.com"
                                />
                                <TextField
                                    label="SMTP port"
                                    value={String(draftConfig.smtp_port ?? 587)}
                                    onChange={(value) => setConfigField("smtp_port", Number(value))}
                                    placeholder="587"
                                />
                                <TextField
                                    label="Username"
                                    value={String(draftConfig.username ?? "")}
                                    onChange={(value) => setConfigField("username", value)}
                                    placeholder="Optional"
                                />
                                <TextField
                                    label="Password"
                                    value={String(draftConfig.password ?? "")}
                                    onChange={(value) => setConfigField("password", value)}
                                    placeholder="Optional"
                                />
                                <TextField
                                    label="From address"
                                    value={String(draftConfig.from_address ?? "")}
                                    onChange={(value) => setConfigField("from_address", value)}
                                    placeholder="alchemist@example.com"
                                />
                                <TextField
                                    label="To addresses"
                                    value={Array.isArray(draftConfig.to_addresses) ? String((draftConfig.to_addresses as string[]).join(", ")) : ""}
                                    onChange={(value) =>
                                        setConfigField(
                                            "to_addresses",
                                            value
                                                .split(",")
                                                .map((candidate) => candidate.trim())
                                                .filter(Boolean),
                                        )
                                    }
                                    placeholder="ops@example.com, alerts@example.com"
                                />
                                <div className="space-y-1.5">
                                    <label htmlFor="notif-email-security" className="text-sm text-helios-slate">Security</label>
                                    <select
                                        id="notif-email-security"
                                        value={String(draftConfig.security ?? "starttls")}
                                        onChange={(event) => setConfigField("security", event.target.value)}
                                        className={FIELD_CLASS}
                                    >
                                        <option value="starttls">STARTTLS</option>
                                        <option value="tls">TLS / SMTPS</option>
                                        <option value="none">None</option>
                                    </select>
                                </div>
                            </div>
                        )}

                        <fieldset className="space-y-2">
                            <legend className="text-sm text-helios-slate">Events</legend>
                            <div className="flex flex-wrap gap-x-5 gap-y-2">
                                {EVENT_OPTIONS.map((evt) => (
                                    <label key={evt} className="inline-flex items-center gap-2 font-mono text-[13px] text-helios-ink">
                                        <input
                                            type="checkbox"
                                            checked={draftEvents.includes(evt)}
                                            onChange={() => toggleEvent(evt)}
                                            className="accent-helios-solar"
                                        />
                                        {evt}
                                    </label>
                                ))}
                            </div>
                        </fieldset>

                        <Button type="submit">Save target</Button>
                    </form>
                )}

                {loading ? (
                    <SkeletonList count={3} itemClassName="h-16 w-full" />
                ) : targets.length === 0 ? (
                    <p className="text-sm text-helios-slate">No targets yet.</p>
                ) : (
                    <ul className="divide-y divide-helios-line/20 rounded-md border border-helios-line/30">
                        {targets.map((target) => (
                            <li key={target.id} className="flex items-start justify-between gap-4 px-4 py-3">
                                <div className="min-w-0 space-y-0.5">
                                    <p className="text-sm font-medium text-helios-ink">{target.name}</p>
                                    <p className="break-all text-[13px] text-helios-slate">
                                        {TARGET_TYPES.find((type) => type.value === target.target_type)?.label ?? target.target_type}
                                        {targetSummary(target) ? ` · ${targetSummary(target)}` : ""}
                                    </p>
                                    <p className="font-mono text-xs text-helios-slate">
                                        {target.events.join(", ")}
                                    </p>
                                </div>
                                <div className="flex shrink-0 items-center gap-1">
                                    <button
                                        type="button"
                                        onClick={() => void handleTest(target)}
                                        disabled={testingId === target.id}
                                        className="rounded-md px-2.5 py-1.5 text-sm text-helios-slate transition-colors hover:bg-helios-surface-soft hover:text-helios-ink disabled:opacity-60"
                                        title="Test notification"
                                    >
                                        {testingId === target.id ? "Sending..." : "Test"}
                                    </button>
                                    <button
                                        type="button"
                                        onClick={() => setPendingDeleteId(target.id)}
                                        className="rounded-md p-2 text-helios-slate transition-colors hover:bg-helios-surface-soft hover:text-status-error"
                                        aria-label={`Delete notification target ${target.name}`}
                                    >
                                        <Trash2 size={15} />
                                    </button>
                                </div>
                            </li>
                        ))}
                    </ul>
                )}
            </section>

            <ConfirmDialog
                open={pendingDeleteId !== null}
                title="Remove notification target"
                description="Remove this notification target?"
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

const FIELD_CLASS =
    "w-full rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 text-sm text-helios-ink outline-none focus:border-helios-solar disabled:opacity-60";

function TextField({
    label,
    value,
    onChange,
    placeholder,
}: {
    label: string;
    value: string;
    onChange: (value: string) => void;
    placeholder: string;
}) {
    const id = useId();
    return (
        <div className="space-y-1.5">
            <label htmlFor={id} className="text-sm text-helios-slate">{label}</label>
            <input
                id={id}
                value={value}
                onChange={(event) => onChange(event.target.value)}
                className={FIELD_CLASS}
                placeholder={placeholder}
            />
        </div>
    );
}
