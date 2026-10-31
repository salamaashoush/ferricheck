/// <reference types="node" />
import { spawnSync } from "node:child_process";

// `bun audit` with the advisories this app has judged not to apply, each
// with its reason. bun keeps no ignore list of its own, so it lives here.
//   bun scripts/audit.ts

const accepted: Record<string, string> = {
  // minimatch 5 through @redocly/openapi-core, which openapi-typescript runs
  // at build time on src/api/openapi.json only. The denial of service needs
  // an attacker's glob pattern; redocly calls minimatch as a function, which
  // the fixed major (11) no longer exports, so it cannot be overridden.
  "GHSA-g3hv-75wg-m249": "build-time tool on our own document",
};

const result = spawnSync("bun", ["audit", ...Object.keys(accepted).map((id) => `--ignore=${id}`)], {
  stdio: "inherit",
});
process.exit(result.status ?? 1);
