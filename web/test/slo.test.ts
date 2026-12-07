import { describe, expect, test } from "bun:test";
import { entryVisibleAt, PROJECT_SETTINGS, SIDEBAR, switchedPath } from "#/lib/navigation";
import {
  budgetBarPercent,
  budgetTone,
  formatBudgetRemaining,
  formatBurnRate,
  formatExhaustionEta,
  formatSloPercent,
  formatWindowMinutes,
  safeExternalHref,
} from "#/lib/slo";

describe("SLO formatting helpers", () => {
  test("formatWindowMinutes formats minutes, hours, and multi-day spans", () => {
    expect(formatWindowMinutes(5)).toBe("5m");
    expect(formatWindowMinutes(30)).toBe("30m");
    expect(formatWindowMinutes(60)).toBe("1h");
    expect(formatWindowMinutes(360)).toBe("6h");
    expect(formatWindowMinutes(1440)).toBe("24h");
    expect(formatWindowMinutes(4320)).toBe("3d");
    expect(formatWindowMinutes(90)).toBe("1h 30m");
  });

  test("formatBurnRate formats multipliers to one decimal", () => {
    expect(formatBurnRate(14.4)).toBe("14.4x");
    expect(formatBurnRate(6)).toBe("6.0x");
    expect(formatBurnRate(3)).toBe("3.0x");
  });

  test("formatSloPercent preserves high-nine precision", () => {
    expect(formatSloPercent(100)).toBe("100%");
    expect(formatSloPercent(99.95)).toBe("99.95%");
    expect(formatSloPercent(99.995)).toBe("99.995%");
    expect(formatSloPercent(99.9)).toBe("99.9%");
    expect(formatSloPercent(95.25)).toBe("95.25%");
  });

  test("budget remaining formatting, clamping, and tone thresholds", () => {
    expect(formatBudgetRemaining(82.34)).toBe("82.3%");
    expect(formatBudgetRemaining(0)).toBe("0%");
    expect(formatBudgetRemaining(-12.46)).toBe("-12.5%");

    expect(budgetBarPercent(120)).toBe(100);
    expect(budgetBarPercent(42)).toBe(42);
    expect(budgetBarPercent(-25)).toBe(0);

    expect(budgetTone(75)).toBe("ok");
    expect(budgetTone(50)).toBe("warn");
    expect(budgetTone(20)).toBe("warn");
    expect(budgetTone(15)).toBe("bad");
    expect(budgetTone(-5)).toBe("bad");
  });

  test("formatExhaustionEta handles idle, exhausted, and active burn", () => {
    expect(formatExhaustionEta(null)).toEqual({ label: "Not burning", tone: "neutral" });
    expect(formatExhaustionEta(undefined)).toEqual({ label: "Not burning", tone: "neutral" });
    expect(formatExhaustionEta(0)).toEqual({ label: "Exhausted", tone: "bad" });
    expect(formatExhaustionEta(-1)).toEqual({ label: "Exhausted", tone: "bad" });
    expect(formatExhaustionEta(120)).toEqual({ label: "2 h", tone: "bad" });
    expect(formatExhaustionEta(720)).toEqual({ label: "12 h", tone: "warn" });
    expect(formatExhaustionEta(4320)).toEqual({ label: "3 d", tone: "neutral" });
  });

  test("safeExternalHref permits only http and https URLs", () => {
    expect(safeExternalHref("https://github.com/acme/web/releases/tag/v1.0.0")).toBe(
      "https://github.com/acme/web/releases/tag/v1.0.0",
    );
    expect(safeExternalHref("http://internal.example/deploy/42")).toBe("http://internal.example/deploy/42");
    expect(safeExternalHref("javascript:alert(1)")).toBeNull();
    expect(safeExternalHref("not-a-url")).toBeNull();
    expect(safeExternalHref(null)).toBeNull();
  });
});

describe("Wave 3 navigation declarations", () => {
  test("SLOs and Change events appear in project sidebar only", () => {
    const slos = SIDEBAR.find((entry) => entry.key === "slos");
    const changeEvents = SIDEBAR.find((entry) => entry.key === "change-events");
    expect(slos).toBeDefined();
    expect(changeEvents).toBeDefined();
    expect(entryVisibleAt(slos!, true)).toBe(true);
    expect(entryVisibleAt(slos!, false)).toBe(false);
    expect(entryVisibleAt(changeEvents!, true)).toBe(true);
    expect(entryVisibleAt(changeEvents!, false)).toBe(false);
  });

  test("Web Bot Auth is listed in project settings", () => {
    const item = PROJECT_SETTINGS.flatMap((group) => group.items).find((entry) => entry.key === "bot-auth");
    expect(item).toEqual({ key: "bot-auth", label: "Web Bot Auth", path: "bot-auth" });
  });

  test("switchedPath handles project-only sections across project and org switches", () => {
    expect(switchedPath("/acme/web/slos", "acme", "web", "payments")).toBe("/acme/payments/slos");
    expect(switchedPath("/acme/web/slos", "acme", "web", null)).toBe("/acme");
    expect(switchedPath("/acme/web/change-events", "acme", "web", "payments")).toBe("/acme/payments/change-events");
    expect(switchedPath("/acme/web/change-events", "acme", "web", null)).toBe("/acme");
    expect(switchedPath("/acme/web/settings/bot-auth", "acme", "web", "payments")).toBe(
      "/acme/payments/settings/bot-auth",
    );
    expect(switchedPath("/acme/web/settings/bot-auth", "acme", "web", null)).toBe("/acme/settings");
  });
});
