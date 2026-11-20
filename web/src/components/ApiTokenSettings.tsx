import { useEffect, useState } from "react";
import { Plus, Trash2 } from "lucide-react";
import { apiAction, apiJson, isApiError } from "../lib/api";
import { showToast } from "../lib/toast";
import ConfirmDialog from "./ui/ConfirmDialog";
import SkeletonList from "./ui/Skeleton";

type ApiTokenAccessLevel = "read_only" | "full_access" | "arr_webhook" | "jellyfin";

interface ApiToken {
    id: number;
    name: string;
    access_level: ApiTokenAccessLevel;
    created_at: string;
    last_used_at: string | null;
    revoked_at: string | null;
}

interface CreatedApiTokenResponse {
    token: ApiToken;
    plaintext_token: string;
}

export default function ApiTokenSettings() {
    const [tokens, setTokens] = useState<ApiToken[]>([]);
    const [loading, setLoading] = useState(true);
    const [name, setName] = useState("");
    const [accessLevel, setAccessLevel] = useState<ApiTokenAccessLevel>("read_only");
    const [error, setError] = useState<string | null>(null);
    const [pendingDeleteId, setPendingDeleteId] = useState<number | null>(null);
    const [createdTokenValue, setCreatedTokenValue] = useState<string | null>(null);

    useEffect(() => {
        void fetchTokens();
    }, []);

    const fetchTokens = async () => {
        try {
            const data = await apiJson<ApiToken[]>("/api/settings/api-tokens");
            setTokens(data);
            setError(null);
        } catch (err) {
            setError(isApiError(err) ? err.message : "Failed to load API tokens.");
        } finally {
            setLoading(false);
        }
    };

    const handleCreate = async (event: React.FormEvent) => {
        event.preventDefault();
        try {
            const payload = await apiJson<CreatedApiTokenResponse>("/api/settings/api-tokens", {
                method: "POST",
                headers: { "Content-Type": "application/json" },
                body: JSON.stringify({
                    name,
                    access_level: accessLevel,
                }),
            });
            setTokens((current) => [payload.token, ...current]);
            setCreatedTokenValue(payload.plaintext_token);
            setName("");
            setAccessLevel("read_only");
            showToast({
                kind: "success",
                title: "API tokens",
                message: "Token created. Copy it now; it will not be shown again.",
            });
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to create API token.";
            setError(message);
            showToast({ kind: "error", title: "API tokens", message });
        }
    };

    const handleRevoke = async (id: number) => {
        try {
            await apiAction(`/api/settings/api-tokens/${id}`, { method: "DELETE" });
            setTokens((current) =>
                current.map((token) =>
                    token.id === id
                        ? { ...token, revoked_at: new Date().toISOString() }
                        : token,
                ),
            );
            showToast({
                kind: "success",
                title: "API tokens",
                message: "Token revoked.",
            });
        } catch (err) {
            const message = isApiError(err) ? err.message : "Failed to revoke token.";
            setError(message);
            showToast({ kind: "error", title: "API tokens", message });
        }
    };

    const fieldClass =
        "w-full rounded-md border border-helios-line/30 bg-helios-main px-3 py-2 text-sm text-helios-ink outline-none focus:border-helios-solar";

    return (
        <div className="space-y-8" aria-live="polite">
            <section className="space-y-4">
                <div className="space-y-1">
                    <h3 className="text-sm font-semibold text-helios-ink">New token</h3>
                    <p className="text-[13px] text-helios-slate">
                        Read only: view status. Webhook: only <span className="font-mono">POST /api/webhooks/arr</span>.
                        Jellyfin: queue media and read job details. Full access: everything a signed-in user can do.
                    </p>
                </div>

                {error && (
                    <div className="rounded-md border border-status-error/30 bg-status-error/10 px-3 py-2 text-sm text-status-error">
                        {error}
                    </div>
                )}

                {createdTokenValue && (
                    <div className="rounded-md border border-helios-solar/40 px-4 py-3">
                        <p className="text-sm font-medium text-helios-ink">Copy this token now. It will not be shown again.</p>
                        <p className="mt-2 break-all font-mono text-sm text-helios-ink">{createdTokenValue}</p>
                    </div>
                )}

                <form onSubmit={handleCreate} className="grid gap-3 md:grid-cols-[1fr_200px_auto] md:items-end">
                    <div className="space-y-1.5">
                        <label htmlFor="api-token-name" className="text-sm text-helios-slate">Name</label>
                        <input
                            id="api-token-name"
                            value={name}
                            onChange={(event) => setName(event.target.value)}
                            className={fieldClass}
                            placeholder="Home Assistant"
                            required
                        />
                    </div>
                    <div className="space-y-1.5">
                        <label htmlFor="api-token-access" className="text-sm text-helios-slate">Access</label>
                        <select
                            id="api-token-access"
                            value={accessLevel}
                            onChange={(event) => setAccessLevel(event.target.value as ApiTokenAccessLevel)}
                            className={fieldClass}
                        >
                            <option value="read_only">Read only</option>
                            <option value="arr_webhook">Arr webhook only</option>
                            <option value="jellyfin">Jellyfin plugin</option>
                            <option value="full_access">Full access</option>
                        </select>
                    </div>
                    <button
                        type="submit"
                        className="inline-flex items-center justify-center gap-1.5 rounded-md bg-helios-solar px-4 py-2 text-sm font-medium text-helios-main hover:brightness-110"
                    >
                        <Plus size={14} />
                        Create token
                    </button>
                </form>
            </section>

            <section className="space-y-4">
                <h3 className="text-sm font-semibold text-helios-ink">Tokens</h3>
                {loading ? (
                    <SkeletonList count={3} itemClassName="h-16 w-full" />
                ) : tokens.length === 0 ? (
                    <p className="text-sm text-helios-slate">No tokens yet.</p>
                ) : (
                    <ul className="divide-y divide-helios-line/20 rounded-md border border-helios-line/30">
                        {tokens.map((token) => (
                            <li key={token.id} className="flex items-start justify-between gap-4 px-4 py-3">
                                <div className="min-w-0 space-y-0.5">
                                    <p className={`text-sm font-medium ${token.revoked_at ? "text-helios-slate line-through" : "text-helios-ink"}`}>
                                        {token.name}
                                    </p>
                                    <p className="text-[13px] text-helios-slate">
                                        {ACCESS_LABELS[token.access_level] ?? token.access_level}
                                        {" · "}Created {new Date(token.created_at).toLocaleString()}
                                        {" · "}
                                        {token.last_used_at
                                            ? `Last used ${new Date(token.last_used_at).toLocaleString()}`
                                            : "Never used"}
                                    </p>
                                    {token.revoked_at && (
                                        <p className="text-[13px] text-status-error">
                                            Revoked {new Date(token.revoked_at).toLocaleString()}
                                        </p>
                                    )}
                                </div>
                                <button
                                    type="button"
                                    onClick={() => setPendingDeleteId(token.id)}
                                    disabled={Boolean(token.revoked_at)}
                                    className="shrink-0 rounded-md p-2 text-helios-slate hover:bg-helios-surface-soft hover:text-status-error disabled:opacity-40 disabled:hover:bg-transparent"
                                    aria-label={`Revoke API token ${token.name}`}
                                >
                                    <Trash2 size={15} />
                                </button>
                            </li>
                        ))}
                    </ul>
                )}
            </section>

            <ConfirmDialog
                open={pendingDeleteId !== null}
                title="Revoke API token"
                description="Anything using this token stops working right away."
                confirmLabel="Revoke"
                tone="danger"
                onClose={() => setPendingDeleteId(null)}
                onConfirm={async () => {
                    if (pendingDeleteId === null) return;
                    await handleRevoke(pendingDeleteId);
                    setPendingDeleteId(null);
                }}
            />
        </div>
    );
}

const ACCESS_LABELS: Record<ApiTokenAccessLevel, string> = {
    read_only: "Read only",
    arr_webhook: "Arr webhook",
    jellyfin: "Jellyfin plugin",
    full_access: "Full access",
};
