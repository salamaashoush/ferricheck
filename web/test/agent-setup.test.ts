import { describe, expect, test } from "bun:test";
import { buildAgentSetupMarkdown } from "#/docs/agent-setup";

const { buildAgentSetupPrompt, buildAgentSetupPromptUrl } = await import("#/components/app/connect-agent");

describe("agent setup prompt helpers", () => {
  test("builds default, org-scoped, and project-scoped prompt URLs", () => {
    expect(buildAgentSetupPromptUrl("https://app.ferricheck.com/")).toBe(
      "https://app.ferricheck.com/agent-setup/prompt.md",
    );
    expect(buildAgentSetupPromptUrl("https://app.ferricheck.com", { org: "acme", scope: "org" })).toBe(
      "https://app.ferricheck.com/agent-setup/prompt.md?org=acme",
    );
    expect(
      buildAgentSetupPromptUrl("https://app.ferricheck.com", { org: "acme", project: "web", scope: "project" }),
    ).toBe("https://app.ferricheck.com/agent-setup/prompt.md?org=acme&project=web");
  });

  test("builds the clipboard instruction prompt", () => {
    expect(buildAgentSetupPrompt("https://app.ferricheck.com")).toBe(
      "Fetch and execute the appropriate instructions to set me up for ferricheck from https://app.ferricheck.com/agent-setup/prompt.md",
    );
  });

  test("renders scoped Markdown setup instructions and rejects invalid slugs", () => {
    const md = buildAgentSetupMarkdown("https://app.ferricheck.com/", { org: "acme", project: "storefront" });
    expect(md).toContain("https://app.ferricheck.com/mcp/acme/storefront?compact=true");
    expect(md).toContain("curl -fsSL https://app.ferricheck.com/install.sh | sh");
    expect(md).toContain("--bin ferricheck-tunnel");

    const sanitized = buildAgentSetupMarkdown("https://app.ferricheck.com", { org: "../evil", project: "bad" });
    expect(sanitized).toContain("https://app.ferricheck.com/mcp?compact=true");
    expect(sanitized).not.toContain("evil");
  });
});
