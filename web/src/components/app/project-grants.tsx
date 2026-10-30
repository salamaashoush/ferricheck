import type { ReactNode } from "react";
import type { Schemas } from "#/api/client";
import { Checkbox } from "#/components/ui/checkbox";
import { FieldDescription, FieldLegend, FieldSet } from "#/components/ui/field";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "#/components/ui/select";

export type ProjectRole = Schemas["ProjectRole"];
export type Grant = Schemas["ProjectGrant"];

export const PROJECT_ROLES: { value: ProjectRole; text: string; description: string }[] = [
  { value: "admin", text: "Admin", description: "Settings, access, values and tunnels, besides a member's work." },
  { value: "member", text: "Member", description: "Checks, suites, sessions and incidents." },
  { value: "viewer", text: "Viewer", description: "Reads everything, changes nothing." },
];

export const projectRoleText = (role: ProjectRole) => PROJECT_ROLES.find((r) => r.value === role)?.text ?? role;

/**
 * Memberships to give with something being made (an invitation, a key):
 * each project ticked, with its role there.
 */
export function ProjectGrants({
  projects,
  value,
  onChange,
  description,
}: {
  projects: Schemas["Project"][];
  value: Grant[];
  onChange: (value: Grant[]) => void;
  description: ReactNode;
}) {
  const roleIn = (id: string) => value.find((grant) => grant.projectId === id)?.role;
  const set = (id: string, role: ProjectRole | undefined) =>
    onChange(
      role === undefined
        ? value.filter((grant) => grant.projectId !== id)
        : [...value.filter((grant) => grant.projectId !== id), { projectId: id, role }],
    );
  return (
    <FieldSet>
      <FieldLegend variant="label">Projects</FieldLegend>
      <div className="flex flex-col divide-y rounded-md border">
        {projects.map((project) => {
          const role = roleIn(project.id);
          return (
            <div key={project.id} className="flex h-11 items-center gap-3 px-3">
              <Checkbox
                id={`grant-${project.id}`}
                checked={role !== undefined}
                onCheckedChange={(checked) => set(project.id, checked === true ? "member" : undefined)}
              />
              <label htmlFor={`grant-${project.id}`} className="min-w-0 flex-1 cursor-pointer truncate">
                {project.name}
              </label>
              {role !== undefined && (
                <Select value={role} onValueChange={(next) => set(project.id, next as ProjectRole)}>
                  <SelectTrigger size="sm" aria-label={`Role in ${project.name}`} className="w-28">
                    <SelectValue />
                  </SelectTrigger>
                  <SelectContent>
                    {PROJECT_ROLES.map((r) => (
                      <SelectItem key={r.value} value={r.value}>
                        {r.text}
                      </SelectItem>
                    ))}
                  </SelectContent>
                </Select>
              )}
            </div>
          );
        })}
      </div>
      <FieldDescription>{description}</FieldDescription>
    </FieldSet>
  );
}
