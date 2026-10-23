// The part of Node's crypto module ferridriver's runtime serves that specs use.
declare module "node:crypto" {
  interface Hash {
    update(data: string): Hash;
    digest(encoding: "hex"): string;
  }
  export function createHash(algorithm: "sha1" | "sha256"): Hash;
}

// The names ferridriver.toml's `[scripting].allowEnv` lets specs and the
// config read; every other name reads as undefined.
declare const process: { env: Record<string, string | undefined> };
