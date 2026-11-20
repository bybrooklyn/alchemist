// Shared theme helpers. The data-color-profile attribute on <html> drives
// the CSS theme; the localStorage cache backs the first-paint script in
// Layout.astro so cross-page navigation doesn't flash the default.

export const THEME_STORAGE_KEY = "theme";
export const DEFAULT_THEME_ID = "verdigris";

/** Theme ids that were renamed or removed, mapped to what they show now. */
const THEME_ALIASES: Record<string, string> = {
    "helios-orange": DEFAULT_THEME_ID,
};

/** The theme id to show and select for a saved id (handles retired ids). */
export function resolveThemeId(themeId: string | null | undefined): string {
    if (!themeId) return DEFAULT_THEME_ID;
    return THEME_ALIASES[themeId] ?? themeId;
}

export function applyRootTheme(themeId: string) {
    if (typeof document === "undefined") return;
    document.documentElement.setAttribute("data-color-profile", themeId);
}

export function getRootTheme(): string | null {
    if (typeof document === "undefined") return null;
    return document.documentElement.getAttribute("data-color-profile");
}

export function cacheTheme(themeId: string) {
    try {
        localStorage.setItem(THEME_STORAGE_KEY, themeId);
    } catch {
        // Storage may be unavailable (private mode, quota); first-paint then
        // falls back to the default, which is acceptable.
    }
}
