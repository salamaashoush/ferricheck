import type { Schemas } from "#/api/client";
import type { IncidentFilter } from "#/api/queries";

/** The incidents not yet resolved: what an inbox shows first. */
export const ACTIVE: IncidentFilter = { status: ["open", "acknowledged"] };

/** INC-42: how people name an incident in chat, commits and the CLI. */
export const incidentRef = (incident: Pick<Schemas["Incident"], "number">) => `INC-${incident.number}`;

/** The word its status badge shows: a false alarm reads as such rather than resolved. */
export const incidentState = (incident: Pick<Schemas["Incident"], "status" | "resolution">) =>
  incident.resolution === "not_an_incident" ? "not_an_incident" : incident.status;
