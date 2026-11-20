import { useState, useEffect } from "react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import Button from "./ui/Button";

interface FileSettings {
    delete_source: boolean;
    output_extension: string;
    output_suffix: string;
    replace_strategy: string;
    output_root: string | null;
}

export default function FileSettings() {
    const [settings, setSettings] = useState<FileSettings>({
        delete_source: false,
        output_extension: "mkv",
        output_suffix: "-alchemist",
        replace_strategy: "keep",
        output_root: null,
    });
    const [savedSettings, setSavedSettings] = useState<FileSettings | null>(null);
    const [loading, setLoading] = useState(true);
    const [saving, setSaving] = useState(false);
    const [error, setError] = useState<string | null>(null);

    useEffect(() => {
        void fetchSettings();
    }, []);

    const fetchSettings = async () => {
        try {
            const data = await apiJson<FileSettings>("/api/settings/files");
            setSettings(data);
            setSavedSettings(data);
            setError(null);
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to load file settings";
            setError(message);
        } finally {
            setLoading(false);
        }
    };

    const handleSave = async () => {
        setSaving(true);
        setError(null);
        try {
            await apiAction("/api/settings/files", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify(settings),
            });
            setSavedSettings(settings);
            showToast({ kind: "success", title: "Files", message: "File settings saved." });
        } catch (e) {
            const message = isApiError(e) ? e.message : "Failed to save file settings";
            setError(message);
            showToast({ kind: "error", title: "Files", message });
        } finally {
            setSaving(false);
        }
    };

    const impactRows = buildImpactRows(savedSettings, settings);
    const fieldClass = "w-full rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 text-sm text-helios-ink outline-none focus:border-helios-solar";

    return (
        <div className="space-y-8" aria-live="polite">
            {error && (
                <div className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                    {error}
                </div>
            )}

            {loading ? (
                <div className="text-sm text-helios-slate">Loading settings…</div>
            ) : (
                <>
                    <section className="space-y-4">
                        <h3 className="text-sm font-semibold text-helios-ink">Output names</h3>
                        <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
                            <div className="space-y-1.5">
                                <label htmlFor="files-output-suffix" className="block text-sm text-helios-slate">Output suffix</label>
                                <input
                                    id="files-output-suffix"
                                    type="text"
                                    value={settings.output_suffix}
                                    onChange={e => setSettings({ ...settings, output_suffix: e.target.value })}
                                    className={`${fieldClass} font-mono`}
                                    placeholder="-alchemist"
                                />
                                <p className="text-[13px] text-helios-slate">
                                    e.g. video<span className="text-helios-ink">{settings.output_suffix}</span>.{settings.output_extension}
                                </p>
                            </div>
                            <div className="space-y-1.5">
                                <label htmlFor="files-output-extension" className="block text-sm text-helios-slate">Extension</label>
                                <select
                                    id="files-output-extension"
                                    value={settings.output_extension}
                                    onChange={e => setSettings({ ...settings, output_extension: e.target.value })}
                                    className={`${fieldClass} font-mono`}
                                >
                                    <option value="mkv">mkv</option>
                                    <option value="mp4">mp4</option>
                                </select>
                            </div>
                        </div>
                    </section>

                    <section className="space-y-4">
                        <h3 className="text-sm font-semibold text-helios-ink">Where outputs go</h3>
                        <div className="space-y-1.5">
                            <label htmlFor="files-output-root" className="block text-sm text-helios-slate">Output root</label>
                            <input
                                id="files-output-root"
                                type="text"
                                value={settings.output_root ?? ""}
                                onChange={e => setSettings({ ...settings, output_root: e.target.value || null })}
                                className={`${fieldClass} font-mono`}
                                placeholder="Optional mirrored output directory"
                            />
                            <p className="text-[13px] text-helios-slate">
                                Leave blank to write next to the source. When set, the source folder layout is mirrored here.
                            </p>
                        </div>
                        <div className="space-y-1.5">
                            <label htmlFor="files-replace-strategy" className="block text-sm text-helios-slate">Existing output policy</label>
                            <select
                                id="files-replace-strategy"
                                value={settings.replace_strategy}
                                onChange={e => setSettings({ ...settings, replace_strategy: e.target.value })}
                                className={fieldClass}
                            >
                                <option value="keep">Keep existing output</option>
                                <option value="replace">Replace after verified success</option>
                            </select>
                            <p className="text-[13px] text-helios-slate">
                                Replace writes to a temporary file and swaps it in only after every check passes.
                            </p>
                        </div>
                    </section>

                    <section className="space-y-3">
                        <h3 className="text-sm font-semibold text-helios-ink">Source files</h3>
                        <label className="flex cursor-pointer items-start gap-3">
                            <input
                                type="checkbox"
                                checked={settings.delete_source}
                                onChange={e => setSettings({ ...settings, delete_source: e.target.checked })}
                                className="mt-0.5 rounded border-helios-line/30 accent-helios-solar"
                            />
                            <span>
                                <span className="block text-sm font-medium text-helios-ink">Delete source file after success</span>
                                <span className="mt-0.5 block text-[13px] text-status-error">
                                    The original is removed for good once the output passes its checks. This cannot be undone.
                                </span>
                            </span>
                        </label>
                    </section>

                    <section aria-labelledby="file-settings-impact-title" className="space-y-2">
                        <h3 id="file-settings-impact-title" className="text-sm font-semibold text-helios-ink">
                            Impact
                        </h3>
                        <ul className="list-disc space-y-1 pl-5 text-[13px] leading-5 text-helios-slate marker:text-helios-slate">
                            {impactRows.map((row) => (
                                <li key={row}>{row}</li>
                            ))}
                        </ul>
                    </section>

                    <div className="flex justify-end border-t border-helios-line/20 pt-4">
                        <Button onClick={handleSave} disabled={saving}>
                            {saving ? "Saving..." : "Save settings"}
                        </Button>
                    </div>
                </>
            )}
        </div>
    );
}

function buildImpactRows(saved: FileSettings | null, current: FileSettings): string[] {
    if (!saved) {
        return ["Impact summary loads after current file settings are available."];
    }

    const rows: string[] = [];

    if (
        saved.output_suffix !== current.output_suffix ||
        saved.output_extension !== current.output_extension
    ) {
        rows.push("Output naming changes apply to future planned jobs only.");
    }

    if (saved.output_root !== current.output_root) {
        rows.push(
            current.output_root
                ? `New outputs will be mirrored under ${current.output_root}.`
                : "New outputs will be written beside source files."
        );
    }

    if (saved.replace_strategy !== current.replace_strategy) {
        rows.push(
            current.replace_strategy === "replace"
                ? "Existing output files may be replaced after verified success."
                : "Existing output files will be preserved."
        );
    }

    if (saved.delete_source !== current.delete_source) {
        rows.push(
            current.delete_source
                ? "Delete source affects future successful transcodes and permanently removes originals."
                : "Source files will be preserved after future transcodes."
        );
    }

    if (rows.length === 0) {
        rows.push("No file-setting changes are staged.");
    }

    rows.push("Active jobs keep the plan they already started.");
    rows.push("Queued and future jobs use these settings when they are planned; this does not re-analyze existing history.");

    return rows;
}
