import { motion } from "framer-motion";
import { AlertCircle, Loader2 } from "lucide-react";
import { Notice, ReviewList, StepHeader } from "./SetupControls";
import type { FsPreviewResponse, HardwareInfo, SetupSettings, SetupSummaryItem } from "./types";

interface ReviewStepProps {
    setupSummary: SetupSummaryItem[];
    settings: SetupSettings;
    preview: FsPreviewResponse | null;
    previewError: string | null;
    previewLoading: boolean;
    hardware: HardwareInfo | null;
}

const SUBTITLE_LABELS: Record<SetupSettings["transcode"]["subtitle_mode"], string> = {
    copy: "Copy",
    burn: "Burn one track",
    extract: "Extract to sidecar",
    none: "Drop",
};

export default function ReviewStep({
    setupSummary,
    settings,
    preview,
    previewError,
    previewLoading,
    hardware,
}: ReviewStepProps) {
    const codec = settings.transcode.output_codec;
    const codecLabel = codec === "h264" ? "H.264" : codec.toUpperCase();
    const hardwarePending = hardware === null;
    const codecUnsupported =
        hardware !== null &&
        hardware.supported_codecs.length > 0 &&
        !hardware.supported_codecs.some((entry) => entry.toLowerCase() === codec);
    const previewWarning = previewError
        ? previewError
        : previewLoading
            ? "The library preview is still running. Wait for it to finish before you complete setup."
            : preview === null && settings.scanner.directories.length > 0
                ? "The library preview has not finished. Go back to the Library step and check the server can read the folders."
                : preview?.warnings[0] ?? null;
    const profile = settings.transcode.quality_profile;

    return (
        <motion.div key="review" initial={{ opacity: 0, x: 20 }} animate={{ opacity: 1, x: 0 }} exit={{ opacity: 0, x: -20 }} className="space-y-8">
            <StepHeader
                title="Review"
                subtitle="Check these before Alchemist saves the settings and scans your library."
            />

            {previewWarning && (
                <Notice tone="warning" icon={<AlertCircle size={16} />}>
                    {previewWarning}
                </Notice>
            )}

            {hardwarePending && (
                <Notice tone="info" role="status" icon={<Loader2 size={16} className="animate-spin" />}>
                    <p className="font-medium">Waiting for hardware detection to finish.</p>
                    <p className="mt-0.5 text-helios-slate">Setup unlocks once Alchemist knows which encoders this machine has.</p>
                </Notice>
            )}

            {codecUnsupported && (
                <Notice tone="warning" icon={<AlertCircle size={16} />}>
                    This hardware can&apos;t encode {codecLabel}, so these jobs will use the slower CPU encoder. You can pick another codec on the Encoding step.
                </Notice>
            )}

            <div className="grid max-w-4xl grid-cols-1 gap-x-12 gap-y-8 lg:grid-cols-2">
                <ReviewList
                    title="Summary"
                    rows={setupSummary.map((item) => [item.label, item.value === "--" ? "None" : item.value])}
                />
                <ReviewList
                    title="Library"
                    rows={[
                        [
                            "Folders",
                            settings.scanner.directories.length > 0
                                ? settings.scanner.directories.map((d) => d.split("/").pop() ?? d).join(", ")
                                : "None selected",
                        ],
                        ...(preview
                            ? ([["Media files found", preview.truncated ? `At least ${preview.total_media_files}` : `${preview.total_media_files}`]] as Array<[string, string]>)
                            : []),
                    ]}
                />
                <ReviewList
                    title="Encoding"
                    rows={[
                        ["Codec", codecLabel],
                        ["Quality profile", profile.charAt(0).toUpperCase() + profile.slice(1)],
                        ["Concurrent jobs", `${settings.transcode.concurrent_jobs}`],
                        ["Subtitles", SUBTITLE_LABELS[settings.transcode.subtitle_mode] ?? settings.transcode.subtitle_mode],
                    ]}
                />
                <ReviewList
                    title="Output"
                    rows={[
                        ["Extension", `.${settings.files.output_extension}`],
                        ["Suffix", settings.files.output_suffix || "None"],
                        ["If the output exists", settings.files.replace_strategy === "replace" ? "Replace it" : "Keep it"],
                        ["Output folder", settings.files.output_root || "Beside the source"],
                    ]}
                />
            </div>
        </motion.div>
    );
}
