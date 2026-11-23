import { defineCollection } from "astro:content";
import { glob } from "astro/loaders";
import { z } from "astro/zod";

const help = defineCollection({
    loader: glob({ pattern: "**/*.md", base: "./src/content/help" }),
    schema: z.object({
        title: z.string(),
        summary: z.string(),
        area: z.enum(["quality", "transcoding", "notifications", "operations"]),
        order: z.number().int().nonnegative().default(0),
    }),
});

// Documentation site rendered at /docs. The markdown lives in the repository's
// top-level docs/docs directory; the id is the path without extension, with a
// trailing "/index" collapsed (alternatives/index -> alternatives).
const docs = defineCollection({
    loader: glob({
        pattern: "**/*.md",
        base: "../docs/docs",
        generateId: ({ entry }) => entry.replace(/\.md$/, "").replace(/\/index$/, ""),
    }),
    schema: z.object({
        title: z.string().optional(),
        description: z.string().optional(),
    }),
});

export const collections = { help, docs };
