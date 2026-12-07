import { expect, test } from "@ferridriver/test";
import { switchedPath, trailTitle } from "../src/lib/navigation";

// Pure functions: these run no browser, so they take ferridriver's own
// `test` rather than support's, whose clean-up opens a page.

test("selecting a project keeps the section of a list", () => {
  expect(switchedPath("/acme/web/checks", "acme", "web", "payments")).toBe("/acme/payments/checks");
  expect(switchedPath("/acme/web/runs", "acme", "web", "payments")).toBe("/acme/payments/runs");
  expect(switchedPath("/acme/checks", "acme", undefined, "web")).toBe("/acme/web/checks");
  expect(switchedPath("/acme/tunnels", "acme", undefined, "web")).toBe("/acme/web/tunnels");
});

test("from a detail page it lands on the section's list", () => {
  expect(switchedPath("/acme/web/checks/0193-abc/locations", "acme", "web", "payments")).toBe("/acme/payments/checks");
  expect(switchedPath("/acme/web/tunnels/0193-abc/keys", "acme", "web", "payments")).toBe("/acme/payments/tunnels");
  expect(switchedPath("/acme/locations/0193-abc/runners", "acme", undefined, "web")).toBe("/acme/web/locations");
  expect(switchedPath("/acme/status-pages/0193-abc", "acme", undefined, "web")).toBe("/acme/web/status-pages");
});

test("a section's tab stays the same tab where the other level has it", () => {
  expect(switchedPath("/acme/web/alerts/channels", "acme", "web", "payments")).toBe("/acme/payments/alerts/channels");
  expect(switchedPath("/acme/web/variables/files", "acme", "web", null)).toBe("/acme/variables/files");
  expect(switchedPath("/acme/variables/environments", "acme", undefined, "web")).toBe(
    "/acme/web/variables/environments",
  );
  expect(switchedPath("/acme/alerts/deliveries", "acme", undefined, "web")).toBe("/acme/web/alerts/deliveries");
  expect(switchedPath("/acme/web/alerts/nope", "acme", "web", "payments")).toBe("/acme/payments/alerts");
  expect(switchedPath("/acme/usage", "acme", undefined, "web")).toBe("/acme/web/usage");
});

test("the overview goes to the other overview", () => {
  expect(switchedPath("/acme/web", "acme", "web", "payments")).toBe("/acme/payments");
  expect(switchedPath("/acme", "acme", undefined, "web")).toBe("/acme/web");
  expect(switchedPath("/acme/web", "acme", "web", null)).toBe("/acme");
});

test("settings stay on the same settings page where the other level has it", () => {
  expect(switchedPath("/acme/web/settings/audit", "acme", "web", "payments")).toBe("/acme/payments/settings/audit");
  expect(switchedPath("/acme/web/settings", "acme", "web", "payments")).toBe("/acme/payments/settings");
  expect(switchedPath("/acme/web/settings/ci/0193-abc", "acme", "web", "payments")).toBe("/acme/payments/settings/ci");
  expect(switchedPath("/acme/settings/audit", "acme", undefined, "web")).toBe("/acme/web/settings/audit");
  expect(switchedPath("/acme/settings/members", "acme", undefined, "web")).toBe("/acme/web/settings");
  expect(switchedPath("/acme/web/settings/access", "acme", "web", null)).toBe("/acme/settings");
  expect(switchedPath("/acme/web/settings/audit", "acme", "web", null)).toBe("/acme/settings/audit");
});

test("All projects goes to the organization level of the same section", () => {
  expect(switchedPath("/acme/web/checks", "acme", "web", null)).toBe("/acme/checks");
  expect(switchedPath("/acme/web/incidents/0193-abc", "acme", "web", null)).toBe("/acme/incidents");
  expect(switchedPath("/acme/web/sessions/0193-abc/steps", "acme", "web", null)).toBe("/acme/sessions");
  expect(switchedPath("/acme/web/slos", "acme", "web", null)).toBe("/acme");
  expect(switchedPath("/acme/web/change-events", "acme", "web", null)).toBe("/acme");
  expect(switchedPath("/acme/web/slos", "acme", "web", "payments")).toBe("/acme/payments/slos");
  expect(switchedPath("/acme/web/change-events", "acme", "web", "payments")).toBe("/acme/payments/change-events");
});

test("a page that is no section lands on the overview", () => {
  expect(switchedPath("/acme/admin", "acme", undefined, "web")).toBe("/acme/web");
  expect(switchedPath("/acme/nope", "acme", undefined, null)).toBe("/acme");
  expect(switchedPath("/elsewhere/web/checks", "acme", "web", "payments")).toBe("/acme/payments");
});

test("the window title reads the trail backwards, then the project and the organization", () => {
  expect(trailTitle(["Checks", "Intranet wiki"], "Web", "Acme")).toBe("Intranet wiki · Checks · Web · Acme");
  expect(trailTitle(["Projects"], undefined, "Acme")).toBe("Projects · Acme");
  expect(trailTitle([], undefined, undefined)).toBe("ferricheck");
});
