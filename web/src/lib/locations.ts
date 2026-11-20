/** Whether the caller may change locations and their runners, as the API says. */
export function managesLocations(organization: { can: string[] }): boolean {
  return organization.can.includes("locations.manage");
}

/**
 * Whether the caller may make or revoke a location's keys, as the API
 * decides: owners and admins alone, whatever a custom role allows, since a
 * runner holding a key is handed the secrets of every check run there.
 */
export function mintsLocationKeys(organization: { can: string[]; role: string }): boolean {
  return managesLocations(organization) && (organization.role === "owner" || organization.role === "admin");
}
