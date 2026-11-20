import { useState } from "react";
import { Info, LogOut, Play, Square } from "lucide-react";
import AboutDialog from "./AboutDialog";
import { apiAction, apiJson } from "../lib/api";
import {
    type EngineActionStatus,
    applyEngineActionStatus,
    refreshEngineStatusNow,
    useEngineStatus,
} from "../lib/engineStatusStore";
import { useSharedStats } from "../lib/statsStore";
import { showToast } from "../lib/toast";

export default function HeaderActions() {
    const { status: engineStatus } = useEngineStatus();
    const [engineLoading, setEngineLoading] = useState(false);
    const [showAbout, setShowAbout] = useState(false);
    const [aboutOrigin, setAboutOrigin] = useState<DOMRect | null>(null);
    const { stats } = useSharedStats();

    const statusConfig = {
        running: {
            dot: "bg-status-success",
            label: "Running",
            labelColor: "text-status-success",
        },
        idle: {
            dot: "bg-helios-slate",
            label: "Idle",
            labelColor: "text-helios-slate",
        },
        paused: {
            dot: "bg-helios-solar",
            label: "Paused",
            labelColor: "text-helios-solar",
        },
        draining: {
            dot: "bg-helios-solar",
            label: "Stopping",
            labelColor: "text-helios-solar",
        },
        disk: {
            dot: "bg-helios-solar",
            label: "Low disk",
            labelColor: "text-helios-solar",
        },
    } as const;

    const status = engineStatus?.status ?? "paused";
    const isIdle = status === "running" && (stats?.active ?? 0) === 0;
    const displayStatus: keyof typeof statusConfig =
        status === "draining"
            ? "draining"
            : engineStatus?.disk_blocked
              ? "disk"
              : isIdle
                ? "idle"
                : status;

    const runEngineAction = async (
        endpoint: "/api/engine/resume" | "/api/engine/drain",
    ) => {
        setEngineLoading(true);
        try {
            const result = await apiJson<EngineActionStatus>(endpoint, {
                method: "POST",
            });
            // The action response confirms the state change; apply it to every
            // subscriber immediately, then confirm against the server. Unlike
            // the old local refresh, this never throws — a failed follow-up
            // GET just keeps the acknowledged action state until the next poll.
            applyEngineActionStatus(result);
            void refreshEngineStatusNow();
        } catch {
            showToast({
                kind: "error",
                title: "Engine",
                message: "Failed to update engine state.",
            });
        } finally {
            setEngineLoading(false);
        }
    };

    const handleStart = () => runEngineAction("/api/engine/resume");
    const handleStop = () => runEngineAction("/api/engine/drain");

    const handleLogout = async () => {
        try {
            await apiAction("/api/auth/logout", { method: "POST" });
        } catch {
            showToast({
                kind: "error",
                message: "Logout request failed. Redirecting to login.",
            });
        } finally {
            window.location.href = "/login";
        }
    };

    return (
        <>
            <div className="flex items-center gap-2">

                {/* Status pill */}
                <div
                    className="flex items-center gap-2 px-2 py-1.5"
                    title={
                        engineStatus?.disk_blocked
                            ? (engineStatus.disk_block_reason ??
                              "Low disk space. Jobs are on hold until space is freed.")
                            : undefined
                    }
                >
                    <div aria-hidden className={`h-2 w-2 rounded-full shrink-0 ${statusConfig[displayStatus].dot}`} />
                    <span className={`text-[13px] ${statusConfig[displayStatus].labelColor}`}>
                        {statusConfig[displayStatus].label}
                    </span>
                </div>

                {/* Single action button — changes based on state */}
                {status === "paused" && (
                    <button
                        onClick={() => void handleStart()}
                        disabled={engineLoading}
                        className="flex items-center gap-1.5 rounded-md bg-helios-solar px-3 py-1.5 text-[13px] font-medium text-helios-main hover:brightness-110 disabled:opacity-50"
                    >
                        <Play size={13} />
                        Start
                    </button>
                )}

                {status === "running" && (
                    <button
                        onClick={() => void handleStop()}
                        disabled={engineLoading}
                        className="flex items-center gap-1.5 rounded-md border border-helios-line/30 px-3 py-1.5 text-[13px] text-helios-ink hover:bg-helios-surface-soft transition-colors disabled:opacity-50"
                    >
                        <Square size={13} />
                        Stop
                    </button>
                )}

                {status === "draining" && (
                    <button
                        disabled
                        className="flex items-center gap-1.5 rounded-md border border-helios-line/30 px-3 py-1.5 text-[13px] text-helios-slate opacity-60 cursor-not-allowed"
                    >
                        <Square size={13} />
                        Stopping…
                    </button>
                )}

                {/* Scheduler paused note */}
                {engineStatus?.scheduler_paused && !engineStatus.manual_paused && (
                    <span className="text-[13px] text-helios-slate">
                        (schedule)
                    </span>
                )}

                {/* Divider */}
                <div className="w-px h-4 bg-helios-line/30 mx-1" />

                {/* About */}
                <button
                    onClick={(event) => {
                        setAboutOrigin(event.currentTarget.getBoundingClientRect());
                        setShowAbout(true);
                    }}
                    className="flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-[13px] text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink transition-colors"
                >
                    <Info size={15} />
                    <span>About</span>
                </button>

                {/* Logout */}
                <button
                    onClick={() => void handleLogout()}
                    className="flex items-center gap-1.5 rounded-md px-2.5 py-1.5 text-[13px] text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink transition-colors"
                >
                    <LogOut size={15} />
                    <span>Log out</span>
                </button>

            </div>

            <AboutDialog
                isOpen={showAbout}
                onClose={() => setShowAbout(false)}
                originRect={aboutOrigin}
            />
        </>
    );
}
