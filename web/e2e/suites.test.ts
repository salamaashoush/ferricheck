import { createHash } from "node:crypto";
import { test, expect } from "@ferridriver/test";
import { open, signUp } from "./support";

const SPEC = `import { test, expect } from '@ferridriver/test';
test('adds', async () => { expect(1 + 1).toBe(2); });
test('settles on a retry', async ({}, info) => { expect(info.retry).toBe(1); });
test('breaks', async () => { expect('basket').toBe('cart'); });
`;
const CONFIG = "[test]\nretries = 1\n";

const sha = (algorithm: "sha1" | "sha256", text: string) => createHash(algorithm).update(text).digest("hex");

/** ferridriver's stable id for a top-level test in `file`, as `--list` prints it. */
const stableId = (file: string, title: string) =>
  `${sha("sha1", file).slice(0, 20)}-${sha("sha1", `[project=]${file}\u001e${title}`).slice(0, 20)}`;

test("a suite run shows its verdict, a flaky test and a failure's attempts", async ({ page }) => {
  const org = await signUp(page, "Suites");
  const headers = { origin: new URL(page.url()).origin };
  const base = `/api/v1/orgs/${org}`;
  const [project] = (await (await page.request.get(`${base}/projects`)).json()) as { id: string }[];

  // What `ferricheck run` ships: the files, ferridriver's listing of them,
  // and the manifest naming the files.
  const tests = [
    { title: "adds", line: 2 },
    { title: "settles on a retry", line: 3 },
    { title: "breaks", line: 4 },
  ].map(({ title, line }) => ({
    stableId: stableId("a.spec.ts", title),
    project: "",
    file: "a.spec.ts",
    line,
    column: null,
    titlePath: ["a.spec.ts", title],
    tags: [],
    annotations: [],
    retries: 1,
    timeout: 30000,
    groupKey: null,
    repeatEachIndex: 0,
  }));
  const listing = JSON.stringify({ schema: 1, tests, errors: [] });
  const blobs = [SPEC, CONFIG, listing];
  const pack = blobs.map((text) => `${sha("sha256", text)} ${text.length}\n${text}`).join("");
  const uploaded = await page.request.post(`${base}/blobs`, {
    headers: { ...headers, "content-type": "application/octet-stream" },
    data: pack,
  });
  expect(uploaded.status()).toBe(200);
  const manifest = JSON.stringify({
    files: [
      { path: "a.spec.ts", digest: sha("sha256", SPEC), size: SPEC.length },
      { path: "ferridriver.toml", digest: sha("sha256", CONFIG), size: CONFIG.length },
    ],
  });
  const named = await page.request.put(`${base}/manifests/${sha("sha256", manifest)}`, {
    headers: { ...headers, "content-type": "application/json" },
    data: manifest,
  });
  expect(named.status()).toBe(201);
  const started = await page.request.post(`${base}/suite-runs`, {
    headers,
    data: {
      project: project!.id,
      manifest: sha("sha256", manifest),
      listing: sha("sha256", listing),
      mode: "test",
      ci: { branch: "feature/basket", commit: "4f2c9e1d0b7a" },
      unitSeconds: 1,
    },
  });
  expect(started.status()).toBe(201);
  const run = (await started.json()) as { id: string };

  await expect
    .poll(
      async () =>
        ((await (await page.request.get(`${base}/suite-runs/${run.id}`)).json()) as { status: string }).status,
      { timeout: 90000 },
    )
    .toBe("failed");

  await open(page, `/${org}/suites`);
  await expect(page.getByRole("link", { name: "feature/basket" })).toBeVisible();
  await page.getByRole("link", { name: "feature/basket" }).click();

  await expect(page.getByText("1 test failed")).toBeVisible();
  await expect(page.getByRole("progressbar", { name: "Tests finished" })).toHaveAttribute("aria-valuenow", "3");
  const table = page.getByRole("table", { name: "Tests" });
  await expect(table.getByRole("link", { name: "breaks" })).toBeVisible();
  await expect(table.getByText("expect(value).toBe() failed")).toBeVisible();

  await page.getByRole("radio", { name: /Flaky/ }).click();
  await expect(table.getByRole("link", { name: "settles on a retry" })).toBeVisible();

  await page.getByRole("radio", { name: /Failed/ }).click();
  await table.getByRole("link", { name: "breaks" }).click();
  const sheet = page.getByRole("dialog");
  await expect(sheet.getByText("First attempt")).toBeVisible();
  await expect(sheet.getByText("Retry 1")).toBeVisible();
  await sheet.getByRole("link", { name: "History across runs" }).click();
  await expect(page.getByRole("heading", { name: "breaks", level: 1 })).toBeVisible();
  await expect(
    page.getByRole("table", { name: "Runs of this test" }).getByText("Failed", { exact: true }),
  ).toBeVisible();
});
