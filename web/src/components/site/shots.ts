/**
 * The product screenshots under public/site/shots, taken by
 * scripts/site/capture from a stack scripts/site/seed.ts filled. Each is
 * stored at both widths, in both themes, as AVIF and WebP.
 */
type Crop = { x: number; y: number; zoom: number; aspect: string };

/** The page past the app's sidebar and top bar, which is where every app page's content starts. */
const CONTENT: Crop = { x: 0.172, y: 0.072, zoom: 1.34, aspect: "3 / 2" };

const shot = (alt: string, crop: Crop = CONTENT) => ({
  width: 1360,
  height: 850,
  widths: [1360, 2720] as const,
  alt,
  crop,
});

export const SHOTS = {
  checks: shot(
    "The checks of a project, worst first: two failing and five passing, each with its tags, schedule and uptime over 24 hours.",
    { ...CONTENT, aspect: "2 / 1" },
  ),
  run: shot(
    "A failed run of a browser check: the step that timed out, the page as the browser showed it, and the traces and screenshots the run kept.",
  ),
  incident: shot(
    "An incident opened by a failing check: acknowledged, with its timeline, a comment from the person working it, the status page it was published to and the incident attached to it.",
  ),
  status: shot(
    "A public status page reporting that card payments are failing at checkout, with each component's state and uptime.",
    { x: 0.235, y: 0, zoom: 1.85, aspect: "3 / 2" },
  ),
  "suite-run": shot(
    "A suite run started from CI on main: of nine tests two failed, one was flaky and six passed, with Rerun failed beside the commit and the build it came from.",
  ),
  session: shot(
    "An ended browser session opened over MCP: the replay of the page it showed, with tabs for its console and network.",
  ),
} as const;

export type ShotName = keyof typeof SHOTS;
