import { useCallback, useEffect, useState } from "react";
import { AlertCircle, Check, Loader2 } from "lucide-react";
import { apiAction, apiJson } from "../lib/api";
import { applyRootTheme, cacheTheme, getRootTheme, resolveThemeId } from "../lib/theme";
import { cn } from "../lib/cn";

interface Theme {
    id: string;
    name: string;
    description: string;
}

interface ThemeCategory {
    id: string;
    label: string;

    themes: Theme[];
}

const THEME_CATEGORIES: ThemeCategory[] = [
    {
        id: "default",
        label: "Default",
        themes: [
            {
                id: "verdigris",
                name: "Verdigris",
                description: "Charcoal with a muted green accent.",
            },
        ],
    },
    {
        id: "vibrant",
        label: "Warm",
        themes: [
            {
                id: "sunset",
                name: "Sunset",
                description: "Dark red-brown with an orange accent.",
            },
            {
                id: "neon",
                name: "Neon",
                description: "Near-black with a cyan accent.",
            },
            {
                id: "crimson",
                name: "Crimson",
                description: "Dark red with a red accent.",
            },
            {
                id: "citrus",
                name: "Citrus",
                description: "Dark brown with orange and lime accents.",
            },
            {
                id: "ember",
                name: "Ember",
                description: "Dark red-brown with an orange accent.",
            },
            {
                id: "flare",
                name: "Flare",
                description: "Dark brown with a coral accent.",
            },
            {
                id: "tropic",
                name: "Tropic",
                description: "Dark brown with orange and teal accents.",
            },
        ],
    },
    {
        id: "cool",
        label: "Cool",
        themes: [
            {
                id: "deep-blue",
                name: "Deep blue",
                description: "Navy with a blue accent.",
            },
            {
                id: "ocean",
                name: "Ocean",
                description: "Dark teal with a teal accent.",
            },
            {
                id: "emerald",
                name: "Emerald",
                description: "Dark green with a green accent.",
            },
            {
                id: "glacier",
                name: "Glacier",
                description: "Dark blue with a pale blue accent.",
            },
            {
                id: "fjord",
                name: "Fjord",
                description: "Slate blue with a blue accent.",
            },
            {
                id: "aurora",
                name: "Aurora",
                description: "Dark teal with a green accent.",
            },
            {
                id: "mint-night",
                name: "Mint night",
                description: "Dark green with a mint accent.",
            },
            {
                id: "cascade",
                name: "Cascade",
                description: "Steel blue with a blue accent.",
            },
        ],
    },
    {
        id: "soft",
        label: "Pink and purple",
        themes: [
            {
                id: "lavender",
                name: "Lavender",
                description: "Dark purple with a lavender accent.",
            },
            {
                id: "purple",
                name: "Purple",
                description: "Dark violet with a lavender accent.",
            },
            {
                id: "rose",
                name: "Rose",
                description: "Dark rose with a pink accent.",
            },
            {
                id: "blush",
                name: "Blush",
                description: "Dark pink with a pink accent.",
            },
            {
                id: "pearl",
                name: "Pearl",
                description: "Dark lilac with a pale lilac accent.",
            },
            {
                id: "dusk",
                name: "Dusk",
                description: "Dark violet with a muted accent.",
            },
            {
                id: "mauve",
                name: "Mauve",
                description: "Dark mauve with a mauve accent.",
            },
            {
                id: "haze",
                name: "Haze",
                description: "Dark lilac with a lilac accent.",
            },
        ],
    },
    {
        id: "light",
        label: "Light",
        themes: [
            {
                id: "ivory",
                name: "Ivory",
                description: "Off-white with an amber accent.",
            },
            {
                id: "cloud",
                name: "Cloud",
                description: "Light gray with a sky-blue accent.",
            },
            {
                id: "mint",
                name: "Mint",
                description: "White with a green accent.",
            },
            {
                id: "linen",
                name: "Linen",
                description: "Warm off-white with a brown accent.",
            },
            {
                id: "sunlit",
                name: "Sunlit",
                description: "Cream with a gold accent.",
            },
            {
                id: "sage",
                name: "Sage",
                description: "Green-white with a green accent.",
            },
            {
                id: "sprout",
                name: "Sprout",
                description: "White with a leaf-green accent.",
            },
            {
                id: "glow",
                name: "Glow",
                description: "Cream with a gold accent.",
            },
        ],
    },
    {
        id: "dark",
        label: "Neutral and black",
        themes: [
            {
                id: "midnight",
                name: "Midnight",
                description: "Pure black with white accents. Good for OLED screens.",
            },
            {
                id: "monochrome",
                name: "Monochrome",
                description: "Gray with gray accents.",
            },
            {
                id: "carbon",
                name: "Carbon",
                description: "Charcoal with a steel accent.",
            },
            {
                id: "obsidian",
                name: "Obsidian",
                description: "Black with a blue accent.",
            },
            {
                id: "graphite",
                name: "Graphite",
                description: "Dark gray with a silver accent.",
            },
            {
                id: "ink",
                name: "Ink",
                description: "Navy-black with a bright blue accent.",
            },
            {
                id: "nocturne",
                name: "Nocturne",
                description: "Dark blue-gray with a steel accent.",
            },
            {
                id: "slate",
                name: "Slate",
                description: "Charcoal with a gray-green accent.",
            },
        ],
    },
];

