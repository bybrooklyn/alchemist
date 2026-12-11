import { useState, useEffect } from "react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import { cn } from "../lib/cn";
import { ToggleRow } from "./ui/FormControls";
import Button from "./ui/Button";
import SkeletonList from "./ui/Skeleton";

interface TranscodeSettingsPayload {
    concurrent_jobs: number;
    size_reduction_threshold: number;
    min_bpp_threshold: number;
    min_file_size_mb: number;
    output_codec: "av1" | "hevc" | "h264";
    quality_profile: "quality" | "balanced" | "speed";
    threads: number;
    allow_fallback: boolean;
    hdr_mode: "preserve" | "tonemap";
    tonemap_algorithm: "hable" | "mobius" | "reinhard" | "clip";
    tonemap_peak: number;
    tonemap_desat: number;
    subtitle_mode: "copy" | "burn" | "extract" | "none";
    stream_rules: {
        strip_audio_by_title: string[];
        keep_audio_languages: string[];
        keep_only_default_audio: boolean;
        keep_subtitle_languages: string[];
        keep_forced_subtitles: boolean;
    };
}

const FIELD_CLASS =
    "w-full rounded-md border border-helios-line bg-helios-main px-3 py-2 text-sm text-helios-ink outline-none focus:border-helios-solar";

interface SegmentOption<T extends string> {
    value: T;
    label: string;
    description: string;
}

const CODEC_OPTIONS: SegmentOption<TranscodeSettingsPayload["output_codec"]>[] = [
    { value: "av1", label: "AV1", description: "Smallest files. Needs an AV1 encoder." },
    { value: "hevc", label: "HEVC", description: "Plays almost everywhere. Fast on most GPUs." },
    { value: "h264", label: "H.264", description: "Plays on anything. Larger files." },
];

const PROFILE_OPTIONS: SegmentOption<TranscodeSettingsPayload["quality_profile"]>[] = [
    { value: "speed", label: "Speed", description: "Faster encodes, slightly larger files." },
    { value: "balanced", label: "Balanced", description: "A middle ground between speed and size." },
    { value: "quality", label: "Quality", description: "Slower encodes, best quality for the size." },
];

const HDR_OPTIONS: SegmentOption<TranscodeSettingsPayload["hdr_mode"]>[] = [
    { value: "preserve", label: "Keep HDR", description: "HDR metadata and colour space are kept as they are." },
    { value: "tonemap", label: "Tonemap to SDR", description: "HDR is converted to SDR so it plays on any screen." },
];

function SegmentedControl<T extends string>({
    options,
    value,
    onChange,
    labelledBy,
}: {
    options: SegmentOption<T>[];
    value: T;
    onChange: (value: T) => void;
    labelledBy: string;
}) {
    return (
        <div role="group" aria-labelledby={labelledBy} className="inline-flex flex-wrap rounded-md border border-helios-line p-0.5">
            {options.map((option) => {
                const selected = option.value === value;
                return (
                    <button
                        key={option.value}
                        type="button"
                        aria-pressed={selected}
                        onClick={() => onChange(option.value)}
                        className={cn(
                            "rounded px-3 py-1.5 text-sm transition-colors",
                            selected
                                ? "bg-helios-surface-soft font-medium text-helios-ink"
                                : "text-helios-slate hover:text-helios-ink"
                        )}
                    >
                        {option.label}
                    </button>
                );
            })}
        </div>
    );
}

const defaultStreamRules: TranscodeSettingsPayload["stream_rules"] = {
    strip_audio_by_title: [],
    keep_audio_languages: [],
    keep_only_default_audio: false,
    keep_subtitle_languages: [],
    keep_forced_subtitles: true,
};

const commentaryShortcutKeywords = ["commentary", "director"];

function parseCommaSeparatedList(value: string): string[] {
    return value
        .split(",")
        .map((entry) => entry.trim())
        .filter((entry) => entry.length > 0);
}

function CommaSeparatedInput({
    id,
    value,
    onChange,
    placeholder,
}: {
    id?: string;
    value: string[];
    onChange: (val: string[]) => void;
    placeholder?: string;
}) {
    const [draft, setDraft] = useState(value.join(", "));

    // Sync draft if external value changes completely
    useEffect(() => {
        const currentParsed = parseCommaSeparatedList(draft);
        if (JSON.stringify(currentParsed) !== JSON.stringify(value)) {
            setDraft(value.join(", "));
        }
    }, [value]);

    return (
        <input
            id={id}
            type="text"
            value={draft}
            onChange={(e) => {
                const newVal = e.target.value;
                setDraft(newVal);
                onChange(parseCommaSeparatedList(newVal));
            }}
            placeholder={placeholder}
            className={FIELD_CLASS}
        />
    );
}

