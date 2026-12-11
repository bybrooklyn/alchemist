import { motion } from "framer-motion";
import { Trash2 } from "lucide-react";
import { LabeledInput, LabeledSelect, Notice, RangeControl, SegmentedControl, ToggleRow, SectionHeader, StepHeader } from "./SetupControls";
import type { SetupSettings } from "./types";

interface ProcessingStepProps {
    transcode: SetupSettings["transcode"];
    files: SetupSettings["files"];
    quality: SetupSettings["quality"];
    onTranscodeChange: (value: SetupSettings["transcode"]) => void;
    onFilesChange: (value: SetupSettings["files"]) => void;
    onQualityChange: (value: SetupSettings["quality"]) => void;
}

const formatPercent = (value: number) => `${Math.round(value * 100)}%`;
const formatBpp = (value: number) => `${value.toFixed(3).replace(/0+$/, "").replace(/\.$/, "")} BPP`;

const codecOptions: Array<{ value: SetupSettings["transcode"]["output_codec"]; label: string; description: string }> = [
    { value: "av1", label: "AV1", description: "Smallest files, if your players can decode AV1." },
    { value: "hevc", label: "HEVC", description: "Good savings with wide TV, phone and Jellyfin support." },
    { value: "h264", label: "H.264", description: "Plays almost anywhere, but saves the least space." },
];

const qualityOptions: Array<{ value: SetupSettings["transcode"]["quality_profile"]; label: string; description: string }> = [
    { value: "speed", label: "Speed", description: "Finishes sooner and uses less of the machine." },
    { value: "balanced", label: "Balanced", description: "A sensible default for unattended runs." },
    { value: "quality", label: "Quality", description: "Takes longer per file to keep more detail." },
];

const SUBTITLE_MODE_HELP: Record<SetupSettings["transcode"]["subtitle_mode"], string> = {
    copy: "Every subtitle track is kept in the new file.",
    burn: "One text subtitle track is drawn onto the video. Files without one are skipped.",
    extract: "Text tracks are saved as separate files. Image tracks (DVD, PGS) stay inside the video file.",
    none: "Every subtitle track is removed.",
};

