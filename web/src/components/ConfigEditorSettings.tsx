import { useEffect, useState } from "react";
import { CheckCircle2, RefreshCw } from "lucide-react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import Button from "./ui/Button";
import SkeletonList from "./ui/Skeleton";

interface SettingsConfigResponse {
    raw_toml: string;
    source_of_truth: string;
    projection_status: string;
}

interface ConfigValidationResponse {
    valid: boolean;
    warnings: string[];
    summary: {
        output_codec: string;
        replace_strategy: string;
        output_root_set: boolean;
        delete_source: boolean;
        watch_dirs: number;
        notification_targets: number;
        schedule_windows: number;
    };
}

export default function ConfigEditorSettings() {
    const [rawToml, setRawToml] = useState("");
    const [sourceOfTruth, setSourceOfTruth] = useState("toml");
    const [projectionStatus, setProjectionStatus] = useState("unknown");
    const [validation, setValidation] = useState<ConfigValidationResponse | null>(null);
    const [loading, setLoading] = useState(true);
    const [saving, setSaving] = useState(false);
    const [validating, setValidating] = useState(false);
    const [error, setError] = useState("");

    const fetchConfig = async () => {
        try {
            const data = await apiJson<SettingsConfigResponse>("/api/settings/config");
            setRawToml(data.raw_toml);
            setSourceOfTruth(data.source_of_truth);
            setProjectionStatus(data.projection_status);
            setError("");
        } catch (err) {
            setError(isApiError(err) ? err.message : "Unable to load config file.");
        } finally {
            setLoading(false);
        }
    };

    useEffect(() => {
        void fetchConfig();
    }, []);

    const handleValidate = async () => {
        setValidating(true);
        setError("");
        try {
            const result = await apiJson<ConfigValidationResponse>("/api/settings/config/validate", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ raw_toml: rawToml }),
            });
            setValidation(result);
        } catch (err) {
            setValidation(null);
            setError(isApiError(err) ? err.message : "Config validation failed.");
        } finally {
            setValidating(false);
        }
    };

    const handleSave = async () => {
        setSaving(true);
        setError("");
        try {
            await apiAction("/api/settings/config", {
                method: "PUT",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({ raw_toml: rawToml }),
            });
            showToast({
                kind: "success",
                title: "Config",
                message: "TOML saved and synchronized.",
            });
            await fetchConfig();
            setValidation(null);
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to save TOML.";
            setError(message);
            showToast({ kind: "error", title: "Config", message });
        } finally {
            setSaving(false);
        }
    };

    if (loading) {
        return <SkeletonList count={1} itemClassName="h-[520px] w-full" />;
    }

    return (
        <div className="space-y-4" aria-live="polite">
            <div className="flex flex-wrap items-center justify-between gap-4">
                <div className="space-y-1 text-[13px] text-helios-slate">
                    <p>
                        The raw config file. Source: <span className="font-mono text-helios-ink">{sourceOfTruth}</span>
                        {" · "}Sync: <span className="font-mono text-helios-ink">{projectionStatus}</span>
                    </p>
                    <p>
                        Saved secrets (tokens, passwords, webhook URLs, API keys) show as{" "}
                        <span className="font-mono text-helios-ink">********</span> and are kept when saved
                        unchanged. Re-enter a secret when you change the URL or host it is sent to.
                    </p>
                </div>
                <button
                    type="button"
                    onClick={() => void fetchConfig()}
                    className="inline-flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-sm text-helios-slate transition-colors hover:bg-helios-surface-soft hover:text-helios-ink"
                >
                    <RefreshCw size={14} />
                    Reload
                </button>
            </div>

            {error && (
                <div className="rounded-md border border-status-error/30 bg-status-error/10 px-3 py-2 text-sm text-status-error">
                    {error}
                </div>
            )}

            <textarea
                aria-label="Raw TOML config"
                value={rawToml}
                onChange={(e) => {
                    setRawToml(e.target.value);
                    setValidation(null);
                }}
                className="min-h-[520px] w-full rounded-md border border-helios-line bg-helios-main px-4 py-3 font-mono text-sm leading-6 text-helios-ink outline-none focus:border-helios-solar"
                spellCheck={false}
            />

            {validation && (
                <section aria-labelledby="config-validation-title" className="space-y-3 pt-2">
                    <h3 id="config-validation-title" className="flex items-center gap-2 text-sm font-semibold text-helios-ink">
                        <CheckCircle2 size={16} className="text-status-success" />
                        Validation passed
                    </h3>
                    <dl className="flex flex-wrap gap-x-8 gap-y-2 text-sm">
                        <SummaryItem label="Codec" value={validation.summary.output_codec} />
                        <SummaryItem label="Replace" value={validation.summary.replace_strategy} />
                        <SummaryItem label="Watch dirs" value={String(validation.summary.watch_dirs)} />
                        <SummaryItem label="Notifications" value={String(validation.summary.notification_targets)} />
                    </dl>
                    {validation.warnings.length > 0 ? (
                        <ul className="list-disc space-y-1 pl-5 text-sm text-status-warning">
                            {validation.warnings.map((warning) => (
                                <li key={warning}>{warning}</li>
                            ))}
                        </ul>
                    ) : (
                        <p className="text-[13px] text-helios-slate">No risky file or library settings found.</p>
                    )}
                </section>
            )}

            <div className="flex flex-wrap justify-end gap-2">
                <Button
                    onClick={() => void handleValidate()}
                    disabled={validating || saving}
                    variant="secondary"
                >
                    {validating ? "Validating..." : "Validate"}
                </Button>
                <Button
                    onClick={() => void handleSave()}
                    disabled={saving}
                >
                    {saving ? "Saving..." : "Validate and apply"}
                </Button>
            </div>
        </div>
    );
}

function SummaryItem({ label, value }: { label: string; value: string }) {
    return (
        <div>
            <dt className="text-helios-slate">{label}</dt>
            <dd className="font-mono text-helios-ink">{value}</dd>
        </div>
    );
}
