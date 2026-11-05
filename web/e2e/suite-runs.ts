import { createHash } from "node:crypto";
import type { Page } from "@ferridriver/test";
import { expect } from "./support";

const sha = (algorithm: "sha1" | "sha256", text: string) => createHash(algorithm).update(text).digest("hex");

/** ferridriver's stable id for a top-level test in `file`, as `--list` prints it. */
const stableId = (file: string, title: string) =>
  `${sha("sha1", file).slice(0, 20)}-${sha("sha1", `[project=]${file}\u001e${title}`).slice(0, 20)}`;

export type StartedRun = { id: string; status: string; suite: { id: string; name: string }; counts: { total: number } };

/**
 * Ships `spec` as `a.spec.ts` with `config` as ferridriver.toml, the way
 * `ferricheck run` does (its files, ferridriver's listing of `titles`, the
 * manifest naming them), and starts a run of it with `extra` in the body.
 */
export async function startSuiteRun(
  page: Page,
  org: string,
  { spec, config, titles, extra = {} }: { spec: string; config: string; titles: string[]; extra?: object },
): Promise<StartedRun> {
  const headers = { origin: new URL(page.url()).origin };
  const base = `/api/v1/orgs/${org}`;
  const tests = titles.map((title) => ({
    stableId: stableId("a.spec.ts", title),
    project: "",
    file: "a.spec.ts",
    line: spec.split("\n").findIndex((line) => line.includes(`'${title}'`)) + 1,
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
  const pack = [spec, config, listing].map((text) => `${sha("sha256", text)} ${text.length}\n${text}`).join("");
  const uploaded = await page.request.post(`${base}/projects/web/blobs`, {
    headers: { ...headers, "content-type": "application/octet-stream" },
    data: pack,
  });
  expect(uploaded.status()).toBe(200);
  const manifest = JSON.stringify({
    files: [
      { path: "a.spec.ts", digest: sha("sha256", spec), size: spec.length },
      { path: "ferridriver.toml", digest: sha("sha256", config), size: config.length },
    ],
  });
  const named = await page.request.put(`${base}/projects/web/manifests/${sha("sha256", manifest)}`, {
    headers: { ...headers, "content-type": "application/json" },
    data: manifest,
  });
  expect(named.ok()).toBe(true);
  const started = await page.request.post(`${base}/projects/web/suite-runs`, {
    headers,
    data: {
      manifest: sha("sha256", manifest),
      listing: sha("sha256", listing),
      mode: "test",
      unitSeconds: 1,
      ...extra,
    },
  });
  expect(started.status(), await started.text()).toBe(201);
  return (await started.json()) as StartedRun;
}

/** Waits for a run's verdict, as `ferricheck run` does. */
export async function verdictOf(page: Page, org: string, id: string, timeout = 90000) {
  await expect
    .poll(
      async () =>
        (
          (await (await page.request.get(`/api/v1/orgs/${org}/projects/web/suite-runs/${id}`)).json()) as {
            status: string;
          }
        ).status,
      { timeout },
    )
    .not.toBe("running");
  return (
    (await (await page.request.get(`/api/v1/orgs/${org}/projects/web/suite-runs/${id}`)).json()) as {
      status: string;
    }
  ).status;
}
