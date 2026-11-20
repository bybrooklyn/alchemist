import { WifiOff } from "lucide-react";
import { useOnlineStatus } from "../../lib/useOnlineStatus";

export default function OfflineBanner() {
    const online = useOnlineStatus();

    if (online) return null;

    return (
        <div
            role="alert"
            aria-live="assertive"
            className="fixed bottom-4 left-1/2 -translate-x-1/2 z-[400] flex items-center gap-2 rounded-md border border-status-warning/40 bg-helios-surface px-4 py-2.5 text-sm text-helios-ink shadow-lg"
        >
            <WifiOff size={16} className="text-status-warning" />
            Can&apos;t reach the Alchemist server. Reconnecting…
        </div>
    );
}
