import { expect, test, type Page } from "@playwright/test";
import {
  type JobDetailFixture,
  type JobFixture,
  fulfillJson,
  mockEngineStatus,
  mockJobDetails,
} from "./helpers";

// P2-45: dialogs must set up focus and `inert` once per open, not on every
// parent render. The Jobs page re-renders constantly while dialogs are open
// (SSE progress, polling), and each re-run used to pull focus back to the
// dialog's first control.

const encodingJob: JobFixture = {
  id: 5,
  input_path: "/media/encoding-focus.mkv",
  output_path: "/output/encoding-focus-av1.mkv",
  status: "encoding",
  priority: 0,
  progress: 42,
  created_at: "2025-01-01T00:00:00Z",
  updated_at: "2025-01-04T00:00:00Z",
};

const encodingDetail: JobDetailFixture = {
  job: encodingJob,
  job_logs: [],
};

/**
 * Holds `/api/events` open until `release()` is called, then streams a
 * progress event for `encodingJob`. The stream then ends and the page
 * reconnects (and receives the same event) every couple of seconds, so each
 * release produces live updates the way a running encode does.
 */
async function holdProgressEvents(page: Page, percentage: number): Promise<() => void> {
  let release = () => {};
  const released = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route("**/api/events", async (route) => {
    await released;
    await route.fulfill({
      status: 200,
      headers: { "content-type": "text/event-stream", "cache-control": "no-cache" },
      body: `event: progress\ndata: ${JSON.stringify({ job_id: encodingJob.id, percentage })}\n\n`,
    });
  });
  return release;
}

/** Let React flush effects from the last commit before reading focus. */
async function settle(page: Page): Promise<void> {
  await page.evaluate(
    () => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))),
  );
}

async function appShellInert(page: Page): Promise<boolean> {
  return page.evaluate(() => document.querySelector(".app-shell")?.hasAttribute("inert") ?? false);
}

test.beforeEach(async ({ page }) => {
  await mockEngineStatus(page);
  await page.route("**/api/jobs/table**", async (route) => {
    await fulfillJson(route, 200, [encodingJob]);
  });
});

test("a dialog keeps focus where the user put it while the page updates behind it", async ({ page }) => {
  const releaseEvents = await holdProgressEvents(page, 55);

  await page.goto("/jobs");
  const row = page.locator("tbody tr").filter({ has: page.getByTitle(encodingJob.input_path) });
  await expect(row.getByText("42%")).toBeVisible();

  const addFile = page.getByRole("button", { name: "Add file" });
  await addFile.click();
  const dialog = page.getByRole("dialog", { name: "Add a file" });
  await expect(dialog.locator("#enqueue-path-input")).toBeFocused();
  expect(await appShellInert(page)).toBe(true);

  const cancel = dialog.getByRole("button", { name: "Cancel", exact: true });
  await cancel.focus();
  await expect(cancel).toBeFocused();

  // A live progress update re-renders the Jobs page behind the dialog.
  releaseEvents();
  await expect(row.getByText("55%")).toBeVisible();
  await settle(page);

  await expect(cancel).toBeFocused();
  expect(await appShellInert(page)).toBe(true);

  // Closing still restores focus to the trigger and releases the page,
  // alongside framer-motion marking the exiting dialog inert itself.
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(addFile).toBeFocused();
  expect(await appShellInert(page)).toBe(false);
});

test("job details keep focus on the user's control while the job's progress updates", async ({ page }) => {
  await mockJobDetails(page, { [encodingJob.id]: encodingDetail });
  const releaseEvents = await holdProgressEvents(page, 55);

  await page.goto("/jobs");
  await page.getByTitle(encodingJob.input_path).click();
  const dialog = page.getByRole("dialog", { name: "encoding-focus.mkv" });
  await expect(dialog.getByText("42.0%")).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Close job details" })).toBeFocused();

  const cancelJob = dialog.getByRole("button", { name: "Cancel job" });
  await cancelJob.focus();
  await expect(cancelJob).toBeFocused();

  // The progress event replaces the focused job object.
  releaseEvents();
  await expect(dialog.getByText("55.0%")).toBeVisible();
  await settle(page);

  await expect(cancelJob).toBeFocused();
  expect(await appShellInert(page)).toBe(true);

  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  expect(await appShellInert(page)).toBe(false);
  // Focus must not be left on a control of the closed dialog.
  expect(await page.evaluate(() => document.activeElement?.closest("[role='dialog']") ?? null)).toBeNull();
});

test("reopening a dialog during its exit animation leaves it usable", async ({ page }) => {
  await page.goto("/jobs");
  await expect(page.getByTitle(encodingJob.input_path)).toBeVisible();

  await page.keyboard.press("?");
  const dialog = page.getByRole("dialog", { name: "Keyboard shortcuts" });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole("button", { name: "Close shortcuts" })).toBeFocused();

  // Close and reopen without yielding long enough for the 200 ms exit
  // animation to finish. framer-motion marks the exiting dialog inert; the
  // reopened dialog must not keep that, and Modal must focus inside it.
  const inertDuringExit = await page.evaluate(async () => {
    const press = (key: string) =>
      document.body.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
    const tick = () => new Promise((resolve) => setTimeout(resolve, 0));
    press("Escape");
    await tick();
    const exiting = Array.from(document.querySelectorAll("[inert]")).filter(
      (element) => !element.classList.contains("app-shell"),
    ).length;
    press("?");
    await tick();
    return exiting;
  });
  expect(inertDuringExit).toBeGreaterThan(0);

  const dialogState = () =>
    page.evaluate(() => {
      const panel = document.querySelector("[role='dialog'][aria-labelledby='jobs-shortcuts-title']");
      return {
        open: panel !== null,
        panelInert: panel?.closest("[inert]") != null,
        focusInside: panel?.contains(document.activeElement) ?? false,
        shellInert: document.querySelector(".app-shell")?.hasAttribute("inert") ?? false,
      };
    });
  await settle(page);
  expect(await dialogState()).toEqual({ open: true, panelInert: false, focusInside: true, shellInert: true });
  // Still true once the cancelled exit animation would have finished.
  await page.waitForTimeout(400);
  expect(await dialogState()).toEqual({ open: true, panelInert: false, focusInside: true, shellInert: true });

  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  expect(await appShellInert(page)).toBe(false);
});
