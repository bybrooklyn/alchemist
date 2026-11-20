import { useEffect, useState } from "react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import { ToggleRow } from "./ui/FormControls";
import Button from "./ui/Button";
import SkeletonList from "./ui/Skeleton";

interface SettingsBundleResponse {
    settings: {
        quality: {
            enable_vmaf: boolean;
            min_vmaf_score: number;
            revert_on_low_quality: boolean;
        };
        [key: string]: unknown;
    };
    source_of_truth: string;
    projection_status: string;
}

export default function QualitySettings() {
    const [bundle, setBundle] = useState<SettingsBundleResponse | null>(null);
    const [loading, setLoading] = useState(true);
    const [saving, setSaving] = useState(false);
    const [error, setError] = useState("");

    const fetchBundle = async () => {
        try {
            const data = await apiJson<SettingsBundleResponse>("/api/settings/bundle");
            setBundle(data);
            setError("");
        } catch (err) {
            setError(isApiError(err) ? err.message : "Unable to load quality settings.");
        } finally {
            setLoading(false);
        }
    };

    useEffect(() => {
        void fetchBundle();
    }, []);

    const handleSave = async () => {
        if (!bundle) return;
        setSaving(true);
        try {
            await apiAction("/api/settings/bundle", {
                method: "PUT",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify(bundle.settings),
            });
            showToast({ kind: "success", title: "Quality", message: "Quality settings saved." });
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to save quality settings.";
            setError(message);
            showToast({ kind: "error", title: "Quality", message });
        } finally {
            setSaving(false);
        }
    };

    if (loading) {
        return <SkeletonList count={4} itemClassName="h-10 w-full" />;
    }

    if (!bundle) {
        return <div className="text-sm text-status-error">Failed to load quality settings.</div>;
    }

    const quality = bundle.settings.quality;
    const setQuality = (updates: Partial<SettingsBundleResponse["settings"]["quality"]>) =>
        setBundle({
            ...bundle,
            settings: {
                ...bundle.settings,
                quality: { ...quality, ...updates },
            },
        });

    return (
        <div className="space-y-8" aria-live="polite">
            {error && (
                <div className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                    {error}
                </div>
            )}

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">Quality check</h3>
                <div className="divide-y divide-helios-line/20">
                    <ToggleRow
                        title="Measure VMAF"
                        body={<>Score each encode after it finishes. <a href="/help/quality" className="text-helios-solar hover:underline">How quality checks work</a></>}
                        checked={quality.enable_vmaf}
                        onChange={(checked) => setQuality({ enable_vmaf: checked })}
                    />
                    <ToggleRow
                        title="Keep the source on low quality"
                        body="Throw away the encode if its score is below the minimum."
                        checked={quality.revert_on_low_quality}
                        onChange={(checked) => setQuality({ revert_on_low_quality: checked })}
                    />
                </div>
                <div className="space-y-1.5">
                    <label htmlFor="quality-min-vmaf" className="block text-sm text-helios-slate">Minimum VMAF score</label>
                    <input
                        id="quality-min-vmaf"
                        type="number"
                        min="0"
                        max="100"
                        step="0.5"
                        value={quality.min_vmaf_score}
                        onChange={(e) => setQuality({ min_vmaf_score: parseFloat(e.target.value) || 0 })}
                        className="w-full max-w-[10rem] rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 text-sm text-helios-ink outline-none focus:border-helios-solar"
                    />
                </div>
            </section>

            <div className="flex justify-end border-t border-helios-line/20 pt-4">
                <Button
                    onClick={() => void handleSave()}
                    disabled={saving}
                >
                    {saving ? "Saving..." : "Save settings"}
                </Button>
            </div>
        </div>
    );
}