export default function AppearanceSettings() {
    const [activeThemeId, setActiveThemeId] = useState(
        () => resolveThemeId(getRootTheme())
    );
    const [savingThemeId, setSavingThemeId] = useState<string | null>(null);
    const [error, setError] = useState("");

    useEffect(() => {
        void apiJson<{ active_theme_id?: string | null }>("/api/ui/preferences")
            .then((preferences) => {
                const themeId = preferences.active_theme_id;
                if (themeId) {
                    setActiveThemeId(resolveThemeId(themeId));
                    applyRootTheme(themeId);
                    cacheTheme(themeId);
                }
            })
            .catch((e) => { console.debug("AppearanceSettings: theme preference fetch failed", e); });
    }, []);

    useEffect(() => {
        const frame = requestAnimationFrame(() => {
            applyRootTheme(activeThemeId);
        });
        return () => cancelAnimationFrame(frame);
    }, [activeThemeId]);

    const handleSelect = useCallback(
        async (themeId: string) => {
            if (!themeId || savingThemeId) {
                return;
            }

            setActiveThemeId(themeId);
            setSavingThemeId(themeId);
            setError("");
            applyRootTheme(themeId);
            cacheTheme(themeId);

            try {
                await apiAction("/api/ui/preferences", {
                    method: "POST",
                    body: JSON.stringify({
                        active_theme_id: themeId,
                    }),
                });
            } catch (saveError) {
                setError("Unable to save theme preference to server.");
            } finally {
                setSavingThemeId(null);
            }
        },
        [activeThemeId, savingThemeId]
    );

    return (
        <div className="space-y-8">
            {error && (
                <div className="flex items-center gap-2 rounded-md border border-status-error/30 bg-status-error/10 px-3 py-2 text-sm text-status-error">
                    <AlertCircle size={16} />
                    <span>{error}</span>
                </div>
            )}

            {THEME_CATEGORIES.map((category) => (
                <section key={category.id} className="space-y-3">
                    <h3 className="text-sm font-semibold text-helios-ink">{category.label}</h3>
                    <div className="grid gap-2 sm:grid-cols-2 lg:grid-cols-3">
                        {category.themes.map((theme) => {
                            const isActive = theme.id === activeThemeId;
                            const isSaving = savingThemeId === theme.id;

                            return (
                                <button
                                    key={theme.id}
                                    type="button"
                                    onClick={() => handleSelect(theme.id)}
                                    disabled={Boolean(savingThemeId)}
                                    aria-pressed={isActive}
                                    className={cn(
                                        "flex items-center gap-3 rounded-md border px-3 py-2.5 text-left transition-colors outline-none focus-visible:border-helios-solar",
                                        isActive
                                            ? "border-helios-solar"
                                            : "border-helios-line/30 hover:bg-helios-surface-soft"
                                    )}
                                >
                                    <span
                                        aria-hidden
                                        data-color-profile={theme.id}
                                        className="relative flex h-8 w-8 shrink-0 items-end overflow-hidden rounded border border-helios-line/30"
                                        style={{ backgroundColor: "rgb(var(--bg-main))" }}
                                    >
                                        <span
                                            className="h-2 w-full"
                                            style={{ backgroundColor: "rgb(var(--accent-primary))" }}
                                        />
                                    </span>
                                    <span className="min-w-0 flex-1">
                                        <span className="block text-sm font-medium text-helios-ink">{theme.name}</span>
                                        <span className="block truncate text-[13px] text-helios-slate">{theme.description}</span>
                                    </span>
                                    {isSaving ? (
                                        <Loader2 size={16} className="shrink-0 animate-spin text-helios-slate" />
                                    ) : isActive ? (
                                        <Check size={16} className="shrink-0 text-helios-solar" aria-label="Active" />
                                    ) : null}
                                </button>
                            );
                        })}
                    </div>
                </section>
            ))}
        </div>
    );
}
