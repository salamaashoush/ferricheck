/** Whether the caller may change locations and their runners, as the API says. */
export function managesLocations(organization: { can: string[] }): boolean {
  return organization.can.includes("locations.manage");
}