export default function ProcessingStep({ transcode, files, quality, onTranscodeChange, onFilesChange, onQualityChange }: ProcessingStepProps) {
    const updateTranscode = (patch: Partial<SetupSettings["transcode"]>) => onTranscodeChange({ ...transcode, ...patch });
    const updateFiles = (patch: Partial<SetupSettings["files"]>) => onFilesChange({ ...files, ...patch });
    const updateQuality = (patch: Partial<SetupSettings["quality"]>) => onQualityChange({ ...quality, ...patch });

    return (
        <motion.div key="processing" initial={{ opacity: 0, x: 20 }} animate={{ opacity: 1, x: 0 }} exit={{ opacity: 0, x: -20 }} className="space-y-10">
            <StepHeader
                title="Encoding"
                subtitle="What to encode to, how hard to work, and what happens to finished files."
                className="max-w-3xl space-y-1"
            />

            <section className="space-y-6">
                <SegmentedControl
                    label="Output codec"
                    value={transcode.output_codec}
                    options={codecOptions}
                    onChange={(output_codec) => updateTranscode({ output_codec })}
                />
                <SegmentedControl
                    label="Quality profile"
                    value={transcode.quality_profile}
                    options={qualityOptions}
                    onChange={(quality_profile) => updateTranscode({ quality_profile })}
                />
            </section>

            <section className="max-w-2xl space-y-5">
                <SectionHeader
                    title="Load and skipping"
                    body="Start with one job at a time until you have seen how your hardware copes."
                />
                <RangeControl
                    label="Concurrent jobs"
                    min={1}
                    max={8}
                    step={1}
                    value={transcode.concurrent_jobs}
                    valueLabel={`${transcode.concurrent_jobs} ${transcode.concurrent_jobs === 1 ? "job" : "jobs"}`}
                    onChange={(concurrent_jobs) => updateTranscode({ concurrent_jobs })}
                />
                <RangeControl
                    label="Minimum savings"
                    min={0}
                    max={0.9}
                    step={0.05}
                    value={transcode.size_reduction_threshold}
                    valueLabel={formatPercent(transcode.size_reduction_threshold)}
                    helperText="Skip a file when the new one would not be at least this much smaller."
                    onChange={(size_reduction_threshold) => updateTranscode({ size_reduction_threshold })}
                />
                <details>
                    <summary className="cursor-pointer text-sm font-semibold text-helios-ink">
                        Advanced skip rules
                    </summary>
                    <div className="mt-4 space-y-5">
                        <RangeControl
                            label="Bits-per-pixel skip threshold"
                            min={0.03}
                            max={0.25}
                            step={0.005}
                            value={transcode.min_bpp_threshold}
                            valueLabel={formatBpp(transcode.min_bpp_threshold)}
                            helperText="Files below this are already tightly compressed and are skipped."
                            onChange={(min_bpp_threshold) => updateTranscode({ min_bpp_threshold })}
                        />
                        <RangeControl
                            label="Minimum file size"
                            min={0}
                            max={2000}
                            step={25}
                            value={transcode.min_file_size_mb}
                            valueLabel={`${transcode.min_file_size_mb} MB`}
                            helperText="Smaller files are skipped."
                            onChange={(min_file_size_mb) => updateTranscode({ min_file_size_mb })}
                        />
                    </div>
                </details>
            </section>

            <section className="space-y-5">
                <SectionHeader
                    title="Finished files"
                    body="Nothing is deleted unless you turn that on here."
                />
                <div className="grid max-w-3xl grid-cols-1 gap-4 lg:grid-cols-2">
                    <LabeledInput label="Output extension" value={files.output_extension} onChange={(output_extension) => updateFiles({ output_extension })} placeholder="mkv" />
                    <LabeledInput label="Output suffix" value={files.output_suffix} onChange={(output_suffix) => updateFiles({ output_suffix })} placeholder="-alchemist" />
                    <LabeledSelect label="If the output already exists" value={files.replace_strategy} onChange={(replace_strategy) => updateFiles({ replace_strategy })} options={[{ value: "keep", label: "Keep existing output" }, { value: "replace", label: "Replace existing output" }]} />
                    <LabeledSelect label="Subtitles" value={transcode.subtitle_mode} onChange={(subtitle_mode) => updateTranscode({ subtitle_mode: subtitle_mode as SetupSettings["transcode"]["subtitle_mode"] })} options={[{ value: "copy", label: "Copy subtitles" }, { value: "burn", label: "Burn one subtitle track" }, { value: "extract", label: "Extract to sidecar" }, { value: "none", label: "Drop subtitles" }]} helperText={SUBTITLE_MODE_HELP[transcode.subtitle_mode]} />
                    <div className="lg:col-span-2">
                        <LabeledInput label="Output folder (optional)" value={files.output_root ?? ""} onChange={(output_root) => updateFiles({ output_root: output_root || null })} placeholder="Leave blank to write beside the source" />
                    </div>
                </div>

                <div className="max-w-3xl divide-y divide-helios-line/80">
                    <ToggleRow title="Allow encoder fallback" body="Use another encoder if the preferred one is unavailable." checked={transcode.allow_fallback} onChange={(allow_fallback) => updateTranscode({ allow_fallback })} />
                    <ToggleRow title="Check quality with VMAF" body="Score each output after encoding." checked={quality.enable_vmaf} onChange={(enable_vmaf) => updateQuality({ enable_vmaf })} />
                    <ToggleRow title="Delete source after success" body="Remove the original once the new file passes its checks." checked={files.delete_source} onChange={(delete_source) => updateFiles({ delete_source })} />
                </div>

                {(files.delete_source || quality.enable_vmaf) && (
                    <div className="max-w-3xl space-y-4">
                        {files.delete_source && (
                            <Notice tone="error" role="note" icon={<Trash2 size={16} />}>
                                Only turn this on after you have checked output quality and backups on real files.
                            </Notice>
                        )}
                        {quality.enable_vmaf && (
                            <div className="grid gap-4 sm:grid-cols-2">
                                <LabeledInput label="Minimum VMAF score" value={String(quality.min_vmaf_score)} onChange={(value) => updateQuality({ min_vmaf_score: parseFloat(value) || 0 })} placeholder="90" type="number" />
                                <ToggleRow title="Reject low quality" body="Keep the source when the score is below the minimum." checked={quality.revert_on_low_quality} onChange={(revert_on_low_quality) => updateQuality({ revert_on_low_quality })} />
                            </div>
                        )}
                    </div>
                )}
            </section>
        </motion.div>
    );
}
