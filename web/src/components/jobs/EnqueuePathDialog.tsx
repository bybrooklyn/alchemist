import { useRef, type FormEvent } from "react";
import { X } from "lucide-react";
import Modal from "../ui/Modal";

interface EnqueuePathDialogProps {
    open: boolean;
    path: string;
    submitting: boolean;
    onPathChange: (value: string) => void;
    onClose: () => void;
    onSubmit: () => Promise<void>;
}

export function EnqueuePathDialog({
    open,
    path,
    submitting,
    onPathChange,
    onClose,
    onSubmit,
}: EnqueuePathDialogProps) {
    const inputRef = useRef<HTMLInputElement | null>(null);

    const handleSubmit = async (event: FormEvent<HTMLFormElement>) => {
        event.preventDefault();
        await onSubmit();
    };

    return (
        <Modal
            open={open}
            onClose={onClose}
            labelledBy="enqueue-path-title"
            maxWidth="max-w-xl"
            panelClassName="rounded-lg"
            initialFocusRef={inputRef}
            disableClose={submitting}
            zIndexBase={110}
        >
            <form
                onSubmit={(event) => void handleSubmit(event)}
                className="contents"
            >
                <div className="flex items-start justify-between gap-4 px-6 pb-4 pt-5">
                    <div>
                        <h2 id="enqueue-path-title" className="text-lg font-semibold text-helios-ink">Add a file</h2>
                        <p className="mt-1 text-sm text-helios-slate">
                            Queue one file without scanning the whole library.
                        </p>
                    </div>
                    <button
                        type="button"
                        onClick={onClose}
                        className="rounded-md p-2 text-helios-slate transition-colors hover:bg-helios-line/10"
                        aria-label="Close add file dialog"
                    >
                        <X size={18} />
                    </button>
                </div>

                <div className="space-y-2 px-6 pb-5">
                    <label htmlFor="enqueue-path-input" className="block text-sm text-helios-slate">
                        Full path on the server
                    </label>
                    <input
                        id="enqueue-path-input"
                        ref={inputRef}
                        type="text"
                        value={path}
                        onChange={(event) => onPathChange(event.target.value)}
                        placeholder="/Volumes/Media/Movies/example.mkv"
                        className="w-full rounded-md border border-helios-line/30 bg-helios-main px-3 py-2.5 text-sm text-helios-ink outline-none focus:border-helios-solar"
                    />
                </div>

                <div className="flex items-center justify-end gap-2 px-6 pb-5">
                    <button
                        type="button"
                        onClick={onClose}
                        className="rounded-md px-4 py-2 text-sm text-helios-slate hover:bg-helios-surface-soft hover:text-helios-ink"
                    >
                        Cancel
                    </button>
                    <button
                        type="submit"
                        disabled={submitting}
                        className="rounded-md bg-helios-solar px-4 py-2 text-sm font-medium text-helios-main hover:brightness-110 disabled:opacity-60"
                    >
                        {submitting ? "Adding..." : "Add to queue"}
                    </button>
                </div>
            </form>
        </Modal>
    );
}
