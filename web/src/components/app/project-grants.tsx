import type { ReactNode } from "react";
import type { Schemas } from "#/api/client";
import { PROJECT_ROLES, RolePicker, choiceOf, grantOf } from "#/components/app/roles";
import type { CustomRole, ProjectRole } from "#/components/app/roles";
import { Checkbox } from "#/components/ui/checkbox";
import { FieldDescription, FieldLegend, FieldSet } from "#/components/ui/field";

export type { ProjectRole };
export type Grant = Schemas["ProjectGrant"];
export { PROJECT_ROLES };

export const projectRoleText = (role: ProjectRole) => PROJECT_ROLES.find((r) => r.value === role)?.text ?? role;

/** A membership's role as people read it: the custom role's name, or the built-in role's. */
export function grantText(grant: Grant, custom: CustomRole[]): string {
  if (grant.customRoleId) return custom.find((role) => role.id === grant.customRoleId)?.name ?? "Custom role";
  return projectRoleText(grant.role);
}

/**
 * Memberships to give with something being made (an invitation, a key):
 * each project ticked, with its role there, built-in or custom.
 */
export function ProjectGrants({
  projects,
  value,
  onChange,
  description,
  custom = [],
}: {
  projects: Schemas["Project"][];
  value: Grant[];
  onChange: (value: Grant[]) => void;
  description: ReactNode;
  custom?: CustomRole[];
}) {
  const held = (id: string) => value.find((grant) => grant.projectId === id);
  const set = (id: string, choice: string | undefined) =>
    onChange(
      choice === undefined
        ? value.filter((grant) => grant.projectId !== id)
        : [...value.filter((grant) => grant.projectId !== id), { projectId: id, ...grantOf(choice) }],
    );
  return (
    <FieldSet>
      <FieldLegend variant="label">Projects</FieldLegend>
      <div className="flex flex-col divide-y rounded-md border">
        {projects.map((project) => {
          const grant = held(project.id);
          return (
            <div key={project.id} className="flex h-11 items-center gap-3 px-3">
              <Checkbox
                id={`grant-${project.id}`}
                checked={grant !== undefined}
                onCheckedChange={(checked) => set(project.id, checked === true ? "member" : undefined)}
              />
              <label htmlFor={`grant-${project.id}`} className="min-w-0 flex-1 cursor-pointer truncate">
                {project.name}
              </label>
              {grant !== undefined && (
                <RolePicker
                  value={choiceOf(grant.role, grant.customRoleId)}
                  onChange={(next) => set(project.id, next)}
                  builtIn={PROJECT_ROLES}
                  custom={custom}
                  label={`Role in ${project.name}`}
                  size="sm"
                  className="w-36"
                />
              )}
            </div>
          );
        })}
      </div>
      <FieldDescription>{description}</FieldDescription>
    </FieldSet>
  );
}
