/**
 * Whether the caller may make or revoke a tunnel's keys, a new tunnel's
 * first among them, as the API decides: the project's admins alone,
 * whatever a custom role allows, since an agent holding a key sees every
 * request the project's checks send through the tunnel.
 */
export function mintsTunnelKeys(project: { can: string[]; role: string } | undefined): boolean {
  return (project?.can.includes("tunnels.edit") ?? false) && project?.role === "admin";
}
