// The part of Node's crypto module ferridriver's runtime serves that specs use.
declare module "node:crypto" {
  interface Hash {
    update(data: string): Hash;
    digest(encoding: "hex"): string;
  }
  export function createHash(algorithm: "sha1" | "sha256"): Hash;
}