export default function TranscodeSettings() {
    const [settings, setSettings] = useState<TranscodeSettingsPayload | null>(null);
    const [loading, setLoading] = useState(true);
    const [saving, setSaving] = useState(false);
    const [error, setError] = useState("");

    useEffect(() => {
        void fetchSettings();
    }, []);

    const fetchSettings = async () => {
        try {
            const data = await apiJson<TranscodeSettingsPayload>("/api/settings/transcode");
            setSettings({
                ...data,
                stream_rules: { ...defaultStreamRules, ...data.stream_rules },
            });
            setError("");
        } catch (err) {
            setError(isApiError(err) ? err.message : "Unable to load current settings.");
        } finally {
            setLoading(false);
        }
    };

    const handleSave = async () => {
        if (!settings) return;
        setSaving(true);
        setError("");

        try {
            await apiAction("/api/settings/transcode", {
                method: "POST",
                body: JSON.stringify(settings),
            });
            showToast({ kind: "success", title: "Transcoding", message: "Transcode settings saved." });
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to save settings.";
            setError(message);
            showToast({ kind: "error", title: "Transcoding", message });
        } finally {
            setSaving(false);
        }
    };

    if (loading) {
        return <SkeletonList count={5} itemClassName="h-10 w-full" />;
    }

    if (!settings) {
        return <div className="text-sm text-status-error">Failed to load settings.</div>;
    }

    const commentaryShortcutEnabled = commentaryShortcutKeywords.every((keyword) =>
        settings.stream_rules.strip_audio_by_title.some(
            (entry) => entry.trim().toLowerCase() === keyword
        )
    );

    const updateStreamRules = (
        updates: Partial<TranscodeSettingsPayload["stream_rules"]>
    ) => {
        setSettings({
            ...settings,
            stream_rules: {
                ...settings.stream_rules,
                ...updates,
            },
        });
    };

    return (
        <div className="space-y-8">
            {error && (
                <div className="rounded-md border border-status-error/30 bg-status-error/10 px-4 py-3 text-sm text-status-error">
                    {error}
                </div>
            )}

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">Output</h3>
                <div className="space-y-1.5">
                    <p id="transcode-codec-label" className="text-sm text-helios-slate">Preferred codec</p>
                    <SegmentedControl
                        labelledBy="transcode-codec-label"
                        options={CODEC_OPTIONS}
                        value={settings.output_codec}
                        onChange={(value) => setSettings({ ...settings, output_codec: value })}
                    />
                    <p className="text-[13px] text-helios-slate">
                        {CODEC_OPTIONS.find((option) => option.value === settings.output_codec)?.description}
                    </p>
                </div>
                <div className="space-y-1.5">
                    <p id="transcode-profile-label" className="text-sm text-helios-slate">Quality profile</p>
                    <SegmentedControl
                        labelledBy="transcode-profile-label"
                        options={PROFILE_OPTIONS}
                        value={settings.quality_profile}
                        onChange={(value) => setSettings({ ...settings, quality_profile: value })}
                    />
                    <p className="text-[13px] text-helios-slate">
                        {PROFILE_OPTIONS.find((option) => option.value === settings.quality_profile)?.description}
                    </p>
                </div>
                <div className="divide-y divide-helios-line/80">
                    <ToggleRow
                        title="Allow fallback"
                        body="Use the best available codec when the preferred one has no encoder."
                        checked={settings.allow_fallback}
                        onChange={(checked) => setSettings({ ...settings, allow_fallback: checked })}
                    />
                </div>
            </section>

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">Subtitles and audio</h3>
                <div className="space-y-1.5">
                    <label htmlFor="transcode-subtitle-mode" className="block text-sm text-helios-slate">Subtitles</label>
                    <select
                        id="transcode-subtitle-mode"
                        value={settings.subtitle_mode}
                        onChange={(e) => setSettings({ ...settings, subtitle_mode: e.target.value as TranscodeSettingsPayload["subtitle_mode"] })}
                        className={FIELD_CLASS}
                    >
                        <option value="copy">Copy subtitles</option>
                        <option value="none">Drop subtitles</option>
                        <option value="burn">Burn into video</option>
                        <option value="extract">Extract sidecar subtitles</option>
                    </select>
                    {settings.subtitle_mode === "extract" && (
                        <p className="text-[13px] leading-relaxed text-helios-slate">
                            Text subtitles (SRT, ASS, VTT) are saved as separate files. Image subtitles (PGS, DVD) can't become text, so they stay inside the video file. MP4 files can't hold them, so those files are skipped.
                        </p>
                    )}
                </div>

                {settings.subtitle_mode === "copy" && (
                    <div className="space-y-1.5">
                        <label htmlFor="transcode-keep-subtitle-languages" className="block text-sm text-helios-slate">
                            Keep only these subtitle languages
                        </label>
                        <CommaSeparatedInput
                            id="transcode-keep-subtitle-languages"
                            value={settings.stream_rules.keep_subtitle_languages}
                            onChange={(val) =>
                                updateStreamRules({
                                    keep_subtitle_languages: val,
                                })
                            }
                            placeholder="eng, jpn"
                        />
                        <p className="text-[13px] text-helios-slate">
                            Language codes. Untagged tracks are always kept. Leave blank to keep every language.
                        </p>
                    </div>
                )}

                {settings.subtitle_mode === "copy" && settings.stream_rules.keep_subtitle_languages.length > 0 && (
                    <ToggleRow
                        title="Always keep forced subtitles"
                        body="Forced tracks translate signs and foreign-language lines. Keep them even when their language isn't listed."
                        checked={settings.stream_rules.keep_forced_subtitles}
                        onChange={(checked) =>
                            updateStreamRules({
                                keep_forced_subtitles: checked,
                            })
                        }
                    />
                )}

                <div className="divide-y divide-helios-line/80">
                    <ToggleRow
                        title="Strip commentary tracks"
                        body="Adds the keywords “commentary” and “director” to the list below."
                        checked={commentaryShortcutEnabled}
                        onChange={(checked) => {
                            if (checked) {
                                const nextKeywords = [...settings.stream_rules.strip_audio_by_title];
                                for (const keyword of commentaryShortcutKeywords) {
                                    if (
                                        !nextKeywords.some(
                                            (entry) => entry.trim().toLowerCase() === keyword
                                        )
                                    ) {
                                        nextKeywords.push(keyword);
                                    }
                                }
                                updateStreamRules({ strip_audio_by_title: nextKeywords });
                                return;
                            }

                            updateStreamRules({
                                strip_audio_by_title:
                                    settings.stream_rules.strip_audio_by_title.filter(
                                        (entry) =>
                                            !commentaryShortcutKeywords.includes(
                                                entry.trim().toLowerCase()
                                            )
                                    ),
                            });
                        }}
                    />
                    <ToggleRow
                        title="Keep only the default audio track"
                        body="Drop every audio track except the one the source marks as default."
                        checked={settings.stream_rules.keep_only_default_audio}
                        onChange={(checked) =>
                            updateStreamRules({
                                keep_only_default_audio: checked,
                            })
                        }
                    />
                </div>

                <div className="space-y-1.5">
                    <label htmlFor="transcode-strip-titles" className="block text-sm text-helios-slate">
                        Remove audio tracks whose title contains
                    </label>
                    <input
                        id="transcode-strip-titles"
                        type="text"
                        value={settings.stream_rules.strip_audio_by_title.join(", ")}
                        onChange={(e) =>
                            updateStreamRules({
                                strip_audio_by_title: parseCommaSeparatedList(e.target.value),
                            })
                        }
                        placeholder="commentary, director's commentary"
                        className={FIELD_CLASS}
                    />
                    <p className="text-[13px] text-helios-slate">Separate keywords with commas.</p>
                </div>

                <div className="space-y-1.5">
                    <label htmlFor="transcode-keep-languages" className="block text-sm text-helios-slate">
                        Keep only these audio languages
                    </label>
                    <CommaSeparatedInput
                        id="transcode-keep-languages"
                        value={settings.stream_rules.keep_audio_languages}
                        onChange={(val) =>
                            updateStreamRules({
                                keep_audio_languages: val,
                            })
                        }
                        placeholder="eng, jpn"
                    />
                    <p className="text-[13px] text-helios-slate">
                        Language codes. Untagged tracks are always kept. Leave blank to keep every language.
                    </p>
                </div>
            </section>

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">HDR</h3>
                <div className="space-y-1.5">
                    <p id="transcode-hdr-label" className="text-sm text-helios-slate">HDR handling</p>
                    <SegmentedControl
                        labelledBy="transcode-hdr-label"
                        options={HDR_OPTIONS}
                        value={settings.hdr_mode}
                        onChange={(value) => setSettings({ ...settings, hdr_mode: value })}
                    />
                    <p className="text-[13px] text-helios-slate">
                        {HDR_OPTIONS.find((option) => option.value === settings.hdr_mode)?.description}
                    </p>
                </div>

                {settings.hdr_mode === "tonemap" && (
                    <div className="grid gap-4 sm:grid-cols-3">
                        <div className="space-y-1.5">
                            <label htmlFor="transcode-tonemap-algorithm" className="block text-sm text-helios-slate">Tone curve</label>
                            <select
                                id="transcode-tonemap-algorithm"
                                value={settings.tonemap_algorithm}
                                onChange={(e) => setSettings({ ...settings, tonemap_algorithm: e.target.value as TranscodeSettingsPayload["tonemap_algorithm"] })}
                                className={FIELD_CLASS}
                            >
                                <option value="hable">Hable</option>
                                <option value="mobius">Mobius</option>
                                <option value="reinhard">Reinhard</option>
                                <option value="clip">Clip</option>
                            </select>
                        </div>

                        <div className="space-y-1.5">
                            <label htmlFor="transcode-tonemap-peak" className="block text-sm text-helios-slate">Peak brightness (nits)</label>
                            <input
                                id="transcode-tonemap-peak"
                                type="number"
                                min="50"
                                max="1000"
                                value={settings.tonemap_peak}
                                onChange={(e) => setSettings({ ...settings, tonemap_peak: parseFloat(e.target.value) || 100 })}
                                className={FIELD_CLASS}
                            />
                        </div>

                        <div className="space-y-1.5">
                            <label htmlFor="transcode-tonemap-desat" className="block text-sm text-helios-slate">Highlight desaturation</label>
                            <input
                                id="transcode-tonemap-desat"
                                type="number"
                                min="0"
                                max="1"
                                step="0.1"
                                value={settings.tonemap_desat}
                                onChange={(e) => setSettings({ ...settings, tonemap_desat: parseFloat(e.target.value) || 0 })}
                                className={FIELD_CLASS}
                            />
                        </div>
                    </div>
                )}
            </section>

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">Limits</h3>
                <div className="grid gap-4 sm:grid-cols-2">
                    <div className="space-y-1.5">
                        <label htmlFor="transcode-concurrent" className="block text-sm text-helios-slate">Concurrent jobs</label>
                        <input
                            id="transcode-concurrent"
                            type="number"
                            min="1"
                            max="8"
                            value={settings.concurrent_jobs}
                            onChange={(e) => setSettings({ ...settings, concurrent_jobs: parseInt(e.target.value) || 1 })}
                            className={FIELD_CLASS}
                        />
                    </div>

                    <div className="space-y-1.5">
                        <label htmlFor="transcode-threads" className="block text-sm text-helios-slate">Software encoder threads</label>
                        <input
                            id="transcode-threads"
                            type="number"
                            min="0"
                            value={settings.threads}
                            onChange={(e) => setSettings({ ...settings, threads: parseInt(e.target.value) || 0 })}
                            className={FIELD_CLASS}
                        />
                        <p className="text-[13px] text-helios-slate">For SVT-AV1 and x265. 0 picks automatically.</p>
                    </div>

                    <div className="space-y-1.5">
                        <label htmlFor="transcode-min-reduction" className="block text-sm text-helios-slate">Minimum size reduction (%)</label>
                        <input
                            id="transcode-min-reduction"
                            type="number"
                            min="0"
                            max="100"
                            step="5"
                            value={Math.round(settings.size_reduction_threshold * 100)}
                            onChange={(e) => setSettings({ ...settings, size_reduction_threshold: (parseInt(e.target.value) || 0) / 100 })}
                            className={FIELD_CLASS}
                        />
                        <p className="text-[13px] text-helios-slate">Smaller savings are thrown away and the source is kept.</p>
                    </div>

                    <div className="space-y-1.5">
                        <label htmlFor="transcode-min-size" className="block text-sm text-helios-slate">Minimum file size (MB)</label>
                        <input
                            id="transcode-min-size"
                            type="number"
                            min="0"
                            value={settings.min_file_size_mb}
                            onChange={(e) => setSettings({ ...settings, min_file_size_mb: parseInt(e.target.value) || 0 })}
                            className={FIELD_CLASS}
                        />
                    </div>
                </div>
            </section>

            <div className="flex justify-end border-t border-helios-line/80 pt-4">
                <Button onClick={handleSave} disabled={saving}>
                    {saving ? "Saving..." : "Save settings"}
                </Button>
            </div>
        </div>
    );
}
