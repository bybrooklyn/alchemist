// Sidebar structure for the documentation site rendered at /docs.
// Slugs are paths under docs/docs without the extension.
export interface DocsNavGroup {
    label: string | null;
    items: string[];
}

export const DOCS_NAV: DocsNavGroup[] = [
    { label: null, items: ["overview", "open-source"] },
    { label: "Get Started", items: ["installation", "first-run", "quick-start", "docker"] },
    { label: "Use Cases", items: ["jellyfin", "av1"] },
    {
        label: "Comparisons",
        items: ["alternatives", "alternatives/tdarr", "alternatives/fileflows", "migrate-from-tdarr"],
    },
    {
        label: "Guides",
        items: [
            "hardware",
            "gpu-passthrough",
            "library-setup",
            "profiles",
            "stream-rules",
            "scheduling",
            "notifications",
            "library-doctor",
            "web-interface",
        ],
    },
    {
        label: "Hardware",
        items: ["hardware/nvidia", "hardware/intel", "hardware/amd", "hardware/apple", "hardware/cpu"],
    },
    {
        label: "Reference",
        items: [
            "configuration-reference",
            "api",
            "mcp",
            "codecs",
            "analyzer",
            "planner",
            "skip-decisions",
            "engine-lifecycle",
            "engine-modes",
            "environment-variables",
            "observability",
            "database-schema",
            "architecture",
            "errors",
            "troubleshooting",
            "troubleshooting/nvenc-not-detected",
            "troubleshooting/vaapi-not-detected",
            "troubleshooting/jellyfin-direct-play-failing",
            "faq",
            "changelog",
        ],
    },
    { label: "Contributing", items: ["contributing/overview", "contributing/development"] },
];

export const DOCS_HOME = "overview";

export function docsHref(slug: string): string {
    return slug === DOCS_HOME ? "/docs/" : `/docs/${slug}/`;
}
