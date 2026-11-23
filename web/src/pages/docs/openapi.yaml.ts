import type { APIRoute } from "astro";
import openapi from "../../../../docs/static/openapi.yaml?raw";

// Serve the checked-in OpenAPI document next to the docs it is linked from.
export const GET: APIRoute = () =>
    new Response(openapi, { headers: { "Content-Type": "application/yaml; charset=utf-8" } });
