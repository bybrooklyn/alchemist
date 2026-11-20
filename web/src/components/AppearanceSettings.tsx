import { useCallback, useEffect, useState } from "react";
import {
    Palette,
    AlertCircle,
    CheckCircle2,
    Loader2
} from "lucide-react";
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
    icon?: React.ReactNode;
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
                name: "Deep Blue",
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
                name: "Mint Night",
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
        <div className="flex flex-col gap-6">
            <div className="flex items-center justify-between pb-2 border-b border-helios-line/10">
                <div>
                    <h3 className="text-base font-bold text-helios-ink tracking-tight">Color Profiles</h3>
                    <p className="text-xs text-helios-slate mt-0.5">Customize the interface aesthetic across all your devices.</p>
                </div>
                <div className="p-2 bg-helios-solar/10 rounded-xl text-helios-solar">
                    <Palette size={20} />
                </div>
            </div>

            {error && (
                <div className="py-2.5 px-4 rounded-lg flex items-center gap-2 border border-status-error/20 bg-status-error/10 text-status-error">
                    <AlertCircle size={16} />
                    <span className="text-xs font-semibold">{error}</span>
                </div>
            )}

            <div className="flex flex-col gap-10">
                {THEME_CATEGORIES.map((category) => (
                    <div key={category.id} className="flex flex-col gap-4">
                        <div className="flex items-center gap-2 px-1">
                            {category.icon}
                            <h4 className="text-xs font-medium text-helios-slate/60">
                                {category.label}
                            </h4>
                        </div>

                        <div className="grid gap-4 sm:grid-cols-2 lg:grid-cols-3 xl:grid-cols-4">
                            {category.themes.map((theme) => {
                                const isActive = theme.id === activeThemeId;
                                const isSaving = savingThemeId === theme.id;

                                return (
                                    <button
                                        key={theme.id}
                                        onClick={() => handleSelect(theme.id)}
                                        disabled={Boolean(savingThemeId)}
                                        className={cn(
                                            "group relative flex flex-col items-start gap-4 rounded-lg border p-4 text-left transition-all duration-300 outline-none",
                                            isActive
                                                ? "border-helios-solar bg-helios-solar/10 shadow-[0_0_20px_rgba(var(--accent-primary),0.12)] ring-1 ring-helios-solar/30"
                                                : "border-helios-line/40 bg-helios-surface/80 hover:border-helios-solar/40 hover:bg-helios-surface hover:shadow-xl hover:shadow-black/10"
                                        )}
                                    >
                                        <div className="flex w-full items-center justify-between gap-3">
                                            <div
                                                className="h-12 w-12 rounded-lg border border-white/10 shadow-inner flex-shrink-0 flex items-center justify-center relative overflow-hidden"
                                                data-color-profile={theme.id}
                                                style={{
                                                    background: `linear-gradient(140deg, rgb(var(--bg-main)), rgb(var(--bg-panel)))`,
                                                }}
                                            >
                                                <div
                                                    className="absolute inset-0 opacity-30"
                                                    style={{
                                                        background: `linear-gradient(to bottom right, rgb(var(--accent-primary)), transparent)`
                                                    }}
                                                />
                                                <div
                                                    className="relative z-10 w-3 h-3 rounded-full shadow-[0_0_10px_rgb(var(--accent-primary))]"
                                                    style={{ backgroundColor: `rgb(var(--accent-primary))` }}
                                                />
                                            </div>

                                            {isSaving && (
                                                <Loader2 size={16} className="animate-spin text-helios-solar" />
                                            )}
                                        </div>

                                        <div className="flex flex-col gap-1 min-w-0">
                                            <span className={cn(
                                                "text-sm font-bold tracking-tight",
                                                isActive ? 'text-helios-ink' : 'text-helios-ink/90'
                                            )}>
                                                {theme.name}
                                            </span>
                                            <span className="text-xs text-helios-slate font-medium leading-relaxed opacity-70">
                                                {theme.description}
                                            </span>
                                        </div>

                                        <div className="mt-1 flex w-full gap-1.5 opacity-40 transition-opacity group-hover:opacity-80" data-color-profile={theme.id}>
                                            <div className="h-1.5 flex-1 rounded-full" style={{ backgroundColor: 'rgb(var(--accent-primary))' }} />
                                            <div className="h-1.5 flex-1 rounded-full" style={{ backgroundColor: 'rgb(var(--accent-secondary))' }} />
                                            <div className="h-1.5 flex-1 rounded-full opacity-40" style={{ backgroundColor: 'rgb(var(--accent-primary))' }} />
                                        </div>

                                        {isActive && (
                                            <div className="absolute top-3 right-3 flex items-center gap-1.5 bg-helios-solar text-helios-mist px-2.5 py-1 rounded-full shadow">
                                                <CheckCircle2 size={12} />
                                                <span className="text-xs font-medium">Active</span>
                                            </div>
                                        )}
                                    </button>
                                );
                            })}
                        </div>
                    </div>
                ))}
            </div>
        </div>
    );
}
